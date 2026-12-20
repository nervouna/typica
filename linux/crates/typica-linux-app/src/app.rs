use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gtk4::gdk;
use gtk4::glib;
use gtk4::glib::translate::IntoGlib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use typica_keymap::{CommandCategory, CommandId, CommandInvocation, KeyEvent, KeymapMode, VimMode};
use typica_linux_core::{
    AiGlobalPolicy, AiGlobalPolicyLoadRunner, AiGlobalPolicyLoadTicket, AiGlobalPolicyUpdateRunner,
    AiGlobalPolicyUpdateTicket, AiIndexState, AuthTokenRecord, AuthTokenScope, AuthTokenType,
    ChangePasswordRequest, ChangePasswordResponse, ConfigFetchExecution, ConfigLoadRunner,
    ConfigLoadTicket, ConfigSaveExecution, ConfigSaveRunner, ConfigSaveTicket,
    CreateAuthTokenRequest, CreatePublicShareRequest, CreatedAuthTokenResponse,
    EditorFindReplaceState, EditorPresentationMode, EmacsEditorState, ExportFormat, FocusPane,
    GraphLoadRunner, GraphLoadTicket, GraphOutcome, GraphResolveRunner, GraphResolveTicket,
    ImeAction, ImeCoordinator, KEYRING_APPLICATION_ID, KeyModifiers, LayoutMode, LinuxCoreError,
    LinuxFolderPatch, LinuxItemCreate, LinuxItemPatch, LinuxKeymapController, LinuxSyncRunner,
    LinuxVaultRotationRunner, LinuxWorkspaceState, OverrideSequenceResolution, PasskeyLoadTicket,
    PasskeyRecord, PasskeyRevokeTicket, PasswordChangeTicket, PendingRemoteKeymapOverrides,
    PublicShareRecord, RevokeAuthTokenResponse, RevokePasskeyResponse, RevokePublicShareResponse,
    SaveDraftOutcome, SearchMode, SecretKeyring, ShareCreateTicket, ShareExpiryPreset,
    ShareLoadTicket, ShareRevokeTicket, SplitOrientation, SyncReport, SyncRunOutcome,
    TextBufferEdit, TextBufferTransform, ThemeStudioDraft, TokenCreateTicket, TokenExpiryPreset,
    TokenLoadTicket, TokenRevokeTicket, VaultRotationExecution, VaultRotationOutcome,
    VimEditorState, VimSearchDirection, WorkspaceSearchHit,
};
use typica_model::{
    AiIndexPolicy, AiIndexStatus, EncryptionMode, Folder, ItemKind, ItemRevision, Tag,
};

use crate::auth_dialog::{
    PasskeyDialogSnapshot, PasswordRotationSnapshot, SecurityStatusSnapshot, SecurityUiContext,
    TokenDialogSnapshot, build_passkey_row_snapshots, build_token_row_snapshots,
    present_auth_security_dialog,
};
use crate::config_dialog::{
    WorkspaceConfigDialogHandle, WorkspaceConfigDialogSnapshot, WorkspaceConfigUiContext,
    present_workspace_config_dialog,
};
use crate::editor::{
    MarkdownLiveDecorator, apply_buffer_edits_undoable, apply_buffer_selection_chars,
    apply_buffer_transform_undoable, apply_find_highlights, buffer_selection_char_range,
    select_and_scroll_find_match,
};
use crate::knowledge_graph::{
    GraphDialogSnapshot, GraphFolderChoice, GraphUiContext, KnowledgeGraphHandle,
    present_knowledge_graph_dialog,
};
use crate::libsecret_keyring::LibsecretKeyring;
use crate::organize_dialog::{
    OrganizeUiContext, build_parent_folder_choices, parse_comma_separated_tags,
    present_folder_manager_dialog, present_tag_manager_dialog,
};
use crate::palette::{PaletteSelection, present_command_palette};
use crate::quick_capture::present_quick_capture;
use crate::share_dialog::{
    ShareDialogSnapshot, ShareUiContext, build_share_row_snapshots, present_share_dialog,
};
use crate::theme::ThemeCssController;
use crate::theme_studio::present_theme_studio;
use crate::viewers::{MultiFormatViewerPane, ViewerBlobCallbacks};

fn clear_list_box(list: &gtk4::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

fn clear_box(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn modifiers_from_gdk(state: gdk::ModifierType) -> KeyModifiers {
    KeyModifiers {
        ctrl: state.contains(gdk::ModifierType::CONTROL_MASK),
        alt: state.contains(gdk::ModifierType::ALT_MASK),
        shift: state.contains(gdk::ModifierType::SHIFT_MASK),
        meta: state.contains(gdk::ModifierType::SUPER_MASK)
            || state.contains(gdk::ModifierType::META_MASK),
    }
}

fn vim_badge_text(mode: KeymapMode, vim: VimMode) -> &'static str {
    match mode {
        KeymapMode::Default => "DEFAULT",
        KeymapMode::Emacs => "EMACS",
        KeymapMode::Vim => match vim {
            VimMode::Normal => "VIM NORMAL",
            VimMode::Insert => "VIM INSERT",
            VimMode::Visual => "VIM VISUAL",
            VimMode::VisualLine => "VIM V-LINE",
            VimMode::Command => "VIM CMD",
        },
    }
}

fn move_iter_to_clamped_col(iter: &mut gtk4::TextIter, col: i32) {
    iter.set_line_offset(0);
    if !iter.ends_line() {
        iter.forward_to_line_end();
    }
    let max_col = iter.line_offset();
    iter.set_line_offset(col.clamp(0, max_col));
}

struct ProgrammaticEditGuard {
    flag: Rc<Cell<bool>>,
}

impl ProgrammaticEditGuard {
    fn new(flag: Rc<Cell<bool>>) -> Self {
        flag.set(true);
        Self { flag }
    }
}

impl Drop for ProgrammaticEditGuard {
    fn drop(&mut self) {
        self.flag.set(false);
    }
}

type InspectorItemKey = (String, u64, String);

struct AppContext {
    workspace: LinuxWorkspaceState,
    key_controller: LinuxKeymapController,
    vim_editor: VimEditorState,
    emacs_editor: EmacsEditorState,
    css: ThemeCssController,
    decorator: Rc<RefCell<MarkdownLiveDecorator>>,
    viewer_pane: Rc<MultiFormatViewerPane>,
    root_stack: gtk4::Stack,
    lock_status_label: gtk4::Label,
    window: adw::ApplicationWindow,
    outer_split: adw::NavigationSplitView,
    inner_split: adw::NavigationSplitView,
    sidebar_list: gtk4::ListBox,
    item_list: gtk4::ListBox,
    trash_bar: gtk4::Box,
    search_entry: gtk4::SearchEntry,
    search_mode_dropdown: gtk4::DropDown,
    search_notice_label: gtk4::Label,
    status_label: gtk4::Label,
    keymap_approval_banner_box: gtk4::Box,
    keymap_approval_label: gtk4::Label,
    keymap_approval_approve_btn: gtk4::Button,
    keymap_approval_reject_btn: gtk4::Button,
    nav_tabs_row: gtk4::Box,
    nav_back_btn: gtk4::Button,
    nav_forward_btn: gtk4::Button,
    tabs_box: gtk4::Box,
    title_entry: gtk4::Entry,
    editor_mode_box: gtk4::Box,
    mode_live_btn: gtk4::ToggleButton,
    mode_source_btn: gtk4::ToggleButton,
    mode_split_btn: gtk4::ToggleButton,
    format_bar_box: gtk4::Box,
    find_bar_box: gtk4::Box,
    find_entry: gtk4::Entry,
    find_count_label: gtk4::Label,
    find_case_btn: gtk4::ToggleButton,
    find_prev_btn: gtk4::Button,
    find_next_btn: gtk4::Button,
    find_replace_toggle_btn: gtk4::ToggleButton,
    replace_row: gtk4::Box,
    replace_entry: gtk4::Entry,
    replace_one_btn: gtk4::Button,
    replace_all_btn: gtk4::Button,
    editor_split_paned: gtk4::Paned,
    split_paned: gtk4::Paned,
    active_pane_box: gtk4::Box,
    active_pane_banner_row: gtk4::Box,
    active_pane_badge: gtk4::Label,
    secondary_pane_box: gtk4::Box,
    secondary_pane_badge: gtk4::Label,
    secondary_title_label: gtk4::Label,
    secondary_preview_view: gtk4::TextView,
    secondary_preview_buffer: gtk4::TextBuffer,
    split_start_is_active: bool,
    markdown_preview_scroller: gtk4::ScrolledWindow,
    markdown_preview_view: gtk4::TextView,
    markdown_preview_buffer: gtk4::TextBuffer,
    editor_view: gtk4::TextView,
    editor_buffer: gtk4::TextBuffer,
    im_context: gtk4::IMMulticontext,
    mode_badge: gtk4::Label,
    security_badge: gtk4::Label,
    inspector_box: gtk4::Box,
    inspector_meta_label: gtk4::Label,
    item_org_section_box: gtk4::Box,
    item_folder_dropdown: gtk4::DropDown,
    item_folder_choices: RefCell<Vec<(Option<String>, String)>>,
    item_move_folder_btn: gtk4::Button,
    item_tags_entry: gtk4::Entry,
    item_tags_save_btn: gtk4::Button,
    item_tag_add_dropdown: gtk4::DropDown,
    item_tag_add_choices: RefCell<Vec<String>>,
    item_tag_add_btn: gtk4::Button,
    item_manage_tags_btn: gtk4::Button,
    item_pin_btn: gtk4::Button,
    item_soft_delete_btn: gtk4::Button,
    trash_item_actions_box: gtk4::Box,
    trash_restore_btn: gtk4::Button,
    trash_purge_btn: gtk4::Button,
    last_inspector_item: RefCell<Option<InspectorItemKey>>,
    revisions_section_box: gtk4::Box,
    revisions_notice_label: gtk4::Label,
    revisions_scroller: gtk4::ScrolledWindow,
    revisions_list: gtk4::ListBox,
    self_weak: Option<Weak<RefCell<Self>>>,
    ai_section_box: gtk4::Box,
    ai_policy_banner_label: gtk4::Label,
    ai_status_badge: gtk4::Label,
    ai_detail_label: gtk4::Label,
    ai_buttons_box: gtk4::Box,
    ai_refresh_btn: gtk4::Button,
    ai_reindex_btn: gtk4::Button,
    ai_policy_btn: gtk4::Button,
    config_btn: gtk4::Button,
    graph_btn: gtk4::Button,
    share_btn: gtk4::Button,
    export_btn: gtk4::Button,
    pin_btn: gtk4::Button,
    watch_btn: gtk4::Button,
    active_graph_dialog: Option<KnowledgeGraphHandle>,
    active_config_dialog: Option<WorkspaceConfigDialogHandle>,
    watch_in_flight: bool,
    sync_in_flight: bool,
    sync_programmatic_edit: Rc<Cell<bool>>,
    suppress_yank_invalidation: Rc<Cell<bool>>,
}

fn truncate_snippet(raw: &str, max_chars: usize) -> String {
    let normalized: String = raw.split_whitespace().collect::<Vec<&str>>().join(" ");
    if normalized.chars().count() <= max_chars || max_chars <= 1 {
        return normalized;
    }
    let mut out: String = normalized.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

fn format_search_hit_badges(hit: &WorkspaceSearchHit) -> String {
    let mut parts = Vec::new();
    if let Some(rank) = hit.rank_badge() {
        parts.push(rank);
    }
    if hit.is_remote {
        parts.push("Remote".to_string());
    }
    if hit.is_vault {
        parts.push("Vault".to_string());
    }
    parts.join(" · ")
}

fn format_ai_status_label(ai_state: &AiIndexState, sync_configured: bool) -> &'static str {
    if ai_state.is_vault_blocked {
        "Vault Isolated"
    } else if ai_state.is_reindexing {
        "Reindexing..."
    } else if ai_state.is_loading_status {
        "Checking..."
    } else if let Some(ref status) = ai_state.status {
        match status.ai_index_status {
            AiIndexStatus::Indexed => "Indexed",
            AiIndexStatus::Pending => "Pending",
            AiIndexStatus::Failed => "Failed",
            AiIndexStatus::Disabled => "Disabled",
        }
    } else if !sync_configured {
        "Offline"
    } else {
        "Unknown"
    }
}

fn format_ai_detail(ai_state: &AiIndexState, sync_configured: bool) -> (Option<String>, bool) {
    if ai_state.is_vault_blocked {
        return (
            Some("AI indexing is disabled for Privacy Vault (e2ee_v1) items.".to_string()),
            false,
        );
    }
    if let Some(ref err) = ai_state.error_message {
        return (Some(err.clone()), true);
    }
    if let Some(ref msg) = ai_state.status_message {
        return (Some(msg.clone()), false);
    }
    if let Some(reason) = ai_state
        .status
        .as_ref()
        .and_then(|s| s.policy_reason.as_ref())
        .filter(|r| !r.trim().is_empty())
    {
        return (Some(reason.clone()), false);
    }
    if !sync_configured {
        return (
            Some("Connect sync in Security settings to inspect remote AI indexing.".to_string()),
            false,
        );
    }
    (None, false)
}

fn format_ai_global_policy_banner(
    is_vault_blocked: bool,
    policy: &AiGlobalPolicy,
    is_cached_fallback: bool,
) -> Option<String> {
    if is_vault_blocked || policy.enabled {
        return None;
    }
    if is_cached_fallback {
        Some(
            "AI indexing is disabled by workspace policy (ai.global_enabled = false). Using cached offline workspace policy."
                .to_string(),
        )
    } else {
        Some("AI indexing is disabled by workspace policy (ai.global_enabled = false).".to_string())
    }
}

fn can_refresh_ai_status(ai_state: &AiIndexState, sync_ready: bool, app_locked: bool) -> bool {
    !app_locked && sync_ready && !ai_state.is_vault_blocked && !ai_state.is_loading_status
}

fn format_revision_timestamp(ts_ms: i64) -> String {
    if ts_ms < 0 {
        return format!("{ts_ms} ms");
    }
    let total_secs = ts_ms / 1000;
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02} {hour:02}:{minute:02}:{second:02} UTC")
}

fn format_revision_row_header(rev: &ItemRevision, is_current: bool) -> String {
    let actor = if rev.actor.trim().is_empty() {
        "owner"
    } else {
        rev.actor.trim()
    };
    if is_current {
        format!("Rev {} (Current) · {}", rev.revision, actor)
    } else {
        format!("Rev {} · {}", rev.revision, actor)
    }
}

fn format_revision_row_title(rev: &ItemRevision) -> &str {
    let trimmed = rev.title.trim();
    if trimmed.is_empty() {
        "Untitled"
    } else {
        trimmed
    }
}

fn format_revisions_notice(vault_locked: bool, revision_count: usize) -> Option<&'static str> {
    if vault_locked {
        Some(
            "Privacy Vault (e2ee_v1) is locked. Unlock the vault in Security settings to inspect or restore encrypted revisions.",
        )
    } else if revision_count == 0 {
        Some("No revision history yet.")
    } else {
        None
    }
}

fn format_keymap_approval_banner_text(pending: &PendingRemoteKeymapOverrides) -> String {
    if pending.sensitive_commands.is_empty() {
        format!(
            "Remote keymap overrides require approval (rev {}).",
            pending.revision
        )
    } else {
        format!(
            "Remote keymap overrides require approval (rev {}): {}",
            pending.revision,
            pending.sensitive_commands.join(", ")
        )
    }
}

fn can_trigger_ai_reindex(
    ai_state: &AiIndexState,
    policy: &AiGlobalPolicy,
    sync_ready: bool,
    app_locked: bool,
) -> bool {
    !app_locked
        && sync_ready
        && !ai_state.is_vault_blocked
        && policy.enabled
        && !ai_state.is_reindexing
}

fn should_decorate_markdown_editor(is_markdown: bool, mode: EditorPresentationMode) -> bool {
    is_markdown && mode == EditorPresentationMode::LivePreview
}

fn should_show_split_preview(is_markdown: bool, mode: EditorPresentationMode) -> bool {
    is_markdown && mode == EditorPresentationMode::Split
}

fn editor_uses_monospace(is_markdown: bool, mode: EditorPresentationMode) -> bool {
    is_markdown
        && matches!(
            mode,
            EditorPresentationMode::Source | EditorPresentationMode::Split
        )
}

fn format_find_match_badge(find: &EditorFindReplaceState) -> String {
    find.badge_text()
}

fn can_replace_in_editor(has_item: bool, locked: bool, in_trash: bool, match_count: usize) -> bool {
    has_item && !locked && !in_trash && match_count > 0
}

fn should_reveal_source_for_find(
    find_visible: bool,
    select_active: bool,
    has_active_match: bool,
) -> bool {
    find_visible || (select_active && has_active_match)
}

fn should_select_active_find_match(select_active: bool, has_active_match: bool) -> bool {
    select_active && has_active_match
}

fn should_show_markdown_format_bar(
    app_locked: bool,
    has_item: bool,
    locked: bool,
    in_trash: bool,
    is_markdown: bool,
) -> bool {
    !app_locked && has_item && !locked && !in_trash && is_markdown
}

fn should_show_nav_tabs_bar(
    app_locked: bool,
    open_tabs_count: usize,
    can_go_back: bool,
    can_go_forward: bool,
) -> bool {
    !app_locked && (open_tabs_count > 0 || can_go_back || can_go_forward)
}

fn format_tab_button_title(title: &str) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return "Untitled".to_string();
    }
    truncate_snippet(trimmed, 24)
}

fn pane_focus_split_visibility(pane: FocusPane) -> (bool, bool) {
    match pane {
        FocusPane::Sidebar => (false, false),
        FocusPane::List => (true, false),
        FocusPane::Editor | FocusPane::Inspector => (true, true),
    }
}

fn should_sync_editor_after_tab_change(
    previous_selected_id: Option<&str>,
    current_selected_id: Option<&str>,
) -> bool {
    previous_selected_id != current_selected_id
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SplitCommandSnapshot {
    selected_item_id: Option<String>,
    is_dirty: bool,
    base_revision: Option<u64>,
    active_split_pane: usize,
    split_orientation: SplitOrientation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SplitCommandUiRefresh {
    sync_editor: bool,
    refresh_saved_item: bool,
    sync_split_panes: bool,
    focus_active_pane: bool,
}

fn did_command_commit_dirty_draft(
    previous_dirty: bool,
    previous_base_revision: Option<u64>,
    current_dirty: bool,
    current_base_revision: Option<u64>,
) -> bool {
    previous_dirty && (!current_dirty || previous_base_revision != current_base_revision)
}

fn plan_split_command_ui_refresh(
    command: CommandId,
    command_changed: bool,
    before: &SplitCommandSnapshot,
    after: &SplitCommandSnapshot,
) -> SplitCommandUiRefresh {
    let active_changed = should_sync_editor_after_tab_change(
        before.selected_item_id.as_deref(),
        after.selected_item_id.as_deref(),
    );
    let draft_committed = did_command_commit_dirty_draft(
        before.is_dirty,
        before.base_revision,
        after.is_dirty,
        after.base_revision,
    );
    let pane_changed = before.active_split_pane != after.active_split_pane;
    let split_changed = before.split_orientation != after.split_orientation;
    let sync_editor = command_changed && active_changed;
    SplitCommandUiRefresh {
        sync_editor,
        refresh_saved_item: sync_editor || draft_committed,
        sync_split_panes: !sync_editor && (command_changed || split_changed),
        focus_active_pane: command_changed
            && (pane_changed
                || matches!(
                    command,
                    CommandId::EmacsOtherWindow | CommandId::EmacsDeleteOtherWindows
                )),
    }
}

fn resolve_window_capture_command(
    app_locked: bool,
    has_visible_dialog: bool,
    keyval: u32,
    mods: KeyModifiers,
) -> Option<CommandId> {
    if app_locked || has_visible_dialog {
        return None;
    }
    typica_linux_core::resolve_tab_navigation_shortcut(keyval, mods)
}

fn should_focus_find_entry_on_isearch(
    was_visible: bool,
    had_query: bool,
    is_find_visible: bool,
) -> bool {
    is_find_visible && (!was_visible || !had_query)
}

fn should_focus_find_entry_for_command(
    command: CommandId,
    was_visible: bool,
    had_query: bool,
    is_find_visible: bool,
) -> bool {
    if matches!(
        command,
        CommandId::EditorFind | CommandId::VimSearchForward | CommandId::VimSearchBackward
    ) {
        is_find_visible
    } else {
        should_focus_find_entry_on_isearch(was_visible, had_query, is_find_visible)
    }
}

fn find_entry_activate_command(initial_direction: VimSearchDirection) -> CommandId {
    match initial_direction {
        VimSearchDirection::Forward => CommandId::EditorFindNext,
        VimSearchDirection::Backward => CommandId::EditorFindPrev,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowEmacsPrefix {
    None,
    CtrlX,
    CtrlC,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowEmacsResolution {
    None,
    PrefixPending(WindowEmacsPrefix),
    Dispatch(CommandId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowEmacsContext {
    app_locked: bool,
    has_visible_dialog: bool,
    mode: KeymapMode,
    editor_focused: bool,
    entry_focused: bool,
    pending_prefix: WindowEmacsPrefix,
}

fn resolve_window_emacs_command(
    ctx: WindowEmacsContext,
    code: typica_keymap::KeyCode,
    mods: KeyModifiers,
) -> WindowEmacsResolution {
    if ctx.app_locked
        || ctx.has_visible_dialog
        || ctx.mode != KeymapMode::Emacs
        || ctx.editor_focused
    {
        return WindowEmacsResolution::None;
    }
    match ctx.pending_prefix {
        WindowEmacsPrefix::CtrlX => {
            if mods.ctrl && !mods.alt && !mods.meta && !mods.shift {
                return match code {
                    typica_keymap::KeyCode::Char('f') | typica_keymap::KeyCode::Char('F') => {
                        WindowEmacsResolution::Dispatch(CommandId::EmacsFindFile)
                    }
                    typica_keymap::KeyCode::Char('s') | typica_keymap::KeyCode::Char('S') => {
                        WindowEmacsResolution::Dispatch(CommandId::EmacsSaveBuffer)
                    }
                    _ => WindowEmacsResolution::None,
                };
            }
            return WindowEmacsResolution::None;
        }
        WindowEmacsPrefix::CtrlC => {
            if !mods.alt && !mods.meta && !mods.shift {
                return match code {
                    typica_keymap::KeyCode::Char('s') | typica_keymap::KeyCode::Char('S') => {
                        WindowEmacsResolution::Dispatch(CommandId::NavSearch)
                    }
                    _ => WindowEmacsResolution::None,
                };
            }
            return WindowEmacsResolution::None;
        }
        WindowEmacsPrefix::None => {}
    }
    if mods.alt && !mods.ctrl && !mods.meta && !mods.shift {
        return match code {
            typica_keymap::KeyCode::Char('x') | typica_keymap::KeyCode::Char('X') => {
                WindowEmacsResolution::Dispatch(CommandId::EmacsExecuteExtendedCommand)
            }
            _ => WindowEmacsResolution::None,
        };
    }
    if mods.ctrl && !mods.alt && !mods.meta && !mods.shift && !ctx.entry_focused {
        return match code {
            typica_keymap::KeyCode::Char('x') | typica_keymap::KeyCode::Char('X') => {
                WindowEmacsResolution::PrefixPending(WindowEmacsPrefix::CtrlX)
            }
            typica_keymap::KeyCode::Char('c') | typica_keymap::KeyCode::Char('C') => {
                WindowEmacsResolution::PrefixPending(WindowEmacsPrefix::CtrlC)
            }
            _ => WindowEmacsResolution::None,
        };
    }
    WindowEmacsResolution::None
}

fn resolve_window_nav_search_command(
    app_locked: bool,
    has_visible_dialog: bool,
    mode: KeymapMode,
    code: typica_keymap::KeyCode,
    mods: KeyModifiers,
) -> Option<CommandId> {
    if app_locked || has_visible_dialog {
        return None;
    }
    if !matches!(
        code,
        typica_keymap::KeyCode::Char('f') | typica_keymap::KeyCode::Char('F')
    ) || !mods.shift
        || mods.alt
    {
        return None;
    }
    if (mods.ctrl && !mods.meta) || (mode == KeymapMode::Default && mods.meta && !mods.ctrl) {
        Some(CommandId::NavSearch)
    } else {
        None
    }
}

fn resolve_window_emacs_isearch_command(
    app_locked: bool,
    has_visible_dialog: bool,
    mode: KeymapMode,
    editor_focused: bool,
    code: typica_keymap::KeyCode,
    mods: KeyModifiers,
) -> Option<CommandId> {
    if app_locked
        || has_visible_dialog
        || mode != KeymapMode::Emacs
        || editor_focused
        || !mods.ctrl
        || mods.alt
        || mods.meta
        || mods.shift
    {
        return None;
    }
    match code {
        typica_keymap::KeyCode::Char('s') | typica_keymap::KeyCode::Char('S') => {
            Some(CommandId::EmacsIsearchForward)
        }
        typica_keymap::KeyCode::Char('r') | typica_keymap::KeyCode::Char('R') => {
            Some(CommandId::EmacsIsearchBackward)
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum WindowKeyResolution {
    Proceed,
    Suppressed,
    PrefixPending(WindowEmacsPrefix),
    Dispatch(CommandInvocation),
}

fn should_dispatch_window_override(command: CommandId, entry_focused: bool) -> bool {
    if !entry_focused {
        return true;
    }
    !matches!(
        command.descriptor().category,
        CommandCategory::Editor | CommandCategory::Vim | CommandCategory::Emacs
    ) || matches!(
        command,
        CommandId::EditorTogglePreview
            | CommandId::EditorToggleSplit
            | CommandId::EditorFind
            | CommandId::EditorFindNext
            | CommandId::EditorFindPrev
            | CommandId::EditorReplace
            | CommandId::EmacsExecuteExtendedCommand
    )
}

fn resolve_window_shortcut(
    key_controller: &LinuxKeymapController,
    ctx: WindowEmacsContext,
    ev: KeyEvent,
    mods: KeyModifiers,
) -> WindowKeyResolution {
    if ctx.app_locked || ctx.has_visible_dialog {
        return WindowKeyResolution::Proceed;
    }
    let normalized_ev = ev.normalized();
    if ctx.pending_prefix != WindowEmacsPrefix::None {
        let prefix_ev = match ctx.pending_prefix {
            WindowEmacsPrefix::CtrlX => KeyEvent::ctrl('x'),
            WindowEmacsPrefix::CtrlC => KeyEvent::ctrl('c'),
            WindowEmacsPrefix::None => unreachable!(),
        };
        match key_controller
            .resolve_override_sequence(&[prefix_ev, normalized_ev], ctx.editor_focused)
        {
            OverrideSequenceResolution::Disabled => return WindowKeyResolution::Suppressed,
            OverrideSequenceResolution::Command(inv) => {
                if !ctx.editor_focused
                    && should_dispatch_window_override(inv.command, ctx.entry_focused)
                {
                    return WindowKeyResolution::Dispatch(inv);
                }
                return WindowKeyResolution::Suppressed;
            }
            OverrideSequenceResolution::PrefixPending | OverrideSequenceResolution::None => {}
        }
        return match resolve_window_emacs_command(ctx, ev.code, mods) {
            WindowEmacsResolution::PrefixPending(next_prefix) => {
                WindowKeyResolution::PrefixPending(next_prefix)
            }
            WindowEmacsResolution::Dispatch(command) => {
                WindowKeyResolution::Dispatch(CommandInvocation::simple(command))
            }
            WindowEmacsResolution::None => WindowKeyResolution::Proceed,
        };
    }

    match key_controller.resolve_override_sequence(&[normalized_ev], ctx.editor_focused) {
        OverrideSequenceResolution::Disabled => return WindowKeyResolution::Suppressed,
        OverrideSequenceResolution::Command(inv) => {
            if !ctx.editor_focused
                && should_dispatch_window_override(inv.command, ctx.entry_focused)
            {
                return WindowKeyResolution::Dispatch(inv);
            }
            return WindowKeyResolution::Suppressed;
        }
        OverrideSequenceResolution::PrefixPending => {
            return match resolve_window_emacs_command(ctx, ev.code, mods) {
                WindowEmacsResolution::PrefixPending(next_prefix) => {
                    WindowKeyResolution::PrefixPending(next_prefix)
                }
                WindowEmacsResolution::Dispatch(command) => {
                    WindowKeyResolution::Dispatch(CommandInvocation::simple(command))
                }
                WindowEmacsResolution::None => WindowKeyResolution::Suppressed,
            };
        }
        OverrideSequenceResolution::None => {}
    }

    match resolve_window_emacs_command(ctx, ev.code, mods) {
        WindowEmacsResolution::PrefixPending(next_prefix) => {
            return WindowKeyResolution::PrefixPending(next_prefix);
        }
        WindowEmacsResolution::Dispatch(command) => {
            return WindowKeyResolution::Dispatch(CommandInvocation::simple(command));
        }
        WindowEmacsResolution::None => {}
    }
    if let Some(command) = resolve_window_emacs_isearch_command(
        ctx.app_locked,
        ctx.has_visible_dialog,
        ctx.mode,
        ctx.editor_focused,
        ev.code,
        mods,
    ) {
        return WindowKeyResolution::Dispatch(CommandInvocation::simple(command));
    }
    if let Some(command) = resolve_window_nav_search_command(
        ctx.app_locked,
        ctx.has_visible_dialog,
        ctx.mode,
        ev.code,
        mods,
    ) {
        return WindowKeyResolution::Dispatch(CommandInvocation::simple(command));
    }
    WindowKeyResolution::Proceed
}

const EMACS_RECENTER_YALIGN: f64 = 0.5;

fn should_invalidate_emacs_yank_pop(command: CommandId) -> bool {
    !matches!(command, CommandId::EmacsYank | CommandId::EmacsYankPop)
}

fn emacs_editor_cursor_and_selection(
    command: CommandId,
    point_char: usize,
    selection_range: (usize, usize),
) -> (usize, usize) {
    if matches!(
        command,
        CommandId::EmacsSetMark
            | CommandId::EmacsExchangePointAndMark
            | CommandId::EmacsKillLine
            | CommandId::EmacsKeyboardQuit
    ) {
        (point_char, 0)
    } else {
        selection_range
    }
}

fn apply_editor_buffer_outcome(
    view: &gtk4::TextView,
    buf: &gtk4::TextBuffer,
    insert_mark: &gtk4::TextMark,
    transform: Option<TextBufferTransform>,
    selection: Option<(usize, usize)>,
) {
    if let Some(transform) = transform {
        if transform.changed {
            apply_buffer_transform_undoable(
                view,
                buf,
                &transform.edits,
                &transform.content,
                transform.cursor_offset,
                transform.selection_len,
            );
        } else {
            apply_buffer_selection_chars(buf, transform.cursor_offset, transform.selection_len);
            view.scroll_mark_onscreen(insert_mark);
        }
    } else if let Some((cursor, sel_len)) = selection {
        apply_buffer_selection_chars(buf, cursor, sel_len);
        view.scroll_mark_onscreen(insert_mark);
    }
}

fn format_pin_button_label(pinned: bool) -> &'static str {
    if pinned { "Unpin" } else { "Pin" }
}

fn format_active_pane_header(active_pane: usize) -> &'static str {
    if active_pane == 0 {
        "Active · Pane 1"
    } else {
        "Active · Pane 2"
    }
}

fn should_show_secondary_split_pane(app_locked: bool, orientation: SplitOrientation) -> bool {
    !app_locked && orientation != SplitOrientation::None
}

fn split_pane_child_order_active_first(active_pane: usize) -> bool {
    active_pane == 0
}

fn format_secondary_pane_header(
    active_pane: usize,
    title: Option<&str>,
    decryption_locked: bool,
    has_item: bool,
) -> (&'static str, String) {
    let badge = if active_pane == 0 { "Pane 2" } else { "Pane 1" };
    let label = if !has_item {
        "No Item Selected".to_string()
    } else if decryption_locked {
        "[Encrypted]".to_string()
    } else {
        let trimmed = title.unwrap_or("").trim();
        if trimmed.is_empty() {
            "Untitled".to_string()
        } else {
            truncate_snippet(trimmed, 32)
        }
    };
    (badge, label)
}

fn format_secondary_pane_body(
    detail: Option<&typica_linux_core::ItemViewDetail>,
) -> (String, bool) {
    let Some(d) = detail else {
        return ("Select an item to view in this pane.".to_string(), false);
    };
    if d.decryption_locked {
        return (
            "Privacy Vault (e2ee_v1) is locked. Unlock the vault in Security settings to inspect this item."
                .to_string(),
            false,
        );
    }
    match d.item.kind {
        ItemKind::Markdown => (d.item.content_inline.clone().unwrap_or_default(), true),
        ItemKind::Plaintext
        | ItemKind::Html
        | ItemKind::Json
        | ItemKind::Jsonl
        | ItemKind::Xml
        | ItemKind::Link => {
            if let Some(ref text) = d.item.content_inline {
                (text.clone(), false)
            } else {
                (
                    format!(
                        "{} ({}) · {} bytes",
                        d.item.kind, d.item.mime_type, d.item.byte_size
                    ),
                    false,
                )
            }
        }
        ItemKind::Image | ItemKind::Audio | ItemKind::Video | ItemKind::File => {
            let mut body = format!(
                "Kind: {}\nMIME: {}\nSize: {} bytes",
                d.item.kind, d.item.mime_type, d.item.byte_size
            );
            if let Some(ref notes) = d.item.content_inline
                && !notes.trim().is_empty()
            {
                body.push_str("\n\n");
                body.push_str(notes);
            }
            (body, false)
        }
    }
}

impl WorkspaceConfigUiContext for AppContext {
    fn snapshot_config(&self) -> WorkspaceConfigDialogSnapshot {
        let cfg = self.workspace.config_state();
        WorkspaceConfigDialogSnapshot {
            is_app_locked: self.workspace.is_app_locked(),
            is_sync_configured: self.workspace.is_signed_in()
                || self.workspace.is_sync_configured(),
            ai_global_policy: cfg.ai_global_policy.clone(),
            is_loading_ai_policy: cfg.is_loading_ai_policy,
            is_updating_ai_policy: cfg.is_updating_ai_policy,
            ai_policy_is_cached_fallback: cfg.ai_policy_is_cached_fallback,
            ai_policy_message: cfg.ai_policy_message.clone(),
            ai_policy_error: cfg.ai_policy_error.clone(),
            ai_policy_conflict: cfg.ai_policy_conflict.clone(),
            keymap_mode: self.workspace.keymap_mode(),
            keymap_overrides_json: self.workspace.keymap_overrides_json().map(str::to_string),
            keymap_overrides_locally_approved: self
                .workspace
                .is_active_keymap_overrides_locally_approved(),
            pending_remote_keymap_overrides: self
                .workspace
                .pending_remote_keymap_overrides()
                .cloned(),
            inspected_config: cfg.inspected_config.clone(),
            cached_configs: cfg.cached_configs.clone(),
            is_loading_config: cfg.is_loading_config,
            is_saving_config: cfg.is_saving_config,
            saving_config_key: cfg.saving_config_key.clone(),
            config_is_cached_fallback: cfg.config_is_cached_fallback,
            config_message: cfg.config_message.clone(),
            config_error: cfg.config_error.clone(),
            config_conflict: cfg.config_conflict.clone(),
        }
    }

    fn tokio_handle(&self) -> tokio::runtime::Handle {
        self.workspace.tokio_handle()
    }

    fn begin_refresh_ai_global_policy(
        &mut self,
    ) -> Result<AiGlobalPolicyLoadRunner, LinuxCoreError> {
        self.workspace.begin_refresh_ai_global_policy()
    }

    fn finish_refresh_ai_global_policy(
        &mut self,
        ticket: &AiGlobalPolicyLoadTicket,
        result: Result<ConfigFetchExecution, LinuxCoreError>,
    ) -> bool {
        self.workspace
            .finish_refresh_ai_global_policy(ticket, result)
    }

    fn begin_set_ai_global_enabled(
        &mut self,
        enabled: bool,
        base_revision: Option<u64>,
    ) -> Result<AiGlobalPolicyUpdateRunner, LinuxCoreError> {
        self.workspace
            .begin_set_ai_global_enabled(enabled, base_revision)
    }

    fn finish_set_ai_global_enabled(
        &mut self,
        ticket: &AiGlobalPolicyUpdateTicket,
        result: Result<ConfigSaveExecution, LinuxCoreError>,
    ) -> bool {
        self.workspace.finish_set_ai_global_enabled(ticket, result)
    }

    fn begin_get_remote_config(&mut self, key: &str) -> Result<ConfigLoadRunner, LinuxCoreError> {
        self.workspace.begin_get_remote_config(key)
    }

    fn finish_get_remote_config(
        &mut self,
        ticket: &ConfigLoadTicket,
        result: Result<ConfigFetchExecution, LinuxCoreError>,
    ) -> bool {
        self.workspace.finish_get_remote_config(ticket, result)
    }

    fn begin_put_remote_config(
        &mut self,
        key: &str,
        value_json: &str,
        base_revision: Option<u64>,
    ) -> Result<ConfigSaveRunner, LinuxCoreError> {
        self.workspace
            .begin_put_remote_config(key, value_json, base_revision)
    }

    fn finish_put_remote_config(
        &mut self,
        ticket: &ConfigSaveTicket,
        result: Result<ConfigSaveExecution, LinuxCoreError>,
    ) -> bool {
        self.workspace.finish_put_remote_config(ticket, result)
    }

    fn clear_ai_policy_feedback(&mut self) {
        self.workspace.clear_ai_policy_feedback();
    }

    fn clear_config_feedback(&mut self) {
        self.workspace.clear_config_feedback();
    }

    fn approve_pending_remote_keymap_overrides(
        &mut self,
    ) -> Result<Option<PendingRemoteKeymapOverrides>, LinuxCoreError> {
        self.workspace.approve_pending_remote_keymap_overrides()
    }

    fn reject_pending_remote_keymap_overrides(
        &mut self,
    ) -> Result<Option<PendingRemoteKeymapOverrides>, LinuxCoreError> {
        self.workspace.reject_pending_remote_keymap_overrides()
    }
}

impl OrganizeUiContext for AppContext {
    fn snapshot_folders(&self) -> Vec<Folder> {
        self.workspace.folders().to_vec()
    }

    fn snapshot_tags(&self) -> Vec<Tag> {
        self.workspace.tags().to_vec()
    }

    fn is_app_locked(&self) -> bool {
        self.workspace.is_app_locked()
    }

    fn create_folder_with_policy(
        &mut self,
        name: &str,
        parent_id: Option<String>,
        is_vault: bool,
        ai_index_policy: AiIndexPolicy,
    ) -> Result<Folder, String> {
        self.workspace
            .create_folder_with_policy(name, parent_id, is_vault, ai_index_policy)
            .map_err(|e| e.to_string())
    }

    fn update_folder(&mut self, id: &str, patch: LinuxFolderPatch) -> Result<Folder, String> {
        self.workspace
            .update_folder(id, patch)
            .map_err(|e| e.to_string())
    }

    fn delete_folder(&mut self, id: &str, permanent: bool) -> Result<(), String> {
        self.workspace
            .delete_folder(id, permanent)
            .map_err(|e| e.to_string())
    }

    fn create_tag(&mut self, name: &str, color: Option<&str>) -> Result<Tag, String> {
        self.workspace
            .create_tag(name, color)
            .map_err(|e| e.to_string())
    }

    fn delete_tag(&mut self, id: &str, permanent: bool) -> Result<(), String> {
        self.workspace
            .delete_tag(id, permanent)
            .map_err(|e| e.to_string())
    }

    fn select_tag_filter(&mut self, name: &str) -> Result<(), String> {
        self.workspace
            .select_tag(Some(name.to_string()))
            .map_err(|e| e.to_string())
    }
}

impl GraphUiContext for AppContext {
    fn snapshot_graph(&self) -> GraphDialogSnapshot {
        let folders = self
            .workspace
            .folders()
            .iter()
            .map(|f| GraphFolderChoice {
                id: Some(f.id.clone()),
                label: if f.is_vault {
                    format!("Vault: {}", f.name)
                } else {
                    format!("Folder: {}", f.name)
                },
                is_vault: f.is_vault,
            })
            .collect();
        let g = self.workspace.graph_state();
        GraphDialogSnapshot {
            is_app_locked: self.workspace.is_app_locked(),
            vault_unlocked: self.workspace.is_vault_unlocked(),
            is_signed_in_or_configured: self.workspace.is_signed_in()
                || self.workspace.is_sync_configured(),
            folders,
            is_loading: g.is_loading,
            resolving_item_id: g.resolving_item_id.clone(),
            snapshot: g.snapshot.clone(),
            is_remote: g.is_remote,
            includes_vault: g.includes_vault,
            degraded_fallback: g.degraded_fallback,
            notice: g.notice.clone(),
            error_message: g.error_message.clone(),
        }
    }

    fn tokio_handle(&self) -> tokio::runtime::Handle {
        self.workspace.tokio_handle()
    }

    fn begin_graph_load(
        &mut self,
        folder_id: Option<&str>,
        include_vault: bool,
        prefer_remote: bool,
    ) -> Result<GraphLoadRunner, LinuxCoreError> {
        self.workspace
            .begin_graph_load(folder_id, include_vault, prefer_remote)
    }

    fn finish_graph_load(
        &mut self,
        ticket: &GraphLoadTicket,
        result: Result<GraphOutcome, LinuxCoreError>,
    ) -> bool {
        self.workspace.finish_graph_load(ticket, result)
    }

    fn cancel_graph_load(&mut self) {
        self.workspace.cancel_graph_load();
    }

    fn begin_resolve_graph_item(
        &mut self,
        item_id: &str,
    ) -> Result<GraphResolveRunner, LinuxCoreError> {
        self.workspace.begin_resolve_graph_item(item_id)
    }

    fn finish_resolve_graph_item(
        &mut self,
        ticket: &GraphResolveTicket,
        result: Result<(), LinuxCoreError>,
    ) -> Result<bool, LinuxCoreError> {
        self.workspace.finish_resolve_graph_item(ticket, result)
    }

    fn cancel_graph_resolve(&mut self) {
        self.workspace.cancel_graph_resolve();
    }

    fn clear_graph_error(&mut self) {
        self.workspace.clear_graph_error();
    }

    fn close_graph_dialog_state(&mut self) {
        self.workspace.close_graph_dialog();
        self.active_graph_dialog = None;
    }
}

impl ShareUiContext for AppContext {
    fn snapshot_shares(&self) -> ShareDialogSnapshot {
        let state = self.workspace.share_state();
        let item_id = state.active_item_id.clone();
        let item_title = item_id
            .as_deref()
            .and_then(|id| self.workspace.get_item_snapshot(id).ok().flatten())
            .map(|d| d.item.title)
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "Selected Item".to_string());
        let source_records = if state.all_shares.is_empty() {
            &state.active_shares
        } else {
            &state.all_shares
        };
        let shares = build_share_row_snapshots(source_records, |record| {
            self.workspace
                .resolve_share_url_for_record(record)
                .unwrap_or_else(|_| record.share_url.clone())
        });
        ShareDialogSnapshot {
            item_id,
            item_title,
            is_vault_blocked: state.is_vault_blocked,
            is_signed_in: self.workspace.is_signed_in() || self.workspace.is_sync_configured(),
            is_loading: state.is_loading,
            is_submitting: state.is_submitting,
            revoking_slugs: state.revoking_slugs.clone(),
            custom_slug: state.custom_slug.clone(),
            password: state.password.clone(),
            expiry_preset: state.expiry_preset,
            allow_download: state.allow_download,
            status_message: state.status_message.clone(),
            error_message: state.error_message.clone(),
            shares,
        }
    }

    fn tokio_handle(&self) -> tokio::runtime::Handle {
        self.workspace.tokio_handle()
    }

    fn update_share_inputs(
        &mut self,
        custom_slug: String,
        password: String,
        expiry_preset: ShareExpiryPreset,
        allow_download: bool,
    ) {
        let state = self.workspace.share_state_mut();
        state.custom_slug = custom_slug;
        state.password = password;
        state.expiry_preset = expiry_preset;
        state.allow_download = allow_download;
    }

    fn begin_load_shares(&mut self, item_id: &str) -> Result<ShareLoadTicket, LinuxCoreError> {
        self.workspace.begin_load_shares(item_id)
    }

    fn finish_load_shares(
        &mut self,
        ticket: ShareLoadTicket,
        result: Result<Vec<PublicShareRecord>, LinuxCoreError>,
    ) -> bool {
        self.workspace.finish_load_shares(ticket, result)
    }

    fn begin_create_share(
        &mut self,
        item_id: &str,
        request: CreatePublicShareRequest,
    ) -> Result<ShareCreateTicket, LinuxCoreError> {
        self.workspace.begin_create_share(item_id, request)
    }

    fn finish_create_share(
        &mut self,
        ticket: ShareCreateTicket,
        result: Result<PublicShareRecord, LinuxCoreError>,
    ) -> Option<PublicShareRecord> {
        self.workspace.finish_create_share(ticket, result)
    }

    fn begin_revoke_share(&mut self, slug: &str) -> Result<ShareRevokeTicket, LinuxCoreError> {
        self.workspace.begin_revoke_share(slug)
    }

    fn finish_revoke_share(
        &mut self,
        ticket: ShareRevokeTicket,
        result: Result<RevokePublicShareResponse, LinuxCoreError>,
    ) -> bool {
        self.workspace.finish_revoke_share(ticket, result)
    }

    fn copy_share_link(&mut self, share: &PublicShareRecord) -> Result<String, LinuxCoreError> {
        self.workspace.copy_share_link(share)
    }

    fn close_share_sheet(&mut self) {
        self.workspace.close_share_sheet();
    }
}

impl SecurityUiContext for AppContext {
    fn snapshot_status(&self) -> SecurityStatusSnapshot {
        let mut snap = SecurityStatusSnapshot::from_workspace(&self.workspace);
        snap.sync_in_flight = self.sync_in_flight;
        snap
    }

    fn configure_pat(&mut self, endpoint: &str, token: &str) -> Result<(), String> {
        self.workspace
            .configure_pat(endpoint, token)
            .map_err(|e| e.to_string())
    }

    fn login_password(&mut self, endpoint: &str, user: &str, pass: &str) -> Result<String, String> {
        let session = self
            .workspace
            .login_with_password(endpoint, user, pass)
            .map_err(|e| e.to_string())?;
        Ok(session.owner.username.clone())
    }

    fn logout(&mut self) -> Result<(), String> {
        self.workspace.logout_sync().map_err(|e| e.to_string())
    }

    fn set_pin(&mut self, pin: &str, confirm: &str) -> Result<(), String> {
        if pin != confirm {
            return Err("PIN and confirmation do not match".to_string());
        }
        self.workspace.set_local_pin(pin).map_err(|e| e.to_string())
    }

    fn lock_app(&mut self) -> Result<(), String> {
        self.workspace.lock_app().map_err(|e| e.to_string())?;
        self.close_knowledge_graph_dialog();
        self.close_workspace_config_dialog();
        clear_list_box(&self.item_list);
        self.trash_bar.set_visible(false);
        *self.last_inspector_item.borrow_mut() = None;
        self.emacs_editor.clear_buffer_state();
        {
            let _edit_guard = ProgrammaticEditGuard::new(self.sync_programmatic_edit.clone());
            self.search_entry.set_text("");
            self.search_entry.set_sensitive(false);
            self.search_mode_dropdown.set_sensitive(false);
            self.search_notice_label.set_visible(false);
            self.title_entry.set_text("");
            self.editor_buffer.set_text("");
            self.markdown_preview_buffer.set_text("");
            self.markdown_preview_scroller.set_visible(false);
            self.editor_mode_box.set_visible(false);
            self.find_entry.set_text("");
            self.replace_entry.set_text("");
            self.find_bar_box.set_visible(false);
            self.replace_row.set_visible(false);
            self.title_entry.set_sensitive(false);
            self.editor_view.set_editable(false);
            self.config_btn.set_sensitive(false);
            self.graph_btn.set_sensitive(false);
            self.share_btn.set_sensitive(false);
            self.export_btn.set_sensitive(false);
            self.pin_btn.set_sensitive(false);
            self.pin_btn.set_label("Pin");
            self.item_pin_btn.set_sensitive(false);
            self.watch_btn.set_sensitive(false);
            self.active_pane_banner_row.set_visible(false);
            self.secondary_pane_box.set_visible(false);
            self.secondary_title_label.set_text("");
            self.secondary_preview_buffer.set_text("");
        }
        self.refresh_inspector();
        self.viewer_pane.load_item(None, "", None);
        self.sync_lock_gate_view();
        Ok(())
    }

    fn setup_vault(&mut self, pass: &str, confirm: &str) -> Result<String, String> {
        if pass != confirm {
            return Err("Passphrases do not match".to_string());
        }
        let out = self
            .workspace
            .setup_vault_with_recovery(pass)
            .map_err(|e| e.to_string())?;
        Ok(format!(
            "24-Word Recovery Key:\n{}\n\nBase32 Recovery Key:\n{}",
            out.recovery_words.join(" "),
            out.recovery_base32_grouped
        ))
    }

    fn unlock_vault(&mut self, pass: &str) -> Result<bool, String> {
        self.workspace.unlock_vault(pass).map_err(|e| e.to_string())
    }

    fn unlock_vault_keyring(&mut self) -> Result<bool, String> {
        self.workspace
            .unlock_vault_from_keyring()
            .map_err(|e| e.to_string())
    }

    fn store_vault_keyring(&mut self, pass: &str) -> Result<(), String> {
        self.workspace
            .store_vault_passphrase_in_keyring(pass)
            .map_err(|e| e.to_string())
    }

    fn lock_vault(&mut self) -> Result<(), String> {
        self.workspace.lock_vault().map_err(|e| e.to_string())?;
        self.close_knowledge_graph_dialog();
        Ok(())
    }

    fn unlock_vault_recovery(&mut self, recovery: &str) -> Result<bool, String> {
        self.workspace
            .unlock_vault_with_recovery_key(recovery)
            .map_err(|e| e.to_string())
    }

    fn begin_recover_vault(
        &mut self,
        recovery: &str,
        new_pass: &str,
    ) -> Result<LinuxVaultRotationRunner, LinuxCoreError> {
        self.workspace
            .begin_recover_vault_with_remote_sync(recovery, new_pass)
    }

    fn finish_recover_vault(
        &mut self,
        execution: VaultRotationExecution,
    ) -> Result<VaultRotationOutcome, LinuxCoreError> {
        self.workspace
            .finish_recover_vault_with_remote_sync(execution)
    }

    fn take_pending_vault_rotation_outcome(&mut self) -> Option<VaultRotationOutcome> {
        self.workspace.take_pending_vault_rotation_outcome()
    }

    fn begin_sync_now(&mut self) -> Result<LinuxSyncRunner, LinuxCoreError> {
        if self.workspace.is_app_locked() {
            return Err(LinuxCoreError::Auth(
                "Workspace is locked. Enter your local PIN first.".to_string(),
            ));
        }
        if self.sync_in_flight {
            return Err(LinuxCoreError::Conflict(
                "Sync is already in progress.".to_string(),
            ));
        }
        let runner = self.workspace.begin_sync_now()?;
        self.sync_in_flight = true;
        Ok(runner)
    }

    fn finish_sync_now(
        &mut self,
        outcome: Result<SyncRunOutcome, LinuxCoreError>,
    ) -> Result<SyncReport, LinuxCoreError> {
        self.sync_in_flight = false;
        self.workspace.finish_sync_now(outcome)
    }

    fn snapshot_tokens(&self) -> TokenDialogSnapshot {
        let state = self.workspace.token_state();
        TokenDialogSnapshot {
            is_signed_in: self.workspace.is_signed_in() || self.workspace.is_sync_configured(),
            is_loading: state.is_loading,
            is_creating: state.is_creating,
            revoking_ids: state.revoking_ids.clone(),
            draft_name: state.draft_name.clone(),
            draft_token_type: state.draft_token_type,
            draft_scopes: state.draft_scopes.clone(),
            draft_folder_scope_text: state.draft_folder_scope_text.clone(),
            draft_expiry_preset: state.draft_expiry_preset,
            status_message: state.status_message.clone(),
            error_message: state.error_message.clone(),
            revealed_token: state.revealed_token().cloned(),
            tokens: build_token_row_snapshots(&state.tokens),
        }
    }

    fn tokio_handle(&self) -> tokio::runtime::Handle {
        self.workspace.tokio_handle()
    }

    fn update_token_inputs(
        &mut self,
        name: String,
        token_type: AuthTokenType,
        scopes: BTreeSet<AuthTokenScope>,
        folder_scope_text: String,
        expiry_preset: TokenExpiryPreset,
    ) {
        let state = self.workspace.token_state_mut();
        state.draft_name = name;
        state.draft_token_type = token_type;
        state.draft_scopes = scopes;
        state.draft_folder_scope_text = folder_scope_text;
        state.draft_expiry_preset = expiry_preset;
    }

    fn begin_load_tokens(&mut self) -> Result<TokenLoadTicket, LinuxCoreError> {
        self.workspace.begin_load_tokens()
    }

    fn finish_load_tokens(
        &mut self,
        ticket: TokenLoadTicket,
        result: Result<Vec<AuthTokenRecord>, LinuxCoreError>,
    ) -> bool {
        self.workspace.finish_load_tokens(ticket, result)
    }

    fn begin_create_token(
        &mut self,
        request: CreateAuthTokenRequest,
    ) -> Result<TokenCreateTicket, LinuxCoreError> {
        self.workspace.begin_create_token(request)
    }

    fn finish_create_token(
        &mut self,
        ticket: TokenCreateTicket,
        result: Result<CreatedAuthTokenResponse, LinuxCoreError>,
    ) -> Option<CreatedAuthTokenResponse> {
        self.workspace.finish_create_token(ticket, result)
    }

    fn begin_revoke_token(&mut self, token_id: &str) -> Result<TokenRevokeTicket, LinuxCoreError> {
        self.workspace.begin_revoke_token(token_id)
    }

    fn finish_revoke_token(
        &mut self,
        ticket: TokenRevokeTicket,
        result: Result<RevokeAuthTokenResponse, LinuxCoreError>,
    ) -> bool {
        self.workspace.finish_revoke_token(ticket, result)
    }

    fn copy_revealed_token(&mut self) -> Option<String> {
        self.workspace.copy_revealed_token()
    }

    fn clear_revealed_token(&mut self) {
        self.workspace.clear_revealed_token();
    }

    fn snapshot_passkeys(&self) -> PasskeyDialogSnapshot {
        let state = self.workspace.passkey_state();
        PasskeyDialogSnapshot {
            is_signed_in: self.workspace.is_signed_in() || self.workspace.is_sync_configured(),
            is_loading: state.is_loading,
            revoking_ids: state.revoking_ids.clone(),
            status_message: state.status_message.clone(),
            error_message: state.error_message.clone(),
            passkeys: build_passkey_row_snapshots(&state.passkeys),
        }
    }

    fn begin_load_passkeys(&mut self) -> Result<PasskeyLoadTicket, LinuxCoreError> {
        self.workspace.begin_load_passkeys()
    }

    fn finish_load_passkeys(
        &mut self,
        ticket: PasskeyLoadTicket,
        result: Result<Vec<PasskeyRecord>, LinuxCoreError>,
    ) -> bool {
        self.workspace.finish_load_passkeys(ticket, result)
    }

    fn begin_revoke_passkey(
        &mut self,
        credential_id: &str,
    ) -> Result<PasskeyRevokeTicket, LinuxCoreError> {
        self.workspace.begin_revoke_passkey(credential_id)
    }

    fn finish_revoke_passkey(
        &mut self,
        ticket: PasskeyRevokeTicket,
        result: Result<RevokePasskeyResponse, LinuxCoreError>,
    ) -> bool {
        self.workspace.finish_revoke_passkey(ticket, result)
    }

    fn snapshot_password_rotation(&self) -> PasswordRotationSnapshot {
        let state = self.workspace.password_state();
        PasswordRotationSnapshot {
            is_signed_in: self.workspace.is_signed_in() || self.workspace.is_sync_configured(),
            is_rotating: state.is_rotating,
            revoke_other_sessions: state.revoke_other_sessions,
            status_message: state.status_message.clone(),
            error_message: state.error_message.clone(),
        }
    }

    fn set_revoke_other_sessions(&mut self, revoke_other_sessions: bool) {
        self.workspace.password_state_mut().revoke_other_sessions = revoke_other_sessions;
    }

    fn begin_change_password(
        &mut self,
        request: ChangePasswordRequest,
    ) -> Result<PasswordChangeTicket, LinuxCoreError> {
        self.workspace.begin_change_password(request)
    }

    fn finish_change_password(
        &mut self,
        ticket: PasswordChangeTicket,
        result: Result<ChangePasswordResponse, LinuxCoreError>,
    ) -> Option<ChangePasswordResponse> {
        self.workspace.finish_change_password(ticket, result)
    }
}

impl AppContext {
    fn sync_lock_gate_view(&self) {
        if self.workspace.is_app_locked() {
            let remaining = self.workspace.pin_lockout_remaining_seconds();
            if remaining > 0 {
                self.lock_status_label.set_text(&format!(
                    "Locked due to failed attempts. Try again in {remaining}s."
                ));
            } else {
                let attempts = self.workspace.pin_failed_attempts();
                if attempts > 0 {
                    self.lock_status_label.set_text(&format!(
                        "Enter local PIN to unlock ({attempts} failed attempts)."
                    ));
                } else {
                    self.lock_status_label
                        .set_text("Workspace locked. Enter your local PIN.");
                }
            }
            self.keymap_approval_approve_btn.set_sensitive(false);
            self.keymap_approval_reject_btn.set_sensitive(false);
            self.keymap_approval_banner_box.set_visible(false);
            self.root_stack.set_visible_child_name("lock_gate");
        } else {
            self.root_stack.set_visible_child_name("workspace");
            self.refresh_keymap_approval_banner();
        }
    }

    fn update_security_badge(&self) {
        let vault_txt = if !self.workspace.vault_configured() {
            "Vault: Off"
        } else if self.workspace.is_vault_rotation_in_progress() {
            "Vault: Rotating..."
        } else if self.workspace.is_vault_unlocked() {
            "Vault: Unlocked"
        } else {
            "Vault: Locked"
        };
        let sync_txt = if self.workspace.is_signed_in() {
            "Sync: Ready"
        } else {
            "Sync: Offline"
        };
        self.security_badge
            .set_text(&format!("{vault_txt} · {sync_txt}"));
    }

    fn refresh_sidebar(&self) {
        clear_list_box(&self.sidebar_list);

        let sections = [
            ("all", "All Items"),
            ("pinned", "Pinned"),
            ("trash", "Trash"),
            ("folders:manage", "Manage Folders..."),
            ("tags:manage", "Manage Tags..."),
            ("graph", "Knowledge Graph..."),
            ("studio", "Open Theme Studio..."),
            ("config", "Workspace Config & AI..."),
            ("security", "Auth, Tokens & Vault..."),
            ("theme:light", "Theme: Light"),
            ("theme:dark", "Theme: Dark"),
            ("theme:high-contrast", "Theme: High Contrast"),
            ("keymap:default", "Keymap: Default"),
            ("keymap:vim", "Keymap: Vim"),
            ("keymap:emacs", "Keymap: Emacs"),
        ];
        for (id, label_text) in sections {
            let row = gtk4::ListBoxRow::new();
            row.set_widget_name(id);
            let lbl = gtk4::Label::new(Some(label_text));
            lbl.set_halign(gtk4::Align::Start);
            lbl.add_css_class("typica-item-row");
            row.set_child(Some(&lbl));
            self.sidebar_list.append(&row);
        }

        if let Ok(customs) = self.workspace.list_custom_themes() {
            for ct in customs {
                let row = gtk4::ListBoxRow::new();
                row.set_widget_name(&format!("theme:{}", ct.id));
                let lbl = gtk4::Label::new(Some(&format!("Custom Theme: {}", ct.name)));
                lbl.set_halign(gtk4::Align::Start);
                lbl.add_css_class("typica-item-row");
                row.set_child(Some(&lbl));
                self.sidebar_list.append(&row);
            }
        }

        for folder in self.workspace.folders() {
            let row = gtk4::ListBoxRow::new();
            row.set_widget_name(&format!("folder:{}", folder.id));
            let prefix = if folder.is_vault {
                "Vault: "
            } else {
                "Folder: "
            };
            let lbl = gtk4::Label::new(Some(&format!("{prefix}{}", folder.name)));
            lbl.set_halign(gtk4::Align::Start);
            lbl.add_css_class("typica-item-row");
            row.set_child(Some(&lbl));
            self.sidebar_list.append(&row);
        }

        for tag in self.workspace.tags() {
            let row = gtk4::ListBoxRow::new();
            row.set_widget_name(&format!("tag:{}", tag.name));
            let lbl = gtk4::Label::new(Some(&format!("#{}", tag.name)));
            lbl.set_halign(gtk4::Align::Start);
            lbl.add_css_class("typica-item-row");
            row.set_child(Some(&lbl));
            self.sidebar_list.append(&row);
        }
    }

    fn refresh_search_notice(&self) {
        let state = self.workspace.search_state();
        let active_q = self.search_entry.text();
        if active_q.trim().is_empty() {
            self.search_notice_label
                .remove_css_class("typica-status-error");
            self.search_notice_label.set_text("");
            self.search_notice_label.set_visible(false);
            return;
        }
        if let Some(ref err) = state.error_message {
            self.search_notice_label
                .add_css_class("typica-status-error");
            self.search_notice_label.set_text(err);
            self.search_notice_label.set_visible(true);
        } else if state.is_searching {
            self.search_notice_label
                .remove_css_class("typica-status-error");
            self.search_notice_label
                .set_text(&format!("Searching {}...", state.mode.label()));
            self.search_notice_label.set_visible(true);
        } else if let Some(ref notice) = state.notice {
            self.search_notice_label
                .remove_css_class("typica-status-error");
            self.search_notice_label.set_text(notice);
            self.search_notice_label.set_visible(true);
        } else {
            self.search_notice_label
                .remove_css_class("typica-status-error");
            self.search_notice_label.set_text("");
            self.search_notice_label.set_visible(false);
        }
    }

    fn append_search_hit_row(&self, hit: &WorkspaceSearchHit, selected_id: Option<&str>) {
        let row = gtk4::ListBoxRow::new();
        row.set_widget_name(&hit.item_id);

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.add_css_class("typica-item-row");
        if selected_id == Some(hit.item_id.as_str()) {
            col.add_css_class("typica-item-row-selected");
        }

        let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let title_lbl = gtk4::Label::new(Some(if hit.title.trim().is_empty() {
            "Untitled"
        } else {
            hit.title.as_str()
        }));
        title_lbl.set_halign(gtk4::Align::Start);
        title_lbl.set_hexpand(true);
        top_row.append(&title_lbl);

        let badge_text = format_search_hit_badges(hit);
        if !badge_text.is_empty() {
            let badge = gtk4::Label::new(Some(&badge_text));
            badge.add_css_class("typica-vim-badge");
            badge.add_css_class("dim-label");
            top_row.append(&badge);
        }
        col.append(&top_row);

        let snippet = truncate_snippet(&hit.snippet, 80);
        if !snippet.is_empty() {
            let snippet_lbl = gtk4::Label::new(Some(&snippet));
            snippet_lbl.set_halign(gtk4::Align::Start);
            snippet_lbl.set_wrap(true);
            snippet_lbl.add_css_class("dim-label");
            col.append(&snippet_lbl);
        }

        row.set_child(Some(&col));
        self.item_list.append(&row);
        if selected_id == Some(hit.item_id.as_str()) {
            self.item_list.select_row(Some(&row));
        }
    }

    fn refresh_item_list(&self, search_query: Option<&str>) {
        clear_list_box(&self.item_list);
        let in_trash = self.workspace.filter().trash_only;
        self.trash_bar
            .set_visible(in_trash && !self.workspace.is_app_locked());
        let selected_id = self.workspace.layout().draft.selected_item_id.as_deref();
        let effective_query = match search_query {
            Some(q) => q.to_string(),
            None => self.search_entry.text().to_string(),
        };
        let q = effective_query.trim();

        if !q.is_empty() && !in_trash {
            let state = self.workspace.search_state();
            let filter = self.workspace.filter();
            if state.matches_active_results(q, filter.kind, filter.folder_id.as_deref()) {
                for hit in &state.hits {
                    self.append_search_hit_row(hit, selected_id);
                }
            } else if let Ok(local_hits) =
                self.workspace
                    .search(q, filter.kind, filter.folder_id.as_deref(), 100, 0)
            {
                for hit in local_hits {
                    let is_vault = hit.encryption_mode == EncryptionMode::E2eeV1;
                    let wrapped = WorkspaceSearchHit::from_local(hit, is_vault);
                    self.append_search_hit_row(&wrapped, selected_id);
                }
            }
            self.refresh_search_notice();
            return;
        }

        self.refresh_search_notice();
        for item in self.workspace.items() {
            let row = gtk4::ListBoxRow::new();
            row.set_widget_name(&item.id);
            let title_text = if in_trash {
                if item.title.is_empty() {
                    format!("[TRASH] Untitled [{}]", item.kind)
                } else {
                    format!("[TRASH] {} [{}]", item.title, item.kind)
                }
            } else if item.pinned {
                format!("* {} [{}]", item.title, item.kind)
            } else if item.title.is_empty() {
                format!("Untitled [{}]", item.kind)
            } else {
                format!("{} [{}]", item.title, item.kind)
            };

            if in_trash {
                let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                row_box.add_css_class("typica-item-row");
                if selected_id == Some(item.id.as_str()) {
                    row_box.add_css_class("typica-item-row-selected");
                }
                let lbl = gtk4::Label::new(Some(&title_text));
                lbl.set_halign(gtk4::Align::Start);
                lbl.set_hexpand(true);
                lbl.set_wrap(true);
                let restore_btn = gtk4::Button::with_label("Restore");
                let purge_btn = gtk4::Button::with_label("Purge");
                purge_btn.add_css_class("destructive-action");
                if let Some(ref ctx_weak) = self.self_weak {
                    let ctx_r = ctx_weak.clone();
                    let id_r = item.id.clone();
                    restore_btn.connect_clicked(move |_| {
                        if let Some(ctx_rc) = ctx_r.upgrade() {
                            AppContext::restore_item_from_trash(&ctx_rc, &id_r);
                        }
                    });
                    let ctx_p = ctx_weak.clone();
                    let id_p = item.id.clone();
                    purge_btn.connect_clicked(move |_| {
                        if let Some(ctx_rc) = ctx_p.upgrade() {
                            AppContext::purge_item_permanently(&ctx_rc, &id_p);
                        }
                    });
                } else {
                    restore_btn.set_sensitive(false);
                    purge_btn.set_sensitive(false);
                }
                row_box.append(&lbl);
                row_box.append(&restore_btn);
                row_box.append(&purge_btn);
                row.set_child(Some(&row_box));
            } else {
                let lbl = gtk4::Label::new(Some(&title_text));
                lbl.set_halign(gtk4::Align::Start);
                lbl.add_css_class("typica-item-row");
                if selected_id == Some(item.id.as_str()) {
                    lbl.add_css_class("typica-item-row-selected");
                }
                row.set_child(Some(&lbl));
            }

            self.item_list.append(&row);
            if selected_id == Some(item.id.as_str()) {
                self.item_list.select_row(Some(&row));
            }
        }
    }

    fn set_error_status(&self, message: &str) {
        self.status_label.add_css_class("typica-status-error");
        self.status_label.set_text(message);
        self.status_label.set_visible(true);
    }

    fn set_info_status(&self, message: &str) {
        self.status_label.remove_css_class("typica-status-error");
        self.status_label.set_text(message);
        self.status_label.set_visible(true);
    }

    fn clear_status(&self) {
        self.status_label.remove_css_class("typica-status-error");
        self.status_label.set_text("");
        self.status_label.set_visible(false);
    }

    fn sync_editor_from_draft(ctx: &Rc<RefCell<Self>>) {
        let (
            app_locked,
            title,
            content,
            has_item,
            locked,
            detail,
            cached_blob,
            search_entry,
            search_mode_dropdown,
            title_entry,
            editor_buffer,
            editor_view,
            markdown_preview_buffer,
            markdown_preview_scroller,
            editor_mode_box,
            format_bar_box,
            find_bar_box,
            replace_row,
            find_entry,
            replace_entry,
            sync_flag,
            viewer_pane,
            config_btn,
            graph_btn,
            share_btn,
            export_btn,
            pin_btn,
            watch_btn,
            watch_in_flight,
            should_fetch_ai,
        ) = {
            let mut guard = ctx.borrow_mut();
            guard.vim_editor.clear_transient_state();
            guard.emacs_editor.clear_buffer_state();
            if guard.key_controller.mode() == KeymapMode::Vim {
                let vm = guard.key_controller.vim_mode();
                guard.vim_editor.sync_mode(vm);
            }
            guard.refresh_inspector();
            guard.update_security_badge();
            guard.sync_nav_and_tabs_ui();
            let app_locked = guard.workspace.is_app_locked();
            let detail = if app_locked {
                None
            } else {
                guard
                    .workspace
                    .layout()
                    .draft
                    .selected_item_id
                    .as_deref()
                    .and_then(|id| guard.workspace.get_item_snapshot(id).ok().flatten())
            };
            let cached_blob = detail
                .as_ref()
                .and_then(|d| d.item.blob_sha256.as_deref())
                .and_then(|sha| guard.workspace.get_cached_blob(sha).ok().flatten());
            let ai_state = guard.workspace.ai_state();
            let should_fetch_ai = !app_locked
                && guard.workspace.layout().is_inspector_open
                && guard.workspace.layout().draft.selected_item_id.is_some()
                && !ai_state.is_vault_blocked
                && !ai_state.is_loading_status
                && ai_state.status.is_none()
                && ai_state.error_message.is_none()
                && (guard.workspace.is_signed_in() || guard.workspace.is_sync_configured());
            (
                app_locked,
                if app_locked {
                    String::new()
                } else {
                    guard.workspace.layout().draft.title_draft.clone()
                },
                if app_locked {
                    String::new()
                } else {
                    guard.workspace.layout().draft.content_draft.clone()
                },
                !app_locked && guard.workspace.layout().draft.selected_item_id.is_some(),
                app_locked || guard.workspace.layout().draft.locked,
                detail,
                cached_blob,
                guard.search_entry.clone(),
                guard.search_mode_dropdown.clone(),
                guard.title_entry.clone(),
                guard.editor_buffer.clone(),
                guard.editor_view.clone(),
                guard.markdown_preview_buffer.clone(),
                guard.markdown_preview_scroller.clone(),
                guard.editor_mode_box.clone(),
                guard.format_bar_box.clone(),
                guard.find_bar_box.clone(),
                guard.replace_row.clone(),
                guard.find_entry.clone(),
                guard.replace_entry.clone(),
                guard.sync_programmatic_edit.clone(),
                guard.viewer_pane.clone(),
                guard.config_btn.clone(),
                guard.graph_btn.clone(),
                guard.share_btn.clone(),
                guard.export_btn.clone(),
                guard.pin_btn.clone(),
                guard.watch_btn.clone(),
                guard.watch_in_flight,
                should_fetch_ai,
            )
        };
        let edit_guard = ProgrammaticEditGuard::new(sync_flag);
        search_entry.set_sensitive(!app_locked);
        search_mode_dropdown.set_sensitive(!app_locked);
        title_entry.set_text(&title);
        editor_buffer.set_text(&content);
        let in_trash = detail.as_ref().is_some_and(|d| d.item.deleted_at.is_some());
        let is_md = detail
            .as_ref()
            .is_some_and(|d| d.item.kind == ItemKind::Markdown);
        title_entry.set_sensitive(has_item && !locked && !in_trash);
        editor_view.set_editable(has_item && !locked && !in_trash);
        format_bar_box.set_visible(should_show_markdown_format_bar(
            app_locked, has_item, locked, in_trash, is_md,
        ));
        config_btn.set_sensitive(!app_locked);
        graph_btn.set_sensitive(!app_locked);
        share_btn.set_sensitive(has_item && !in_trash);
        export_btn.set_sensitive(has_item && !in_trash);
        pin_btn.set_label(format_pin_button_label(
            detail.as_ref().is_some_and(|d| d.item.pinned),
        ));
        pin_btn.set_sensitive(has_item && !locked && !in_trash);
        watch_btn.set_sensitive(!app_locked && !watch_in_flight);
        if app_locked {
            markdown_preview_buffer.set_text("");
            markdown_preview_scroller.set_visible(false);
            editor_mode_box.set_visible(false);
            format_bar_box.set_visible(false);
            find_entry.set_text("");
            replace_entry.set_text("");
            find_bar_box.set_visible(false);
            replace_row.set_visible(false);
            drop(edit_guard);
            viewer_pane.load_item(None, "", None);
            Self::sync_split_panes_ui(ctx);
            return;
        }
        drop(edit_guard);
        viewer_pane.load_item(detail.as_ref(), &content, cached_blob.as_deref());
        Self::sync_editor_presentation_ui(ctx);
        Self::sync_find_replace_ui(ctx, false, false);
        Self::sync_split_panes_ui(ctx);
        if should_fetch_ai {
            Self::trigger_ai_status_refresh(ctx);
        }
    }

    fn sync_split_panes_ui(ctx: &Rc<RefCell<Self>>) {
        let (
            app_locked,
            split_orientation,
            active_split_pane,
            inactive_detail,
            active_theme,
            layout_mode,
            window_width,
            split_start_is_active,
            split_paned,
            active_pane_box,
            active_pane_banner_row,
            active_pane_badge,
            secondary_pane_box,
            secondary_pane_badge,
            secondary_title_label,
            secondary_preview_view,
            secondary_preview_buffer,
            decorator,
        ) = {
            let guard = ctx.borrow();
            let app_locked = guard.workspace.is_app_locked();
            let split_orientation = guard.workspace.layout().split_orientation;
            let active_split_pane = guard.workspace.layout().active_split_pane;
            let inactive_detail = if !app_locked && split_orientation != SplitOrientation::None {
                guard
                    .workspace
                    .layout()
                    .inactive_split_item_id()
                    .and_then(|id| guard.workspace.get_item_snapshot(id).ok().flatten())
            } else {
                None
            };
            let width = if guard.window.width() > 0 {
                guard.window.width()
            } else {
                guard.window.default_width()
            };
            (
                app_locked,
                split_orientation,
                active_split_pane,
                inactive_detail,
                guard.workspace.active_theme().clone(),
                guard.workspace.layout().mode,
                width,
                guard.split_start_is_active,
                guard.split_paned.clone(),
                guard.active_pane_box.clone(),
                guard.active_pane_banner_row.clone(),
                guard.active_pane_badge.clone(),
                guard.secondary_pane_box.clone(),
                guard.secondary_pane_badge.clone(),
                guard.secondary_title_label.clone(),
                guard.secondary_preview_view.clone(),
                guard.secondary_preview_buffer.clone(),
                guard.decorator.clone(),
            )
        };

        let show_split = should_show_secondary_split_pane(app_locked, split_orientation);
        if !show_split {
            active_pane_banner_row.set_visible(false);
            secondary_pane_box.set_visible(false);
            secondary_title_label.set_text("");
            secondary_preview_buffer.set_text("");
            if !split_start_is_active {
                split_paned.set_start_child(None::<&gtk4::Widget>);
                split_paned.set_end_child(None::<&gtk4::Widget>);
                split_paned.set_start_child(Some(&active_pane_box));
                split_paned.set_end_child(Some(&secondary_pane_box));
                ctx.borrow_mut().split_start_is_active = true;
            }
            return;
        }

        split_paned.set_orientation(match split_orientation {
            SplitOrientation::Vertical => gtk4::Orientation::Vertical,
            SplitOrientation::Horizontal | SplitOrientation::None => gtk4::Orientation::Horizontal,
        });

        let want_active_first = split_pane_child_order_active_first(active_split_pane);
        if want_active_first != split_start_is_active {
            split_paned.set_start_child(None::<&gtk4::Widget>);
            split_paned.set_end_child(None::<&gtk4::Widget>);
            if want_active_first {
                split_paned.set_start_child(Some(&active_pane_box));
                split_paned.set_end_child(Some(&secondary_pane_box));
            } else {
                split_paned.set_start_child(Some(&secondary_pane_box));
                split_paned.set_end_child(Some(&active_pane_box));
            }
            ctx.borrow_mut().split_start_is_active = want_active_first;
        }

        active_pane_badge.set_text(format_active_pane_header(active_split_pane));
        active_pane_banner_row.set_visible(true);

        let has_item = inactive_detail.is_some();
        let locked = inactive_detail
            .as_ref()
            .is_some_and(|d| d.decryption_locked);
        let title_opt = inactive_detail.as_ref().map(|d| d.item.title.as_str());
        let (badge_text, title_text) =
            format_secondary_pane_header(active_split_pane, title_opt, locked, has_item);
        secondary_pane_badge.set_text(badge_text);
        secondary_title_label.set_text(&title_text);

        let (body_text, is_md) = format_secondary_pane_body(inactive_detail.as_ref());
        secondary_preview_buffer.set_text(&body_text);
        let pane_width = if split_orientation == SplitOrientation::Horizontal
            && layout_mode != LayoutMode::Compact
        {
            (window_width / 2).max(260)
        } else {
            window_width
        };
        if is_md {
            secondary_preview_view.remove_css_class("typica-mono-editor");
            secondary_preview_view.add_css_class("typica-prose-editor");
        } else {
            secondary_preview_view.remove_css_class("typica-prose-editor");
            secondary_preview_view.add_css_class("typica-mono-editor");
        }
        let dec = decorator.borrow();
        dec.apply_typography_to_view(&secondary_preview_view, &active_theme, pane_width);
        if is_md {
            dec.decorate_preview(&secondary_preview_buffer, &active_theme);
        }
        secondary_pane_box.set_visible(true);
    }

    fn focus_active_split_editor(ctx: &Rc<RefCell<Self>>) {
        let target: gtk4::Widget = {
            let guard = ctx.borrow();
            if guard.workspace.is_app_locked() {
                return;
            }
            guard
                .active_find_target()
                .map(|(v, _, _)| v.upcast())
                .unwrap_or_else(|| guard.editor_view.clone().upcast())
        };
        target.grab_focus();
    }

    fn sync_nav_and_tabs_ui(&self) {
        let app_locked = self.workspace.is_app_locked();
        let can_back = !app_locked && self.workspace.layout().can_go_back();
        let can_forward = !app_locked && self.workspace.layout().can_go_forward();
        self.nav_back_btn.set_sensitive(can_back);
        self.nav_forward_btn.set_sensitive(can_forward);
        clear_box(&self.tabs_box);
        if app_locked {
            self.nav_tabs_row.set_visible(false);
            return;
        }
        let open_tabs = self.workspace.layout().open_tabs().to_vec();
        self.nav_tabs_row.set_visible(should_show_nav_tabs_bar(
            app_locked,
            open_tabs.len(),
            can_back,
            can_forward,
        ));
        let active_id = self
            .workspace
            .layout()
            .draft
            .selected_item_id
            .as_deref()
            .map(str::to_string);

        for tab_id in open_tabs {
            let title = self
                .workspace
                .get_item_snapshot(&tab_id)
                .ok()
                .flatten()
                .map(|d| {
                    if d.decryption_locked {
                        "Locked Item".to_string()
                    } else {
                        d.item.title
                    }
                })
                .unwrap_or_else(|| "Untitled".to_string());
            let is_active = active_id.as_deref() == Some(tab_id.as_str());
            let pill = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            pill.add_css_class("linked");
            let tab_btn = gtk4::Button::with_label(&format_tab_button_title(&title));
            if is_active {
                tab_btn.add_css_class("suggested-action");
            } else {
                tab_btn.add_css_class("flat");
            }
            let close_btn = gtk4::Button::with_label("×");
            close_btn.add_css_class("flat");
            close_btn.set_tooltip_text(Some("Close Tab"));

            if let Some(ref ctx_weak) = self.self_weak {
                let ctx_open = ctx_weak.clone();
                let open_id = tab_id.clone();
                tab_btn.connect_clicked(move |_| {
                    if let Some(ctx_rc) = ctx_open.upgrade() {
                        AppContext::switch_to_tab(&ctx_rc, &open_id);
                    }
                });
                let ctx_close = ctx_weak.clone();
                let close_id = tab_id.clone();
                close_btn.connect_clicked(move |_| {
                    if let Some(ctx_rc) = ctx_close.upgrade() {
                        AppContext::close_tab_by_id(&ctx_rc, &close_id);
                    }
                });
            } else {
                tab_btn.set_sensitive(false);
                close_btn.set_sensitive(false);
            }

            pill.append(&tab_btn);
            pill.append(&close_btn);
            self.tabs_box.append(&pill);
        }
    }

    fn switch_to_tab(ctx: &Rc<RefCell<Self>>, item_id: &str) {
        let should_sync = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() {
                return;
            }
            if guard.workspace.layout().draft.selected_item_id.as_deref() == Some(item_id) {
                false
            } else {
                match guard.workspace.select_item(Some(item_id)) {
                    Ok(_) => {
                        guard.clear_status();
                        guard.refresh_item_list(None);
                        true
                    }
                    Err(err) => {
                        guard.set_error_status(&format!(
                            "Could not switch tab; unsaved draft preserved: {err}"
                        ));
                        false
                    }
                }
            }
        };
        if should_sync {
            if ctx.borrow().should_rerun_active_search() {
                Self::trigger_search(ctx);
            }
            Self::sync_editor_from_draft(ctx);
        }
    }

    fn close_tab_by_id(ctx: &Rc<RefCell<Self>>, item_id: &str) {
        let (closed, should_sync_editor) = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() {
                return;
            }
            let prev_selected_id = guard.workspace.layout().draft.selected_item_id.clone();
            match guard.workspace.close_tab(item_id) {
                Ok(true) => {
                    guard.clear_status();
                    guard.refresh_item_list(None);
                    let next_selected_id = guard.workspace.layout().draft.selected_item_id.clone();
                    let active_changed = should_sync_editor_after_tab_change(
                        prev_selected_id.as_deref(),
                        next_selected_id.as_deref(),
                    );
                    if !active_changed {
                        guard.refresh_inspector();
                        guard.sync_nav_and_tabs_ui();
                    }
                    (true, active_changed)
                }
                Ok(false) => {
                    guard.sync_nav_and_tabs_ui();
                    (false, false)
                }
                Err(err) => {
                    guard.set_error_status(&format!("Could not close tab: {err}"));
                    guard.sync_nav_and_tabs_ui();
                    (false, false)
                }
            }
        };
        if closed && should_sync_editor {
            if ctx.borrow().should_rerun_active_search() {
                Self::trigger_search(ctx);
            }
            Self::sync_editor_from_draft(ctx);
        }
    }

    fn apply_pane_focus(ctx: &Rc<RefCell<Self>>, pane: FocusPane) {
        let (outer_show, inner_show) = pane_focus_split_visibility(pane);
        let (target_widget, should_refresh_ai) = {
            let mut guard = ctx.borrow_mut();
            let width = if guard.window.width() > 0 {
                guard.window.width()
            } else {
                guard.window.default_width()
            };
            guard.apply_adaptive_layout(width);
            guard.outer_split.set_show_content(outer_show);
            guard.inner_split.set_show_content(inner_show);
            let mut refresh_ai = false;
            let widget: gtk4::Widget = match pane {
                FocusPane::Sidebar => guard
                    .sidebar_list
                    .selected_row()
                    .map(|r| r.upcast())
                    .unwrap_or_else(|| guard.sidebar_list.clone().upcast()),
                FocusPane::List => guard
                    .item_list
                    .selected_row()
                    .map(|r| r.upcast())
                    .unwrap_or_else(|| guard.item_list.clone().upcast()),
                FocusPane::Editor => guard
                    .active_find_target()
                    .map(|(v, _, _)| v.upcast())
                    .unwrap_or_else(|| guard.editor_view.clone().upcast()),
                FocusPane::Inspector => {
                    guard.refresh_inspector();
                    refresh_ai = !guard.workspace.is_app_locked()
                        && guard.workspace.layout().is_inspector_open
                        && guard.workspace.layout().draft.selected_item_id.is_some()
                        && !guard.workspace.ai_state().is_vault_blocked
                        && (guard.workspace.is_signed_in() || guard.workspace.is_sync_configured());
                    if guard.item_org_section_box.is_visible() {
                        guard.item_folder_dropdown.clone().upcast()
                    } else if guard.trash_item_actions_box.is_visible() {
                        guard.trash_restore_btn.clone().upcast()
                    } else if guard.ai_refresh_btn.is_sensitive() {
                        guard.ai_refresh_btn.clone().upcast()
                    } else {
                        guard.inspector_box.clone().upcast()
                    }
                }
            };
            (widget, refresh_ai)
        };
        target_widget.grab_focus();
        if should_refresh_ai {
            Self::trigger_ai_status_refresh(ctx);
        }
    }

    fn focus_workspace_search(ctx: &Rc<RefCell<Self>>) {
        let (outer_show, inner_show) = pane_focus_split_visibility(FocusPane::List);
        let search_entry = {
            let mut guard = ctx.borrow_mut();
            let width = if guard.window.width() > 0 {
                guard.window.width()
            } else {
                guard.window.default_width()
            };
            guard.apply_adaptive_layout(width);
            guard.outer_split.set_show_content(outer_show);
            guard.inner_split.set_show_content(inner_show);
            guard.workspace.layout_mut().is_search_focused = false;
            guard.search_entry.clone()
        };
        search_entry.grab_focus();
    }

    fn sync_cursor_selection_from_active_buffer(&mut self) {
        if let Some((_, buf, _)) = self.active_find_target() {
            let (cursor_char, sel_len) = buffer_selection_char_range(&buf);
            let layout = self.workspace.layout_mut();
            layout.editor_cursor_offset = cursor_char;
            layout.editor_selection_len = sel_len;
        }
    }

    fn active_find_target(&self) -> Option<(gtk4::TextView, gtk4::TextBuffer, Option<ItemKind>)> {
        if self.workspace.is_app_locked() || self.workspace.layout().draft.locked {
            return None;
        }
        let item_id = self.workspace.layout().draft.selected_item_id.as_deref()?;
        let detail = self.workspace.get_item_snapshot(item_id).ok().flatten()?;
        if detail.decryption_locked {
            return None;
        }
        match detail.item.kind {
            ItemKind::Markdown | ItemKind::Plaintext => {
                Some((self.editor_view.clone(), self.editor_buffer.clone(), None))
            }
            ItemKind::Json | ItemKind::Xml | ItemKind::Html => self
                .viewer_pane
                .active_source_view_and_buffer(detail.item.kind)
                .map(|(v, b)| (v, b, Some(detail.item.kind))),
            ItemKind::Jsonl if detail.item.blob_sha256.is_none() => self
                .viewer_pane
                .active_source_view_and_buffer(ItemKind::Jsonl)
                .map(|(v, b)| (v, b, Some(ItemKind::Jsonl))),
            _ => None,
        }
    }

    fn sync_editor_presentation_ui(ctx: &Rc<RefCell<Self>>) {
        let (
            app_locked,
            has_item,
            locked,
            is_md,
            mode,
            layout_mode,
            window_width,
            active_theme,
            find_replace,
            decorator,
            editor_view,
            editor_buffer,
            editor_split_paned,
            markdown_preview_scroller,
            markdown_preview_view,
            markdown_preview_buffer,
            editor_mode_box,
            mode_live_btn,
            mode_source_btn,
            mode_split_btn,
            sync_flag,
        ) = {
            let guard = ctx.borrow();
            let app_locked = guard.workspace.is_app_locked();
            let has_item = !app_locked && guard.workspace.layout().draft.selected_item_id.is_some();
            let locked = app_locked || guard.workspace.layout().draft.locked;
            let detail = if app_locked {
                None
            } else {
                guard
                    .workspace
                    .layout()
                    .draft
                    .selected_item_id
                    .as_deref()
                    .and_then(|id| guard.workspace.get_item_snapshot(id).ok().flatten())
            };
            let is_md = !app_locked
                && has_item
                && !locked
                && detail
                    .as_ref()
                    .is_some_and(|d| d.item.kind == ItemKind::Markdown);
            let width = if guard.window.width() > 0 {
                guard.window.width()
            } else {
                guard.window.default_width()
            };
            (
                app_locked,
                has_item,
                locked,
                is_md,
                guard.workspace.layout().editor_presentation_mode,
                guard.workspace.layout().mode,
                width,
                guard.workspace.active_theme().clone(),
                guard.workspace.layout().find_replace.clone(),
                guard.decorator.clone(),
                guard.editor_view.clone(),
                guard.editor_buffer.clone(),
                guard.editor_split_paned.clone(),
                guard.markdown_preview_scroller.clone(),
                guard.markdown_preview_view.clone(),
                guard.markdown_preview_buffer.clone(),
                guard.editor_mode_box.clone(),
                guard.mode_live_btn.clone(),
                guard.mode_source_btn.clone(),
                guard.mode_split_btn.clone(),
                guard.sync_programmatic_edit.clone(),
            )
        };
        let _edit_guard = ProgrammaticEditGuard::new(sync_flag);
        editor_mode_box.set_visible(!app_locked && has_item && !locked && is_md);
        match mode {
            EditorPresentationMode::LivePreview => mode_live_btn.set_active(true),
            EditorPresentationMode::Source => mode_source_btn.set_active(true),
            EditorPresentationMode::Split => mode_split_btn.set_active(true),
        }
        let show_split = should_show_split_preview(is_md, mode);
        markdown_preview_scroller.set_visible(show_split);
        editor_split_paned.set_orientation(if layout_mode == LayoutMode::Compact {
            gtk4::Orientation::Vertical
        } else {
            gtk4::Orientation::Horizontal
        });
        if editor_uses_monospace(is_md, mode) {
            editor_view.remove_css_class("typica-prose-editor");
            editor_view.add_css_class("typica-mono-editor");
        } else {
            editor_view.remove_css_class("typica-mono-editor");
            editor_view.add_css_class("typica-prose-editor");
        }
        {
            let mut dec = decorator.borrow_mut();
            dec.invalidate();
            let editor_width = if show_split && layout_mode != LayoutMode::Compact {
                (window_width / 2).max(260)
            } else {
                window_width
            };
            dec.apply_typography_to_view(&editor_view, &active_theme, editor_width);
            if should_decorate_markdown_editor(is_md, mode) {
                dec.decorate_if_safe(&editor_buffer, &active_theme, true);
            } else {
                dec.clear_markdown_decoration(&editor_buffer);
            }
            if show_split {
                let text = editor_buffer
                    .text(
                        &editor_buffer.start_iter(),
                        &editor_buffer.end_iter(),
                        false,
                    )
                    .to_string();
                markdown_preview_buffer.set_text(&text);
                dec.apply_typography_to_view(&markdown_preview_view, &active_theme, editor_width);
                dec.decorate_preview(&markdown_preview_buffer, &active_theme);
            }
        }
        if is_md {
            apply_find_highlights(&editor_buffer, &find_replace, &active_theme);
        }
    }

    fn sync_find_replace_ui(ctx: &Rc<RefCell<Self>>, select_active: bool, focus_find_entry: bool) {
        let (
            app_locked,
            has_item,
            locked,
            in_trash,
            find_replace,
            active_theme,
            target,
            viewer_pane,
            editor_buffer,
            find_bar_box,
            replace_row,
            find_entry,
            replace_entry,
            find_case_btn,
            find_count_label,
            find_prev_btn,
            find_next_btn,
            find_replace_toggle_btn,
            replace_one_btn,
            replace_all_btn,
            sync_flag,
        ) = {
            let guard = ctx.borrow();
            let app_locked = guard.workspace.is_app_locked();
            let has_item = !app_locked && guard.workspace.layout().draft.selected_item_id.is_some();
            let locked = app_locked || guard.workspace.layout().draft.locked;
            let detail = if app_locked {
                None
            } else {
                guard
                    .workspace
                    .layout()
                    .draft
                    .selected_item_id
                    .as_deref()
                    .and_then(|id| guard.workspace.get_item_snapshot(id).ok().flatten())
            };
            let in_trash = detail.as_ref().is_some_and(|d| d.item.deleted_at.is_some());
            (
                app_locked,
                has_item,
                locked,
                in_trash,
                guard.workspace.layout().find_replace.clone(),
                guard.workspace.active_theme().clone(),
                guard.active_find_target(),
                guard.viewer_pane.clone(),
                guard.editor_buffer.clone(),
                guard.find_bar_box.clone(),
                guard.replace_row.clone(),
                guard.find_entry.clone(),
                guard.replace_entry.clone(),
                guard.find_case_btn.clone(),
                guard.find_count_label.clone(),
                guard.find_prev_btn.clone(),
                guard.find_next_btn.clone(),
                guard.find_replace_toggle_btn.clone(),
                guard.replace_one_btn.clone(),
                guard.replace_all_btn.clone(),
                guard.sync_programmatic_edit.clone(),
            )
        };
        {
            let _edit_guard = ProgrammaticEditGuard::new(sync_flag);
            if app_locked || !has_item || locked || target.is_none() {
                find_bar_box.set_visible(false);
                replace_row.set_visible(false);
                if app_locked {
                    find_entry.set_text("");
                    replace_entry.set_text("");
                }
                apply_find_highlights(
                    &editor_buffer,
                    &EditorFindReplaceState::default(),
                    &active_theme,
                );
                return;
            }
            find_bar_box.set_visible(find_replace.visible);
            replace_row.set_visible(find_replace.visible && find_replace.replace_visible);
            if find_entry.text().as_str() != find_replace.query {
                find_entry.set_text(&find_replace.query);
            }
            if replace_entry.text().as_str() != find_replace.replacement {
                replace_entry.set_text(&find_replace.replacement);
            }
            find_case_btn.set_active(find_replace.case_sensitive);
            find_replace_toggle_btn.set_active(find_replace.replace_visible);
            find_count_label.set_text(&format_find_match_badge(&find_replace));
            let has_matches = !find_replace.matches.is_empty();
            find_prev_btn.set_sensitive(has_matches);
            find_next_btn.set_sensitive(has_matches);
            let can_replace =
                can_replace_in_editor(has_item, locked, in_trash, find_replace.matches.len());
            replace_entry.set_sensitive(has_item && !locked && !in_trash);
            replace_one_btn.set_sensitive(can_replace);
            replace_all_btn.set_sensitive(can_replace);

            if let Some((ref view, ref buf, viewer_kind)) = target {
                let has_active_match = find_replace.active_match_range.is_some();
                if should_reveal_source_for_find(
                    find_replace.visible,
                    select_active,
                    has_active_match,
                ) && let Some(kind) = viewer_kind
                {
                    viewer_pane.reveal_source_for_find(kind);
                }
                apply_find_highlights(buf, &find_replace, &active_theme);
                if should_select_active_find_match(select_active, has_active_match)
                    && let Some(range) = find_replace.active_match_range
                {
                    select_and_scroll_find_match(view, buf, range);
                }
            }
        }
        if focus_find_entry && find_replace.visible {
            find_entry.grab_focus();
        }
    }

    fn trigger_replace_current(ctx: &Rc<RefCell<Self>>) {
        let edits = {
            let mut guard = ctx.borrow_mut();
            guard.sync_cursor_selection_from_active_buffer();
            if guard
                .workspace
                .is_active_item_replaceable()
                .unwrap_or(false)
                && guard.workspace.layout_mut().replace_current_editor_match()
            {
                guard.workspace.layout_mut().take_last_replace_edits()
            } else {
                Vec::new()
            }
        };
        if !edits.is_empty() {
            Self::apply_draft_content_to_active_buffer_after_replace(ctx, &edits);
        }
    }

    fn attach_mode_toggle_handler(
        btn: &gtk4::ToggleButton,
        mode: EditorPresentationMode,
        sync_flag: &Rc<Cell<bool>>,
        ctx: &Rc<RefCell<Self>>,
    ) {
        let ctx_ref = ctx.clone();
        let flag = sync_flag.clone();
        btn.connect_toggled(move |toggle| {
            if flag.get() || !toggle.is_active() {
                return;
            }
            {
                let mut guard = ctx_ref.borrow_mut();
                if guard.workspace.is_app_locked() {
                    return;
                }
                guard
                    .workspace
                    .layout_mut()
                    .set_editor_presentation_mode(mode);
            }
            Self::sync_editor_presentation_ui(&ctx_ref);
        });
    }

    fn attach_find_escape_handler(widget: &impl IsA<gtk4::Widget>, ctx: &Rc<RefCell<Self>>) {
        let key_ctrl = gtk4::EventControllerKey::new();
        let ctx_ref = ctx.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                ctx_ref
                    .borrow_mut()
                    .workspace
                    .layout_mut()
                    .close_editor_find();
                Self::sync_find_replace_ui(&ctx_ref, false, false);
                ctx_ref.borrow().editor_view.grab_focus();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        widget.add_controller(key_ctrl);
    }

    fn apply_draft_content_to_active_buffer_after_replace(
        ctx: &Rc<RefCell<Self>>,
        edits: &[TextBufferEdit],
    ) {
        Self::apply_draft_content_to_active_buffer(ctx, edits, true);
    }

    fn apply_draft_content_to_active_buffer_after_transform(
        ctx: &Rc<RefCell<Self>>,
        edits: &[TextBufferEdit],
    ) {
        Self::apply_draft_content_to_active_buffer(ctx, edits, false);
    }

    fn apply_draft_content_to_active_buffer(
        ctx: &Rc<RefCell<Self>>,
        edits: &[TextBufferEdit],
        select_find_match: bool,
    ) {
        let (
            content,
            kind,
            mime_type,
            mode,
            cursor_offset,
            selection_len,
            active_match_range,
            active_theme,
            sync_flag,
            decorator,
            editor_view,
            editor_buffer,
            markdown_preview_buffer,
            viewer_pane,
        ) = {
            let guard = ctx.borrow();
            let detail = guard
                .workspace
                .layout()
                .draft
                .selected_item_id
                .as_deref()
                .and_then(|id| guard.workspace.get_item_snapshot(id).ok().flatten());
            (
                guard.workspace.layout().draft.content_draft.clone(),
                detail.as_ref().map(|d| d.item.kind),
                detail
                    .as_ref()
                    .map(|d| d.item.mime_type.clone())
                    .unwrap_or_default(),
                guard.workspace.layout().editor_presentation_mode,
                guard.workspace.layout().editor_cursor_offset,
                guard.workspace.layout().editor_selection_len,
                guard.workspace.layout().find_replace.active_match_range,
                guard.workspace.active_theme().clone(),
                guard.sync_programmatic_edit.clone(),
                guard.decorator.clone(),
                guard.editor_view.clone(),
                guard.editor_buffer.clone(),
                guard.markdown_preview_buffer.clone(),
                guard.viewer_pane.clone(),
            )
        };
        {
            let _edit_guard = ProgrammaticEditGuard::new(sync_flag);
            match kind {
                None | Some(ItemKind::Markdown) | Some(ItemKind::Plaintext) => {
                    if !select_find_match {
                        apply_buffer_transform_undoable(
                            &editor_view,
                            &editor_buffer,
                            edits,
                            &content,
                            cursor_offset,
                            selection_len,
                        );
                    } else {
                        apply_buffer_edits_undoable(&editor_buffer, edits, &content);
                        if active_match_range.is_none() {
                            apply_buffer_selection_chars(&editor_buffer, cursor_offset, 0);
                        }
                    }
                    let is_md = kind == Some(ItemKind::Markdown);
                    let mut dec = decorator.borrow_mut();
                    dec.invalidate();
                    if should_decorate_markdown_editor(is_md, mode) {
                        dec.decorate_if_safe(&editor_buffer, &active_theme, true);
                    } else {
                        dec.clear_markdown_decoration(&editor_buffer);
                    }
                    if should_show_split_preview(is_md, mode) {
                        markdown_preview_buffer.set_text(&content);
                        dec.decorate_preview(&markdown_preview_buffer, &active_theme);
                    }
                }
                Some(k) => {
                    viewer_pane.update_source_text(k, &content, &mime_type, edits);
                    if let Some((ref view, ref buf)) = viewer_pane.active_source_view_and_buffer(k)
                    {
                        if !select_find_match {
                            apply_buffer_selection_chars(buf, cursor_offset, selection_len);
                            let insert_mark = buf.get_insert();
                            view.scroll_mark_onscreen(&insert_mark);
                        } else if active_match_range.is_none() {
                            apply_buffer_selection_chars(buf, cursor_offset, 0);
                        }
                    }
                }
            }
        }
        if matches!(
            kind,
            None | Some(ItemKind::Markdown) | Some(ItemKind::Plaintext)
        ) && !edits.is_empty()
        {
            let mut guard = ctx.borrow_mut();
            guard.emacs_editor.invalidate_yank_pop();
            for edit in edits.iter().rev() {
                let deleted = edit.char_end.saturating_sub(edit.char_start);
                let inserted = edit.replacement.chars().count();
                guard
                    .emacs_editor
                    .adjust_marks_for_edit(edit.char_start, deleted, inserted);
            }
        }
        Self::sync_find_replace_ui(ctx, select_find_match, false);
    }

    fn refresh_inspector(&self) {
        self.inspector_box
            .set_visible(self.workspace.layout().is_inspector_open);
        if self.workspace.is_app_locked() {
            self.inspector_meta_label.set_text("Workspace locked");
            self.item_org_section_box.set_visible(false);
            self.trash_item_actions_box.set_visible(false);
            self.ai_section_box.set_visible(false);
            self.revisions_section_box.set_visible(false);
            clear_list_box(&self.revisions_list);
            *self.last_inspector_item.borrow_mut() = None;
            return;
        }
        let Some(item_id) = self.workspace.layout().draft.selected_item_id.as_deref() else {
            self.inspector_meta_label.set_text("No item selected");
            self.item_org_section_box.set_visible(false);
            self.trash_item_actions_box.set_visible(false);
            self.ai_section_box.set_visible(false);
            self.revisions_section_box.set_visible(false);
            clear_list_box(&self.revisions_list);
            *self.last_inspector_item.borrow_mut() = None;
            return;
        };
        let detail = self.workspace.get_item_snapshot(item_id).ok().flatten();
        let in_trash = detail.as_ref().is_some_and(|d| d.item.deleted_at.is_some());
        if let Some(ref detail) = detail {
            let tags: Vec<&str> = detail.tags.iter().map(|t| t.name.as_str()).collect();
            let folder_name = detail
                .item
                .folder_id
                .as_deref()
                .and_then(|fid| self.workspace.folders().iter().find(|f| f.id == fid))
                .map(|f| f.name.as_str())
                .unwrap_or("None");
            let status_line = if in_trash { "Status: In Trash\n" } else { "" };
            let summary = format!(
                "{status_line}ID: {}\nKind: {}\nRevision: {}\nPinned: {}\nFolder: {}\nTags: {}\nBacklinks: {}\nOutgoing: {}",
                detail.item.id,
                detail.item.kind,
                detail.item.revision,
                if detail.item.pinned { "Yes" } else { "No" },
                folder_name,
                if tags.is_empty() {
                    "none".to_string()
                } else {
                    tags.join(", ")
                },
                detail.backlinks.len(),
                detail.outgoing_links.len()
            );
            self.inspector_meta_label.set_text(&summary);
        }

        if in_trash {
            self.item_org_section_box.set_visible(false);
            self.trash_item_actions_box.set_visible(true);
            self.trash_restore_btn.set_sensitive(true);
            self.trash_purge_btn.set_sensitive(true);
        } else if let Some(ref d) = detail {
            self.trash_item_actions_box.set_visible(false);
            self.item_org_section_box.set_visible(true);
            let editable = !d.decryption_locked;
            let folders = self.workspace.folders();
            let mut folder_choices = vec![(None, "(No Folder)".to_string())];
            folder_choices.extend(
                build_parent_folder_choices(folders, None)
                    .into_iter()
                    .skip(1),
            );
            let folder_labels: Vec<&str> = folder_choices.iter().map(|(_, l)| l.as_str()).collect();
            let folder_model = gtk4::StringList::new(&folder_labels);
            self.item_folder_dropdown.set_model(Some(&folder_model));
            let selected_folder_idx = folder_choices
                .iter()
                .position(|(id, _)| *id == d.item.folder_id)
                .unwrap_or(0);
            self.item_folder_dropdown
                .set_selected(selected_folder_idx as u32);
            *self.item_folder_choices.borrow_mut() = folder_choices;
            self.item_folder_dropdown.set_sensitive(editable);
            self.item_move_folder_btn.set_sensitive(editable);

            let tags_csv = d
                .tags
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let key = (d.item.id.clone(), d.item.revision, tags_csv.clone());
            if self.last_inspector_item.borrow().as_ref() != Some(&key) {
                self.item_tags_entry.set_text(&tags_csv);
                *self.last_inspector_item.borrow_mut() = Some(key);
            }
            self.item_tags_entry.set_sensitive(editable);
            self.item_tags_save_btn.set_sensitive(editable);

            let tag_names: Vec<String> = self
                .workspace
                .tags()
                .iter()
                .map(|t| t.name.clone())
                .collect();
            if tag_names.is_empty() {
                let empty_model = gtk4::StringList::new(&["(No workspace tags)"]);
                self.item_tag_add_dropdown.set_model(Some(&empty_model));
                self.item_tag_add_dropdown.set_selected(0);
                self.item_tag_add_dropdown.set_sensitive(false);
                self.item_tag_add_btn.set_sensitive(false);
            } else {
                let tag_refs: Vec<&str> = tag_names.iter().map(String::as_str).collect();
                let tag_model = gtk4::StringList::new(&tag_refs);
                self.item_tag_add_dropdown.set_model(Some(&tag_model));
                self.item_tag_add_dropdown.set_selected(0);
                self.item_tag_add_dropdown.set_sensitive(editable);
                self.item_tag_add_btn.set_sensitive(editable);
            }
            *self.item_tag_add_choices.borrow_mut() = tag_names;
            self.item_manage_tags_btn.set_sensitive(true);
            self.item_pin_btn
                .set_label(format_pin_button_label(d.item.pinned));
            self.item_pin_btn.set_sensitive(editable);
            self.item_soft_delete_btn.set_sensitive(true);
        } else {
            self.item_org_section_box.set_visible(false);
            self.trash_item_actions_box.set_visible(false);
            *self.last_inspector_item.borrow_mut() = None;
        }

        self.ai_section_box.set_visible(true);
        let app_locked = self.workspace.is_app_locked();
        let sync_ready = self.workspace.is_signed_in() || self.workspace.is_sync_configured();
        let ai_state = self.workspace.ai_state();
        let cfg_state = self.workspace.config_state();
        if let Some(policy_banner) = format_ai_global_policy_banner(
            ai_state.is_vault_blocked,
            &cfg_state.ai_global_policy,
            cfg_state.ai_policy_is_cached_fallback,
        ) {
            self.ai_policy_banner_label.set_text(&policy_banner);
            self.ai_policy_banner_label.set_visible(true);
        } else {
            self.ai_policy_banner_label.set_text("");
            self.ai_policy_banner_label.set_visible(false);
        }
        self.ai_status_badge
            .set_text(format_ai_status_label(ai_state, sync_ready));
        let (detail_opt, is_err) = format_ai_detail(ai_state, sync_ready);
        if is_err {
            self.ai_detail_label.add_css_class("typica-status-error");
        } else {
            self.ai_detail_label.remove_css_class("typica-status-error");
        }
        if let Some(detail_text) = detail_opt {
            self.ai_detail_label.set_text(&detail_text);
            self.ai_detail_label.set_visible(true);
        } else {
            self.ai_detail_label.set_text("");
            self.ai_detail_label.set_visible(false);
        }

        if ai_state.is_vault_blocked {
            self.ai_buttons_box.set_visible(false);
            self.ai_refresh_btn.set_sensitive(false);
            self.ai_reindex_btn.set_sensitive(false);
            self.ai_policy_btn.set_visible(false);
        } else {
            self.ai_buttons_box.set_visible(true);
            self.ai_refresh_btn
                .set_sensitive(can_refresh_ai_status(ai_state, sync_ready, app_locked));
            self.ai_reindex_btn.set_sensitive(can_trigger_ai_reindex(
                ai_state,
                &cfg_state.ai_global_policy,
                sync_ready,
                app_locked,
            ));
            self.ai_reindex_btn.set_label(if ai_state.is_reindexing {
                "Reindexing..."
            } else {
                "Reindex AI"
            });
            self.ai_policy_btn.set_visible(true);
            self.ai_policy_btn.set_sensitive(!app_locked);
        }

        self.revisions_section_box.set_visible(true);
        clear_list_box(&self.revisions_list);
        let vault_locked = self.workspace.is_selected_revisions_vault_locked()
            || detail.as_ref().is_some_and(|d| d.decryption_locked);
        let revisions = self.workspace.selected_revisions();
        if let Some(notice) = format_revisions_notice(vault_locked, revisions.len()) {
            self.revisions_notice_label.set_text(notice);
            self.revisions_notice_label.set_visible(true);
            self.revisions_scroller.set_visible(false);
        } else {
            self.revisions_notice_label.set_text("");
            self.revisions_notice_label.set_visible(false);
            self.revisions_scroller.set_visible(true);
            let current_revision = detail.as_ref().map(|d| d.item.revision);
            for rev in revisions {
                let is_current = current_revision == Some(rev.revision);
                let row = gtk4::ListBoxRow::new();
                row.set_widget_name(&format!("rev:{}", rev.revision));

                let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                row_box.set_margin_top(4);
                row_box.set_margin_bottom(4);
                row_box.set_margin_start(6);
                row_box.set_margin_end(6);

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                text_col.set_hexpand(true);

                let header_label =
                    gtk4::Label::new(Some(&format_revision_row_header(rev, is_current)));
                header_label.set_halign(gtk4::Align::Start);
                header_label.set_wrap(true);
                text_col.append(&header_label);

                let title_label = gtk4::Label::new(Some(format_revision_row_title(rev)));
                title_label.set_halign(gtk4::Align::Start);
                title_label.set_wrap(true);
                text_col.append(&title_label);

                let time_label = gtk4::Label::new(Some(&format_revision_timestamp(rev.created_at)));
                time_label.set_halign(gtk4::Align::Start);
                time_label.set_wrap(true);
                time_label.add_css_class("dim-label");
                text_col.append(&time_label);

                row_box.append(&text_col);

                if is_current {
                    let current_badge = gtk4::Label::new(Some("Current"));
                    current_badge.set_valign(gtk4::Align::Center);
                    current_badge.add_css_class("typica-vim-badge");
                    current_badge.add_css_class("dim-label");
                    row_box.append(&current_badge);
                } else {
                    let restore_btn = gtk4::Button::with_label("Restore");
                    restore_btn.set_valign(gtk4::Align::Center);
                    let rev_num = rev.revision;
                    if let Some(ref ctx_weak) = self.self_weak {
                        let ctx_for_btn = ctx_weak.clone();
                        restore_btn.connect_clicked(move |_| {
                            if let Some(ctx_rc) = ctx_for_btn.upgrade() {
                                AppContext::restore_selected_revision(&ctx_rc, rev_num);
                            }
                        });
                    } else {
                        restore_btn.set_sensitive(false);
                    }
                    row_box.append(&restore_btn);
                }

                row.set_child(Some(&row_box));
                self.revisions_list.append(&row);
            }
        }
    }

    fn apply_adaptive_layout(&mut self, width: i32) {
        self.workspace
            .layout_mut()
            .update_window_width(width as f64);
        match self.workspace.layout().mode {
            LayoutMode::Compact => {
                self.outer_split.set_collapsed(true);
                self.inner_split.set_collapsed(true);
            }
            LayoutMode::Medium => {
                self.outer_split
                    .set_collapsed(!self.workspace.layout().is_sidebar_visible);
                self.inner_split.set_collapsed(false);
            }
            LayoutMode::Regular => {
                self.outer_split
                    .set_collapsed(!self.workspace.layout().is_sidebar_visible);
                self.inner_split.set_collapsed(false);
            }
        }
        self.outer_split.set_show_content(true);
        self.inner_split.set_show_content(true);
        let split_compact = self.workspace.layout().mode == LayoutMode::Compact;
        self.editor_split_paned.set_orientation(if split_compact {
            gtk4::Orientation::Vertical
        } else {
            gtk4::Orientation::Horizontal
        });
        let editor_width = if self.workspace.layout().editor_presentation_mode
            == EditorPresentationMode::Split
            && !split_compact
        {
            (width / 2).max(260)
        } else {
            width
        };
        let dec = self.decorator.borrow();
        dec.apply_typography_to_view(
            &self.editor_view,
            self.workspace.active_theme(),
            editor_width,
        );
        dec.apply_typography_to_view(
            &self.markdown_preview_view,
            self.workspace.active_theme(),
            editor_width,
        );
        dec.apply_typography_to_view(
            &self.secondary_preview_view,
            self.workspace.active_theme(),
            editor_width,
        );
    }

    fn update_mode_badge(&self) {
        self.mode_badge.set_text(vim_badge_text(
            self.key_controller.mode(),
            self.key_controller.vim_mode(),
        ));
    }

    fn is_selected_item_markdown(&self) -> bool {
        self.workspace
            .layout()
            .draft
            .selected_item_id
            .as_deref()
            .and_then(|id| self.workspace.get_item_snapshot(id).ok().flatten())
            .is_none_or(|d| d.item.kind == ItemKind::Markdown)
    }

    fn apply_theme_and_decorate(ctx: &Rc<RefCell<Self>>, resolved: typica_theme::ResolvedTheme) {
        {
            let mut guard = ctx.borrow_mut();
            guard.css.apply(&resolved);
            guard.workspace.preview_theme(resolved);
        }
        Self::sync_editor_presentation_ui(ctx);
        Self::sync_find_replace_ui(ctx, false, false);
        Self::sync_split_panes_ui(ctx);
    }

    fn open_theme_studio(ctx: &Rc<RefCell<Self>>) {
        let (parent, initial_theme, customs) = {
            let guard = ctx.borrow();
            (
                guard.window.clone(),
                guard.workspace.active_theme().clone(),
                guard.workspace.list_custom_themes().unwrap_or_default(),
            )
        };
        let ctx_preview = ctx.clone();
        let ctx_save = ctx.clone();
        let ctx_select = ctx.clone();
        present_theme_studio(
            &parent,
            initial_theme,
            customs,
            move |resolved| {
                Self::apply_theme_and_decorate(&ctx_preview, resolved.clone());
            },
            move |draft: &ThemeStudioDraft| {
                let saved = ctx_save
                    .borrow_mut()
                    .workspace
                    .save_custom_theme_draft(draft, true)
                    .map_err(|e| e.to_string())?;
                Self::apply_theme_and_decorate(&ctx_save, saved.clone());
                ctx_save.borrow().refresh_sidebar();
                Ok(saved)
            },
            move |id| {
                let resolved = ctx_select
                    .borrow_mut()
                    .workspace
                    .set_active_theme(id)
                    .map_err(|e| e.to_string())?;
                Self::apply_theme_and_decorate(&ctx_select, resolved.clone());
                Ok(resolved)
            },
        );
    }

    fn should_rerun_active_search(&self) -> bool {
        if self.workspace.is_app_locked() {
            return false;
        }
        let q = self.search_entry.text();
        let trimmed = q.trim();
        if trimmed.is_empty() {
            return false;
        }
        let filter = self.workspace.filter();
        let state = self.workspace.search_state();
        !state.is_searching
            && !state.matches_active_results(trimmed, filter.kind, filter.folder_id.as_deref())
    }

    fn refresh_item_list_and_rerun_search_if_stale(ctx: &Rc<RefCell<Self>>) {
        let should_rerun = {
            let guard = ctx.borrow();
            guard.refresh_item_list(None);
            guard.should_rerun_active_search()
        };
        if should_rerun {
            Self::trigger_search(ctx);
        }
    }

    fn close_knowledge_graph_dialog(&mut self) {
        self.workspace.cancel_graph_load();
        self.workspace.cancel_graph_resolve();
        self.workspace.clear_graph_error();
        self.workspace.close_graph_dialog();
        if let Some(handle) = self.active_graph_dialog.take() {
            handle.close_and_clear();
        }
    }

    fn close_workspace_config_dialog(&mut self) {
        if let Some(handle) = self.active_config_dialog.take() {
            handle.close_and_clear();
        }
    }

    fn refresh_keymap_approval_banner(&self) {
        if self.workspace.is_app_locked() {
            self.keymap_approval_approve_btn.set_sensitive(false);
            self.keymap_approval_reject_btn.set_sensitive(false);
            self.keymap_approval_banner_box.set_visible(false);
            return;
        }
        if let Some(pending) = self.workspace.pending_remote_keymap_overrides() {
            self.keymap_approval_label
                .set_text(&format_keymap_approval_banner_text(pending));
            self.keymap_approval_approve_btn.set_sensitive(true);
            self.keymap_approval_reject_btn.set_sensitive(true);
            self.keymap_approval_banner_box.set_visible(true);
        } else {
            self.keymap_approval_approve_btn.set_sensitive(false);
            self.keymap_approval_reject_btn.set_sensitive(false);
            self.keymap_approval_banner_box.set_visible(false);
        }
    }

    fn reload_keymap_controller(&mut self) {
        let mode = self.workspace.keymap_mode();
        let overrides_json = self.workspace.keymap_overrides_json();
        let locally_approved = self.workspace.is_active_keymap_overrides_locally_approved();
        if let Err(err) = self.key_controller.apply_synced_config_with_approval(
            mode,
            overrides_json,
            locally_approved,
        ) {
            self.key_controller.set_mode(mode);
            let _ = self.key_controller.reset_overrides();
            self.set_error_status(&format!("Invalid keymap overrides ignored: {err}"));
        }
        if self.key_controller.mode() != KeymapMode::Vim {
            self.vim_editor.clear_transient_state();
        } else {
            self.vim_editor.sync_mode(self.key_controller.vim_mode());
        }
        self.update_mode_badge();
        self.refresh_keymap_approval_banner();
    }

    fn open_folder_manager_dialog(ctx: &Rc<RefCell<Self>>) {
        let parent = {
            let guard = ctx.borrow();
            if guard.workspace.is_app_locked() {
                return;
            }
            guard.window.clone()
        };
        let ctx_refresh = ctx.clone();
        present_folder_manager_dialog(
            &parent,
            ctx.clone(),
            Rc::new(move || {
                {
                    let guard = ctx_refresh.borrow();
                    guard.refresh_sidebar();
                    guard.refresh_inspector();
                }
                Self::refresh_item_list_and_rerun_search_if_stale(&ctx_refresh);
            }),
        );
    }

    fn open_tag_manager_dialog(ctx: &Rc<RefCell<Self>>) {
        let parent = {
            let guard = ctx.borrow();
            if guard.workspace.is_app_locked() {
                return;
            }
            guard.window.clone()
        };
        let ctx_refresh = ctx.clone();
        present_tag_manager_dialog(
            &parent,
            ctx.clone(),
            Rc::new(move || {
                {
                    let guard = ctx_refresh.borrow();
                    guard.refresh_sidebar();
                    guard.refresh_inspector();
                }
                Self::refresh_item_list_and_rerun_search_if_stale(&ctx_refresh);
            }),
        );
    }

    fn save_dirty_draft_before(&mut self, action: &str) -> bool {
        match self.workspace.save_dirty_draft("owner") {
            Ok(SaveDraftOutcome::NoChanges | SaveDraftOutcome::Saved(_)) => true,
            Ok(SaveDraftOutcome::ConflictDetected { conflict }) => {
                self.set_error_status(&format!(
                    "Save conflict on item {} (incoming rev {})",
                    conflict.item_id, conflict.incoming_revision
                ));
                self.refresh_inspector();
                false
            }
            Err(err) => {
                self.set_error_status(&format!("Failed to save draft before {action}: {err}"));
                self.refresh_inspector();
                false
            }
        }
    }

    fn move_selected_item_to_folder(ctx: &Rc<RefCell<Self>>) {
        let should_sync = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() {
                return;
            }
            let Some(item_id) = guard.workspace.layout().draft.selected_item_id.clone() else {
                return;
            };
            let idx = guard.item_folder_dropdown.selected() as usize;
            let target_folder = guard
                .item_folder_choices
                .borrow()
                .get(idx)
                .and_then(|(id, _)| id.clone());
            if !guard.save_dirty_draft_before("moving") {
                return;
            }
            let Some(current) = guard.workspace.get_item_snapshot(&item_id).ok().flatten() else {
                return;
            };
            let patch = LinuxItemPatch {
                base_revision: current.item.revision,
                folder_id: target_folder.clone(),
                clear_folder: target_folder.is_none(),
                ..Default::default()
            };
            match guard.workspace.patch_item(&item_id, patch, "owner") {
                Ok(updated) => {
                    guard.workspace.layout_mut().draft.reconcile(Some(&updated));
                    guard.clear_status();
                    guard.refresh_sidebar();
                    guard.refresh_item_list(None);
                    guard.refresh_inspector();
                    true
                }
                Err(err) => {
                    guard.set_error_status(&format!("Move folder failed: {err}"));
                    guard.refresh_inspector();
                    false
                }
            }
        };
        if should_sync {
            if ctx.borrow().should_rerun_active_search() {
                Self::trigger_search(ctx);
            }
            Self::sync_editor_from_draft(ctx);
        }
    }

    fn save_selected_item_tags(ctx: &Rc<RefCell<Self>>, tag_names: Vec<String>) {
        let should_sync = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() {
                return;
            }
            let Some(item_id) = guard.workspace.layout().draft.selected_item_id.clone() else {
                return;
            };
            if !guard.save_dirty_draft_before("tagging") {
                return;
            }
            let Some(current) = guard.workspace.get_item_snapshot(&item_id).ok().flatten() else {
                return;
            };
            match guard
                .workspace
                .set_item_tags(&item_id, current.item.revision, tag_names, "owner")
            {
                Ok(_) => {
                    guard.clear_status();
                    guard.refresh_sidebar();
                    guard.refresh_item_list(None);
                    guard.refresh_inspector();
                    true
                }
                Err(err) => {
                    guard.set_error_status(&format!("Update tags failed: {err}"));
                    guard.refresh_inspector();
                    false
                }
            }
        };
        if should_sync {
            if ctx.borrow().should_rerun_active_search() {
                Self::trigger_search(ctx);
            }
            Self::sync_editor_from_draft(ctx);
        }
    }

    fn add_existing_tag_to_selected_item(ctx: &Rc<RefCell<Self>>) {
        let next_tags = {
            let guard = ctx.borrow();
            if guard.workspace.is_app_locked() {
                return;
            }
            let idx = guard.item_tag_add_dropdown.selected() as usize;
            let Some(chosen) = guard.item_tag_add_choices.borrow().get(idx).cloned() else {
                return;
            };
            let mut tags = parse_comma_separated_tags(&guard.item_tags_entry.text());
            if !tags.iter().any(|t| t == &chosen) {
                tags.push(chosen);
            }
            guard.item_tags_entry.set_text(&tags.join(", "));
            tags
        };
        Self::save_selected_item_tags(ctx, next_tags);
    }

    fn soft_delete_selected_item(ctx: &Rc<RefCell<Self>>) {
        let should_sync = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() {
                return;
            }
            let Some(item_id) = guard.workspace.layout().draft.selected_item_id.clone() else {
                return;
            };
            if !guard.save_dirty_draft_before("trashing") {
                return;
            }
            match guard.workspace.delete_item(&item_id, false, "owner") {
                Ok(()) => {
                    guard.set_info_status("Moved item to Trash.");
                    guard.refresh_sidebar();
                    guard.refresh_item_list(None);
                    guard.refresh_inspector();
                    true
                }
                Err(err) => {
                    guard.set_error_status(&format!("Move to Trash failed: {err}"));
                    guard.refresh_inspector();
                    false
                }
            }
        };
        if should_sync {
            if ctx.borrow().should_rerun_active_search() {
                Self::trigger_search(ctx);
            }
            Self::sync_editor_from_draft(ctx);
        }
    }

    fn restore_item_from_trash(ctx: &Rc<RefCell<Self>>, item_id: &str) {
        let should_sync = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() {
                return;
            }
            match guard.workspace.restore_item_from_trash(item_id, "owner") {
                Ok(_) => {
                    guard.set_info_status("Restored item from Trash.");
                    guard.refresh_sidebar();
                    guard.refresh_item_list(None);
                    guard.refresh_inspector();
                    true
                }
                Err(err) => {
                    guard.set_error_status(&format!("Restore failed: {err}"));
                    false
                }
            }
        };
        if should_sync {
            if ctx.borrow().should_rerun_active_search() {
                Self::trigger_search(ctx);
            }
            Self::sync_editor_from_draft(ctx);
        }
    }

    fn purge_item_permanently(ctx: &Rc<RefCell<Self>>, item_id: &str) {
        let should_sync = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() {
                return;
            }
            match guard.workspace.delete_item(item_id, true, "owner") {
                Ok(()) => {
                    guard.set_info_status("Permanently purged item.");
                    guard.refresh_sidebar();
                    guard.refresh_item_list(None);
                    guard.refresh_inspector();
                    true
                }
                Err(err) => {
                    guard.set_error_status(&format!("Purge failed: {err}"));
                    false
                }
            }
        };
        if should_sync {
            if ctx.borrow().should_rerun_active_search() {
                Self::trigger_search(ctx);
            }
            Self::sync_editor_from_draft(ctx);
        }
    }

    fn open_workspace_config_dialog(ctx: &Rc<RefCell<Self>>) {
        let parent = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() {
                return;
            }
            guard.close_workspace_config_dialog();
            guard.window.clone()
        };
        let ctx_refresh = ctx.clone();
        let handle = present_workspace_config_dialog(
            &parent,
            ctx.clone(),
            Rc::new(move || {
                let mut guard = ctx_refresh.borrow_mut();
                guard.reload_keymap_controller();
                guard.refresh_inspector();
                guard.refresh_sidebar();
                guard.update_security_badge();
            }),
        );
        ctx.borrow_mut().active_config_dialog = Some(handle);
    }

    fn open_security_dialog(ctx: &Rc<RefCell<Self>>) {
        let parent = {
            let guard = ctx.borrow();
            if guard.workspace.is_app_locked() {
                return;
            }
            guard.window.clone()
        };
        let ctx_refresh = ctx.clone();
        present_auth_security_dialog(
            &parent,
            ctx.clone(),
            Rc::new(move || {
                {
                    let mut guard = ctx_refresh.borrow_mut();
                    guard.reload_keymap_controller();
                    guard.refresh_sidebar();
                    guard.update_security_badge();
                    guard.sync_lock_gate_view();
                }
                Self::refresh_item_list_and_rerun_search_if_stale(&ctx_refresh);
                Self::sync_editor_from_draft(&ctx_refresh);
            }),
        );
    }

    fn open_share_dialog(ctx: &Rc<RefCell<Self>>) {
        let parent = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() {
                return;
            }
            if let Err(err) = guard.workspace.open_share_sheet() {
                guard.set_error_status(&format!("Cannot share item: {err}"));
                return;
            }
            guard.clear_status();
            guard.window.clone()
        };
        let ctx_refresh = ctx.clone();
        present_share_dialog(
            &parent,
            ctx.clone(),
            Rc::new(move || {
                Self::refresh_item_list_and_rerun_search_if_stale(&ctx_refresh);
                ctx_refresh.borrow().refresh_inspector();
                Self::sync_editor_from_draft(&ctx_refresh);
            }),
        );
    }

    fn open_export_dialog(ctx: &Rc<RefCell<Self>>) {
        let (parent, item_id, item_title) = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() {
                return;
            }
            if let Err(err) = guard.workspace.open_export_sheet() {
                guard.set_error_status(&format!("Cannot export item: {err}"));
                return;
            }
            let Some(item_id) = guard.workspace.layout().draft.selected_item_id.clone() else {
                guard.workspace.close_export_sheet();
                return;
            };
            let item_title = {
                let draft_title = guard.workspace.layout().draft.title_draft.trim();
                if draft_title.is_empty() {
                    "Untitled".to_string()
                } else {
                    draft_title.to_string()
                }
            };
            guard.clear_status();
            (guard.window.clone(), item_id, item_title)
        };
        Self::refresh_item_list_and_rerun_search_if_stale(ctx);
        Self::sync_editor_from_draft(ctx);

        let dialog = adw::Dialog::builder()
            .title("Export Item")
            .content_width(480)
            .content_height(320)
            .build();

        let toolbar_view = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        let cancel_btn = gtk4::Button::with_label("Cancel");
        let export_btn = gtk4::Button::with_label("Export...");
        export_btn.add_css_class("suggested-action");
        header.pack_start(&cancel_btn);
        header.pack_end(&export_btn);
        toolbar_view.add_top_bar(&header);

        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        body.set_margin_top(12);
        body.set_margin_bottom(12);
        body.set_margin_start(16);
        body.set_margin_end(16);

        let item_label = gtk4::Label::new(Some(&format!("Item: {item_title}")));
        item_label.set_halign(gtk4::Align::Start);
        item_label.add_css_class("title-4");
        body.append(&item_label);

        let format_group = adw::PreferencesGroup::new();
        format_group.set_title("Export Format");
        let formats = ExportFormat::all();
        let format_labels: Vec<&str> = formats.iter().map(|f| f.display_title()).collect();
        let format_dropdown = gtk4::DropDown::from_strings(&format_labels);
        format_dropdown.set_valign(gtk4::Align::Center);
        let format_row = adw::ActionRow::new();
        format_row.set_title("Format");
        format_row.add_suffix(&format_dropdown);
        format_group.add(&format_row);
        body.append(&format_group);

        let detail_label = gtk4::Label::new(None);
        detail_label.set_halign(gtk4::Align::Start);
        detail_label.set_wrap(true);
        detail_label.add_css_class("dim-label");
        body.append(&detail_label);

        let error_label = gtk4::Label::new(None);
        error_label.set_halign(gtk4::Align::Start);
        error_label.set_wrap(true);
        error_label.add_css_class("typica-status-banner");
        error_label.add_css_class("typica-status-error");
        error_label.set_visible(false);
        body.append(&error_label);

        toolbar_view.set_content(Some(&body));
        dialog.set_child(Some(&toolbar_view));

        let refresh_preview = {
            let ctx_ref = ctx.clone();
            let item_id_ref = item_id.clone();
            let format_dropdown_ref = format_dropdown.clone();
            let detail_label_ref = detail_label.clone();
            let error_label_ref = error_label.clone();
            let export_btn_ref = export_btn.clone();
            Rc::new(move || {
                let selected_format = formats
                    .get(format_dropdown_ref.selected() as usize)
                    .copied()
                    .unwrap_or(ExportFormat::Markdown);
                let result = ctx_ref
                    .borrow()
                    .workspace
                    .export_item(&item_id_ref, selected_format);
                match result {
                    Ok(exported) => {
                        detail_label_ref.set_text(&format!(
                            "File: {} · {} · {} bytes",
                            exported.filename,
                            exported.mime_type,
                            exported.bytes.len()
                        ));
                        error_label_ref.set_text("");
                        error_label_ref.set_visible(false);
                        export_btn_ref.set_sensitive(true);
                    }
                    Err(err) => {
                        detail_label_ref.set_text("");
                        error_label_ref.set_text(&err.to_string());
                        error_label_ref.set_visible(true);
                        export_btn_ref.set_sensitive(false);
                    }
                }
            })
        };

        refresh_preview();

        {
            let refresh = refresh_preview.clone();
            format_dropdown.connect_selected_notify(move |_| {
                refresh();
            });
        }

        {
            let dialog_ref = dialog.clone();
            cancel_btn.connect_clicked(move |_| {
                dialog_ref.close();
            });
        }

        {
            let ctx_ref = ctx.clone();
            dialog.connect_closed(move |_| {
                ctx_ref.borrow_mut().workspace.close_export_sheet();
            });
        }

        {
            let ctx_ref = ctx.clone();
            let dialog_ref = dialog.clone();
            let parent_win = parent.clone();
            let item_id_ref = item_id;
            let format_dropdown_ref = format_dropdown;
            let error_label_ref = error_label;
            let export_btn_ref = export_btn.clone();
            export_btn.connect_clicked(move |_| {
                let selected_format = formats
                    .get(format_dropdown_ref.selected() as usize)
                    .copied()
                    .unwrap_or(ExportFormat::Markdown);
                let exported = {
                    let guard = ctx_ref.borrow();
                    if guard.workspace.is_app_locked() {
                        dialog_ref.close();
                        return;
                    }
                    guard.workspace.export_item(&item_id_ref, selected_format)
                };
                match exported {
                    Ok(payload) => {
                        dialog_ref.close();
                        let file_dialog = gtk4::FileDialog::new();
                        file_dialog.set_title("Export Item");
                        file_dialog.set_modal(true);
                        file_dialog.set_initial_name(Some(&payload.filename));
                        let ctx_done = ctx_ref.clone();
                        let filename = payload.filename;
                        let bytes = payload.bytes;
                        file_dialog.save(
                            Some(&parent_win),
                            gtk4::gio::Cancellable::NONE,
                            move |result| match result {
                                Ok(file) => {
                                    if ctx_done.borrow().workspace.is_app_locked() {
                                        return;
                                    }
                                    match save_exported_item_to_gio_file(&file, &bytes) {
                                        Ok(()) => {
                                            ctx_done
                                                .borrow()
                                                .set_info_status(&format!("Exported {filename}."));
                                        }
                                        Err(err) => {
                                            ctx_done
                                                .borrow()
                                                .set_error_status(&format!("Export failed: {err}"));
                                        }
                                    }
                                }
                                Err(err) => {
                                    if !err.matches(gtk4::DialogError::Dismissed) {
                                        ctx_done
                                            .borrow()
                                            .set_error_status(&format!("Export failed: {err}"));
                                    }
                                }
                            },
                        );
                    }
                    Err(err) => {
                        error_label_ref.set_text(&err.to_string());
                        error_label_ref.set_visible(true);
                        export_btn_ref.set_sensitive(false);
                        ctx_ref
                            .borrow()
                            .set_error_status(&format!("Export failed: {err}"));
                    }
                }
            });
        }

        dialog.present(Some(&parent));
    }

    fn open_knowledge_graph(ctx: &Rc<RefCell<Self>>) {
        let parent = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() {
                return;
            }
            guard.close_knowledge_graph_dialog();
            guard.workspace.open_graph_dialog();
            guard.window.clone()
        };
        let ctx_refresh = ctx.clone();
        let handle = present_knowledge_graph_dialog(
            &parent,
            ctx.clone(),
            Rc::new(move || {
                {
                    let guard = ctx_refresh.borrow();
                    guard.refresh_sidebar();
                    guard.update_security_badge();
                }
                Self::refresh_item_list_and_rerun_search_if_stale(&ctx_refresh);
                Self::sync_editor_from_draft(&ctx_refresh);
            }),
        );
        ctx.borrow_mut().active_graph_dialog = Some(handle);
    }

    fn trigger_search(ctx: &Rc<RefCell<Self>>) {
        let sync_opt = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() {
                return;
            }
            let query = guard.search_entry.text().to_string();
            let mode = SearchMode::from_index(guard.search_mode_dropdown.selected() as usize);
            guard.workspace.set_search_mode(mode);
            let kind = guard.workspace.filter().kind;
            let folder_id = guard.workspace.filter().folder_id.clone();

            if query.trim().is_empty() || mode == SearchMode::Local {
                let _ = guard.workspace.search_with_mode(
                    &query,
                    mode,
                    kind,
                    folder_id.as_deref(),
                    100,
                    0,
                );
                guard.refresh_item_list(Some(&query));
                return;
            }

            let runner =
                match guard
                    .workspace
                    .begin_search(&query, mode, kind, folder_id.as_deref(), 100, 0)
                {
                    Ok(r) => r,
                    Err(err) => {
                        guard.set_error_status(&format!("Search failed: {err}"));
                        guard.refresh_search_notice();
                        return;
                    }
                };
            guard.refresh_search_notice();
            (runner, guard.workspace.tokio_handle())
        };
        let (runner, handle) = sync_opt;
        let ticket = runner.ticket().clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        handle.spawn(async move {
            let res = runner.run().await;
            let _ = tx.send((ticket, res));
        });
        let ctx_done = ctx.clone();
        glib::MainContext::default().spawn_local(async move {
            if let Ok((ticket, res)) = rx.await
                && let Ok(mut guard) = ctx_done.try_borrow_mut()
                && guard.workspace.finish_search(&ticket, res)
            {
                let active_q = guard.search_entry.text().to_string();
                guard.refresh_item_list(Some(&active_q));
            }
        });
    }

    fn resolve_and_open_remote_item(ctx: &Rc<RefCell<Self>>, item_id: &str) {
        let (runner, handle) = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() {
                return;
            }
            match guard.workspace.begin_resolve_graph_item(item_id) {
                Ok(r) => {
                    guard.set_info_status("Fetching remote item...");
                    (r, guard.workspace.tokio_handle())
                }
                Err(err) => {
                    guard.set_error_status(&format!("Could not open remote item: {err}"));
                    return;
                }
            }
        };
        let ticket = runner.ticket().clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        handle.spawn(async move {
            let res = runner.run().await;
            let _ = tx.send((ticket, res));
        });
        let ctx_done = ctx.clone();
        glib::MainContext::default().spawn_local(async move {
            let Ok((ticket, res)) = rx.await else {
                return;
            };
            let opened = {
                let Ok(mut guard) = ctx_done.try_borrow_mut() else {
                    return;
                };
                match guard.workspace.finish_resolve_graph_item(&ticket, res) {
                    Ok(true) => {
                        guard.clear_status();
                        guard.refresh_sidebar();
                        guard.refresh_item_list(None);
                        true
                    }
                    Ok(false) => false,
                    Err(err) => {
                        guard.set_error_status(&format!("Could not open remote item: {err}"));
                        false
                    }
                }
            };
            if opened {
                Self::refresh_item_list_and_rerun_search_if_stale(&ctx_done);
                Self::sync_editor_from_draft(&ctx_done);
            }
        });
    }

    fn restore_selected_revision(ctx: &Rc<RefCell<Self>>, revision: u64) {
        let should_sync = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() {
                return;
            }
            match guard.workspace.restore_selected_item_revision(revision) {
                Ok(restored) => {
                    guard.set_info_status(&format!(
                        "Restored revision {} as revision {}.",
                        revision, restored.item.revision
                    ));
                    guard.refresh_item_list(None);
                    true
                }
                Err(err) => {
                    guard.set_error_status(&format!("Restore failed: {err}"));
                    guard.refresh_inspector();
                    false
                }
            }
        };
        if should_sync {
            if ctx.borrow().should_rerun_active_search() {
                Self::trigger_search(ctx);
            }
            Self::sync_editor_from_draft(ctx);
        }
    }

    fn trigger_ai_status_refresh(ctx: &Rc<RefCell<Self>>) {
        let (runner, handle) = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() {
                return;
            }
            let Some(item_id) = guard.workspace.layout().draft.selected_item_id.clone() else {
                return;
            };
            let runner = match guard.workspace.begin_refresh_ai_status(&item_id) {
                Ok(r) => {
                    guard.refresh_inspector();
                    r
                }
                Err(_) => {
                    guard.refresh_inspector();
                    return;
                }
            };
            (runner, guard.workspace.tokio_handle())
        };
        let ticket = runner.ticket().clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        handle.spawn(async move {
            let res = runner.run().await;
            let _ = tx.send((ticket, res));
        });
        let ctx_done = ctx.clone();
        glib::MainContext::default().spawn_local(async move {
            if let Ok((ticket, res)) = rx.await
                && let Ok(mut guard) = ctx_done.try_borrow_mut()
                && guard.workspace.finish_refresh_ai_status(&ticket, res)
            {
                guard.refresh_inspector();
            }
        });
    }

    fn trigger_ai_reindex(ctx: &Rc<RefCell<Self>>) {
        let (runner, handle) = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() {
                return;
            }
            let Some(item_id) = guard.workspace.layout().draft.selected_item_id.clone() else {
                return;
            };
            let runner = match guard.workspace.begin_trigger_ai_reindex(&item_id) {
                Ok(r) => {
                    guard.refresh_inspector();
                    r
                }
                Err(_) => {
                    guard.refresh_inspector();
                    return;
                }
            };
            (runner, guard.workspace.tokio_handle())
        };
        let ticket = runner.ticket().clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        handle.spawn(async move {
            let res = runner.run().await;
            let _ = tx.send((ticket, res));
        });
        let ctx_done = ctx.clone();
        glib::MainContext::default().spawn_local(async move {
            if let Ok((ticket, res)) = rx.await
                && let Ok(mut guard) = ctx_done.try_borrow_mut()
                && guard.workspace.finish_trigger_ai_reindex(&ticket, res)
            {
                guard.refresh_inspector();
            }
        });
    }

    fn trigger_watch_sync(ctx: &Rc<RefCell<Self>>) {
        let (runner, handle, watch_btn) = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() || guard.watch_in_flight {
                return;
            }
            let runner = match guard.workspace.begin_watch_sync() {
                Ok(r) => r,
                Err(err) => {
                    guard.set_error_status(&format!("Watch sync unavailable: {err}"));
                    return;
                }
            };
            guard.watch_in_flight = true;
            guard.watch_btn.set_sensitive(false);
            guard.set_info_status("Watching sync updates...");
            (
                runner,
                guard.workspace.tokio_handle(),
                guard.watch_btn.clone(),
            )
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        handle.spawn(async move {
            let res = runner.run(Some(5), Some(10), false).await;
            let _ = tx.send(res);
        });
        let ctx_done = ctx.clone();
        glib::MainContext::default().spawn_local(async move {
            if let Ok(outcome) = rx.await {
                {
                    let mut guard = ctx_done.borrow_mut();
                    guard.watch_in_flight = false;
                    watch_btn.set_sensitive(!guard.workspace.is_app_locked());
                    let report_res = guard.workspace.finish_watch_sync(outcome);
                    if !guard.workspace.is_app_locked() {
                        match report_res {
                            Ok(report) => {
                                guard.set_info_status(&format!(
                                    "Watch sync: {} events, {} pulls, {} pushes ({})",
                                    report.events_received,
                                    report.pulls_run,
                                    report.pushes_run,
                                    report.stop_reason
                                ));
                            }
                            Err(err) => {
                                guard.set_error_status(&format!("Watch sync failed: {err}"));
                            }
                        }
                        guard.reload_keymap_controller();
                        guard.refresh_sidebar();
                        guard.refresh_item_list(None);
                    }
                }
                if ctx_done.borrow().should_rerun_active_search() {
                    Self::trigger_search(&ctx_done);
                }
                Self::sync_editor_from_draft(&ctx_done);
            }
        });
    }

    fn trigger_manual_sync(ctx: &Rc<RefCell<Self>>) {
        let (runner, handle) = {
            let mut guard = ctx.borrow_mut();
            if guard.workspace.is_app_locked() || guard.sync_in_flight {
                return;
            }
            let runner = match guard.workspace.begin_sync_now() {
                Ok(r) => r,
                Err(err) => {
                    guard.set_error_status(&format!("Sync failed: {err}"));
                    return;
                }
            };
            guard.sync_in_flight = true;
            if guard.watch_in_flight {
                guard.set_info_status("Sync queued behind active watch...");
            } else {
                guard.set_info_status("Syncing workspace...");
            }
            (runner, guard.workspace.tokio_handle())
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        handle.spawn(async move {
            let res = runner.run().await;
            let _ = tx.send(res);
        });
        let ctx_done = ctx.clone();
        glib::MainContext::default().spawn_local(async move {
            if let Ok(outcome) = rx.await {
                {
                    let mut guard = ctx_done.borrow_mut();
                    guard.sync_in_flight = false;
                    let sync_res = guard.workspace.finish_sync_now(outcome);
                    if !guard.workspace.is_app_locked() {
                        match sync_res {
                            Ok(_) => guard.clear_status(),
                            Err(err) => guard.set_error_status(&format!("Sync failed: {err}")),
                        }
                        guard.reload_keymap_controller();
                        guard.refresh_sidebar();
                        guard.refresh_item_list(None);
                    }
                }
                if ctx_done.borrow().should_rerun_active_search() {
                    Self::trigger_search(&ctx_done);
                }
                Self::sync_editor_from_draft(&ctx_done);
            }
        });
    }

    fn apply_ime_actions(
        editor_buffer: &gtk4::TextBuffer,
        im_context: &gtk4::IMMulticontext,
        actions: &[ImeAction],
    ) {
        for action in actions {
            match action {
                ImeAction::CommitText(text) => {
                    editor_buffer.insert_at_cursor(text);
                }
                ImeAction::FlushImPreedit => {
                    im_context.reset();
                }
                ImeAction::SetInputMethod(_) | ImeAction::ExitVimInsertToNormal => {}
            }
        }
    }

    fn dispatch_command(ctx: &Rc<RefCell<Self>>, command: CommandId) {
        let inv = CommandInvocation::simple(command);
        let _ = Self::dispatch_command_invocation(ctx, &inv);
    }

    fn dispatch_command_invocation(ctx: &Rc<RefCell<Self>>, inv: &CommandInvocation) -> bool {
        if ctx.borrow().workspace.is_app_locked() {
            return false;
        }
        if should_invalidate_emacs_yank_pop(inv.command) {
            ctx.borrow_mut().emacs_editor.invalidate_yank_pop();
        }
        match inv.command {
            CommandId::NavCommandPalette
            | CommandId::NavQuickOpen
            | CommandId::EmacsFindFile
            | CommandId::EmacsExecuteExtendedCommand => {
                let can_open = {
                    let mut guard = ctx.borrow_mut();
                    guard.workspace.dispatch_command_invocation(inv)
                };
                match can_open {
                    Ok(true) => {
                        let parent = ctx.borrow().window.clone();
                        let ctx_weak = Rc::downgrade(ctx);
                        present_command_palette(&parent, move |selected| {
                            if let Some(ctx_rc) = ctx_weak.upgrade() {
                                match selected {
                                    PaletteSelection::Command(cmd) => {
                                        Self::dispatch_command(&ctx_rc, cmd)
                                    }
                                    PaletteSelection::GraphOpen => {
                                        Self::open_knowledge_graph(&ctx_rc)
                                    }
                                }
                            }
                        });
                        true
                    }
                    Ok(false) => false,
                    Err(err) => {
                        ctx.borrow().set_error_status(&err.to_string());
                        true
                    }
                }
            }
            CommandId::AppSettings => {
                Self::open_theme_studio(ctx);
                true
            }
            CommandId::NavToggleSidebar => {
                let res = {
                    let mut guard = ctx.borrow_mut();
                    let res = guard.workspace.dispatch_command_invocation(inv);
                    let width = if guard.window.width() > 0 {
                        guard.window.width()
                    } else {
                        guard.window.default_width()
                    };
                    guard.apply_adaptive_layout(width);
                    res
                };
                if let Err(err) = res {
                    ctx.borrow().set_error_status(&err.to_string());
                }
                true
            }
            CommandId::NavToggleInspector => {
                let should_refresh_ai = {
                    let mut guard = ctx.borrow_mut();
                    let _ = guard.workspace.dispatch_command_invocation(inv);
                    guard.refresh_inspector();
                    !guard.workspace.is_app_locked()
                        && guard.workspace.layout().is_inspector_open
                        && guard.workspace.layout().draft.selected_item_id.is_some()
                        && !guard.workspace.ai_state().is_vault_blocked
                        && (guard.workspace.is_signed_in() || guard.workspace.is_sync_configured())
                };
                if should_refresh_ai {
                    Self::trigger_ai_status_refresh(ctx);
                }
                true
            }
            CommandId::NavSearch => {
                let (res, focus_search) = {
                    let mut guard = ctx.borrow_mut();
                    let res = guard.workspace.dispatch_command_invocation(inv);
                    let focus_search = guard.workspace.layout().is_search_focused;
                    (res, focus_search)
                };
                match res {
                    Ok(handled) => {
                        if handled && focus_search {
                            Self::focus_workspace_search(ctx);
                        }
                        handled
                    }
                    Err(err) => {
                        ctx.borrow().set_error_status(&err.to_string());
                        true
                    }
                }
            }
            CommandId::NavFocusSidebar
            | CommandId::NavFocusList
            | CommandId::NavFocusEditor
            | CommandId::NavFocusInspector => {
                let pane_res = {
                    let mut guard = ctx.borrow_mut();
                    guard
                        .workspace
                        .dispatch_command_invocation(inv)
                        .map(|handled| (handled, guard.workspace.layout().focused_pane))
                };
                match pane_res {
                    Ok((handled, pane)) => {
                        if handled {
                            Self::apply_pane_focus(ctx, pane);
                        }
                        handled
                    }
                    Err(err) => {
                        ctx.borrow().set_error_status(&err.to_string());
                        true
                    }
                }
            }
            CommandId::NavBack
            | CommandId::NavForward
            | CommandId::NavNextTab
            | CommandId::NavPrevTab
            | CommandId::NavCloseTab
            | CommandId::EmacsSwitchBuffer
            | CommandId::EmacsKillBuffer => {
                let (res, should_sync_editor) = {
                    let mut guard = ctx.borrow_mut();
                    let prev_selected_id = guard.workspace.layout().draft.selected_item_id.clone();
                    let res = guard.workspace.dispatch_command_invocation(inv);
                    let next_selected_id = guard.workspace.layout().draft.selected_item_id.clone();
                    let active_changed = should_sync_editor_after_tab_change(
                        prev_selected_id.as_deref(),
                        next_selected_id.as_deref(),
                    );
                    if matches!(res, Ok(true)) {
                        guard.clear_status();
                        guard.refresh_item_list(None);
                        if !active_changed {
                            guard.refresh_inspector();
                            guard.sync_nav_and_tabs_ui();
                        }
                    }
                    (res, active_changed)
                };
                match res {
                    Ok(true) => {
                        if should_sync_editor {
                            if ctx.borrow().should_rerun_active_search() {
                                Self::trigger_search(ctx);
                            }
                            Self::sync_editor_from_draft(ctx);
                        }
                        true
                    }
                    Ok(false) => {
                        ctx.borrow().sync_nav_and_tabs_ui();
                        false
                    }
                    Err(err) => {
                        ctx.borrow().set_error_status(&err.to_string());
                        ctx.borrow().sync_nav_and_tabs_ui();
                        true
                    }
                }
            }
            CommandId::ItemRevisions => {
                let (res, should_refresh_ai) = {
                    let mut guard = ctx.borrow_mut();
                    let res = guard.workspace.dispatch_command(CommandId::ItemRevisions);
                    guard.refresh_inspector();
                    let should_refresh_ai = res.is_ok()
                        && !guard.workspace.is_app_locked()
                        && guard.workspace.layout().is_inspector_open
                        && guard.workspace.layout().draft.selected_item_id.is_some()
                        && !guard.workspace.ai_state().is_vault_blocked
                        && (guard.workspace.is_signed_in() || guard.workspace.is_sync_configured());
                    (res, should_refresh_ai)
                };
                if let Err(err) = res {
                    ctx.borrow().set_error_status(&err.to_string());
                } else if should_refresh_ai {
                    Self::trigger_ai_status_refresh(ctx);
                }
                true
            }
            CommandId::EditorTogglePreview
            | CommandId::EmacsTogglePreview
            | CommandId::EditorToggleSplit => {
                let res = ctx.borrow_mut().workspace.dispatch_command(inv.command);
                match res {
                    Ok(_) => Self::sync_editor_presentation_ui(ctx),
                    Err(err) => ctx.borrow().set_error_status(&err.to_string()),
                }
                true
            }
            CommandId::EditorToggleBold
            | CommandId::EditorToggleItalic
            | CommandId::EditorToggleCode
            | CommandId::EditorInsertLink
            | CommandId::EditorIndent
            | CommandId::EditorOutdent => {
                let (res, edits) = {
                    let mut guard = ctx.borrow_mut();
                    guard.sync_cursor_selection_from_active_buffer();
                    let res = guard.workspace.dispatch_command_invocation(inv);
                    let edits = guard.workspace.layout_mut().take_last_transform_edits();
                    (res, edits)
                };
                match res {
                    Ok(handled) => {
                        if handled && !edits.is_empty() {
                            Self::apply_draft_content_to_active_buffer_after_transform(ctx, &edits);
                        }
                        handled
                    }
                    Err(err) => {
                        ctx.borrow().set_error_status(&err.to_string());
                        true
                    }
                }
            }
            CommandId::EditorFind
            | CommandId::VimSearchForward
            | CommandId::VimSearchBackward
            | CommandId::EmacsIsearchForward
            | CommandId::EmacsIsearchBackward => {
                let (was_visible, had_query, res, focus_search, find_visible) = {
                    let mut guard = ctx.borrow_mut();
                    guard.sync_cursor_selection_from_active_buffer();
                    let was_visible = guard.workspace.layout().find_replace.visible;
                    let had_query = !guard.workspace.layout().find_replace.query.is_empty();
                    let res = guard.workspace.dispatch_command_invocation(inv);
                    let focus_search = guard.workspace.layout().is_search_focused;
                    let find_visible = guard.workspace.layout().find_replace.visible;
                    (was_visible, had_query, res, focus_search, find_visible)
                };
                match res {
                    Ok(_) => {
                        let focus_find_entry = should_focus_find_entry_for_command(
                            inv.command,
                            was_visible,
                            had_query,
                            find_visible,
                        );
                        Self::sync_find_replace_ui(ctx, true, focus_find_entry);
                        if focus_search {
                            Self::focus_workspace_search(ctx);
                        }
                    }
                    Err(err) => ctx.borrow().set_error_status(&err.to_string()),
                }
                true
            }
            CommandId::EditorFindNext
            | CommandId::EditorFindPrev
            | CommandId::VimSearchNext
            | CommandId::VimSearchPrev => {
                let (res, find_visible) = {
                    let mut guard = ctx.borrow_mut();
                    guard.sync_cursor_selection_from_active_buffer();
                    let res = guard.workspace.dispatch_command_invocation(inv);
                    let find_visible = guard.workspace.layout().find_replace.visible;
                    (res, find_visible)
                };
                match res {
                    Ok(handled) => {
                        if handled {
                            let focus_entry = ctx
                                .borrow()
                                .workspace
                                .layout()
                                .find_replace
                                .query
                                .is_empty();
                            Self::sync_find_replace_ui(ctx, true, focus_entry && find_visible);
                        }
                        handled
                    }
                    Err(err) => {
                        ctx.borrow().set_error_status(&err.to_string());
                        true
                    }
                }
            }
            CommandId::EditorReplace => {
                let (was_visible, had_query, res, edits) = {
                    let mut guard = ctx.borrow_mut();
                    guard.sync_cursor_selection_from_active_buffer();
                    let was_visible = guard.workspace.layout().find_replace.visible;
                    let had_query = !guard.workspace.layout().find_replace.query.is_empty();
                    let res = guard.workspace.dispatch_command(CommandId::EditorReplace);
                    let edits = guard.workspace.layout_mut().take_last_replace_edits();
                    (was_visible, had_query, res, edits)
                };
                match res {
                    Ok(handled) => {
                        if handled {
                            if was_visible && had_query && !edits.is_empty() {
                                Self::apply_draft_content_to_active_buffer_after_replace(
                                    ctx, &edits,
                                );
                            } else {
                                Self::sync_find_replace_ui(ctx, true, !was_visible || !had_query);
                            }
                        }
                        handled
                    }
                    Err(err) => {
                        ctx.borrow().set_error_status(&err.to_string());
                        true
                    }
                }
            }
            CommandId::EditorCancel => {
                let was_visible = {
                    let mut guard = ctx.borrow_mut();
                    let was_visible = guard.workspace.layout().find_replace.visible;
                    if was_visible {
                        guard.workspace.layout_mut().close_editor_find();
                    }
                    was_visible
                };
                if was_visible {
                    Self::sync_find_replace_ui(ctx, false, false);
                    ctx.borrow().editor_view.grab_focus();
                    true
                } else {
                    false
                }
            }
            CommandId::ItemNew => {
                let parent = ctx.borrow().window.clone();
                let ctx_weak = Rc::downgrade(ctx);
                present_quick_capture(&parent, move |title, kind, content| {
                    if let Some(ctx_rc) = ctx_weak.upgrade() {
                        let should_sync_editor = {
                            let mut guard = ctx_rc.borrow_mut();
                            let folder_id = guard.workspace.filter().folder_id.clone();
                            match guard.workspace.create_item(LinuxItemCreate {
                                title,
                                kind,
                                content_inline: Some(content),
                                folder_id,
                                pinned: false,
                                tag_names: Vec::new(),
                                encrypt: false,
                            }) {
                                Ok(created) => {
                                    match guard.workspace.select_item(Some(&created.item.id)) {
                                        Ok(_) => {
                                            guard.clear_status();
                                            guard.refresh_item_list(None);
                                            true
                                        }
                                        Err(err) => {
                                            guard.set_error_status(&format!(
                                                "Created item, but kept current unsaved draft: {err}"
                                            ));
                                            guard.refresh_item_list(None);
                                            false
                                        }
                                    }
                                }
                                Err(err) => {
                                    guard
                                        .set_error_status(&format!("Failed to create item: {err}"));
                                    false
                                }
                            }
                        };
                        if should_sync_editor {
                            Self::sync_editor_from_draft(&ctx_rc);
                        }
                        if ctx_rc.borrow().should_rerun_active_search() {
                            Self::trigger_search(&ctx_rc);
                        }
                    }
                });
                true
            }
            CommandId::ItemSave | CommandId::EmacsSaveBuffer => {
                {
                    let mut guard = ctx.borrow_mut();
                    match guard.workspace.save_dirty_draft("owner") {
                        Ok(SaveDraftOutcome::NoChanges | SaveDraftOutcome::Saved(_)) => {
                            guard.clear_status();
                        }
                        Ok(SaveDraftOutcome::ConflictDetected { conflict }) => {
                            guard.set_error_status(&format!(
                                "Save conflict on item {} (incoming rev {})",
                                conflict.item_id, conflict.incoming_revision
                            ));
                        }
                        Err(err) => {
                            guard.set_error_status(&format!("Failed to save draft: {err}"));
                        }
                    }
                    guard.refresh_item_list(None);
                    guard.refresh_inspector();
                }
                Self::sync_split_panes_ui(ctx);
                if ctx.borrow().should_rerun_active_search() {
                    Self::trigger_search(ctx);
                }
                true
            }
            CommandId::ItemPinToggle => {
                let res = {
                    let mut guard = ctx.borrow_mut();
                    let res = guard.workspace.dispatch_command_invocation(inv);
                    let pinned = guard
                        .workspace
                        .layout()
                        .draft
                        .selected_item_id
                        .as_deref()
                        .and_then(|id| guard.workspace.get_item_snapshot(id).ok().flatten())
                        .is_some_and(|d| d.item.pinned);
                    match &res {
                        Ok(true) => {
                            guard.set_info_status(if pinned {
                                "Pinned item."
                            } else {
                                "Unpinned item."
                            });
                            guard.refresh_item_list(None);
                            guard.refresh_inspector();
                        }
                        Ok(false) => {}
                        Err(err) => {
                            guard.set_error_status(&format!("Toggle pin failed: {err}"));
                            guard.refresh_inspector();
                        }
                    }
                    res
                };
                if matches!(res, Ok(true)) {
                    if ctx.borrow().should_rerun_active_search() {
                        Self::trigger_search(ctx);
                    }
                    Self::sync_editor_from_draft(ctx);
                }
                true
            }
            CommandId::EmacsSplitWindowBelow
            | CommandId::EmacsSplitWindowRight
            | CommandId::EmacsDeleteOtherWindows
            | CommandId::EmacsOtherWindow => {
                let refresh = {
                    let mut guard = ctx.borrow_mut();
                    let before = {
                        let layout = guard.workspace.layout();
                        SplitCommandSnapshot {
                            selected_item_id: layout.draft.selected_item_id.clone(),
                            is_dirty: layout.draft.is_dirty(),
                            base_revision: layout.draft.base_revision,
                            active_split_pane: layout.active_split_pane,
                            split_orientation: layout.split_orientation,
                        }
                    };
                    let res = guard.workspace.dispatch_command_invocation(inv);
                    let after = {
                        let layout = guard.workspace.layout();
                        SplitCommandSnapshot {
                            selected_item_id: layout.draft.selected_item_id.clone(),
                            is_dirty: layout.draft.is_dirty(),
                            base_revision: layout.draft.base_revision,
                            active_split_pane: layout.active_split_pane,
                            split_orientation: layout.split_orientation,
                        }
                    };
                    let refresh = plan_split_command_ui_refresh(
                        inv.command,
                        matches!(res, Ok(true)),
                        &before,
                        &after,
                    );
                    match &res {
                        Ok(_) => {
                            guard.clear_status();
                            if refresh.refresh_saved_item {
                                guard.refresh_item_list(None);
                                if !refresh.sync_editor {
                                    guard.refresh_inspector();
                                    guard.update_security_badge();
                                    guard.sync_nav_and_tabs_ui();
                                }
                            }
                        }
                        Err(err) => {
                            guard.set_error_status(&format!("Split pane command failed: {err}"));
                            if refresh.refresh_saved_item {
                                guard.refresh_item_list(None);
                                guard.sync_nav_and_tabs_ui();
                            }
                            guard.refresh_inspector();
                        }
                    }
                    refresh
                };
                if refresh.refresh_saved_item && ctx.borrow().should_rerun_active_search() {
                    Self::trigger_search(ctx);
                }
                if refresh.sync_editor {
                    Self::sync_editor_from_draft(ctx);
                } else if refresh.sync_split_panes {
                    Self::sync_split_panes_ui(ctx);
                }
                if refresh.focus_active_pane {
                    Self::focus_active_split_editor(ctx);
                }
                true
            }
            CommandId::ItemDelete => {
                Self::soft_delete_selected_item(ctx);
                true
            }
            CommandId::ItemShare => {
                Self::open_share_dialog(ctx);
                true
            }
            CommandId::ItemExport => {
                Self::open_export_dialog(ctx);
                true
            }
            CommandId::SyncTrigger => {
                Self::trigger_manual_sync(ctx);
                true
            }
            CommandId::AppLockVault => {
                {
                    let mut guard = ctx.borrow_mut();
                    match guard.workspace.lock_vault() {
                        Ok(()) => {
                            guard.close_knowledge_graph_dialog();
                            guard.clear_status();
                        }
                        Err(err) => guard.set_error_status(&format!("Lock vault failed: {err}")),
                    }
                }
                Self::refresh_item_list_and_rerun_search_if_stale(ctx);
                Self::sync_editor_from_draft(ctx);
                true
            }
            CommandId::VimExCommand => {
                match inv.text_arg.as_deref().map(str::trim) {
                    Some("w" | "write") => Self::dispatch_command(ctx, CommandId::ItemSave),
                    Some("lock") => Self::dispatch_command(ctx, CommandId::AppLockVault),
                    Some("graph") => Self::open_knowledge_graph(ctx),
                    Some("share") => Self::open_share_dialog(ctx),
                    Some("export") => Self::dispatch_command(ctx, CommandId::ItemExport),
                    Some("watch") => Self::trigger_watch_sync(ctx),
                    Some("theme") => Self::open_theme_studio(ctx),
                    Some("auth" | "security") => Self::open_security_dialog(ctx),
                    _ => {}
                }
                true
            }
            _ => {
                let (editor_view, editor_buffer) = {
                    let guard = ctx.borrow();
                    (guard.editor_view.clone(), guard.editor_buffer.clone())
                };
                Self::apply_editor_command(ctx, &editor_view, &editor_buffer, inv)
            }
        }
    }

    fn apply_editor_command(
        ctx: &Rc<RefCell<Self>>,
        view: &gtk4::TextView,
        buf: &gtk4::TextBuffer,
        inv: &CommandInvocation,
    ) -> bool {
        let count = inv.count.max(1).min(i32::MAX as u32) as i32;
        let insert_mark = buf.get_insert();
        let mut iter = buf.iter_at_mark(&insert_mark);
        let editable = view.is_editable();

        let start = buf.start_iter();
        let end = buf.end_iter();
        let text = buf.text(&start, &end, false).to_string();
        let selection_range = buffer_selection_char_range(buf);
        let point_char = iter.offset().max(0) as usize;

        let outcome = {
            let (cursor_char, selection_len) = selection_range;
            let mut guard = ctx.borrow_mut();
            let keymap_mode = guard.key_controller.mode();
            let vim_mode_after = guard.key_controller.vim_mode();
            let outcome = guard.vim_editor.execute(
                &text,
                cursor_char,
                selection_len,
                editable,
                keymap_mode,
                vim_mode_after,
                inv,
            );
            for (reg, entry, is_yank) in &outcome.updated_registers {
                if *is_yank {
                    guard
                        .key_controller
                        .store_vim_yank(*reg, entry.content.clone(), entry.kind);
                } else {
                    let target_reg = reg.unwrap_or('"');
                    guard
                        .key_controller
                        .set_vim_register(target_reg, entry.clone());
                }
            }
            outcome
        };

        if outcome.handled {
            if let Some(ref clip_text) = outcome.clipboard_write {
                view.clipboard().set_text(clip_text);
            }
            if let Some(after) = outcome.paste_system_clipboard {
                if editable {
                    if after && !iter.ends_line() {
                        iter.forward_char();
                        buf.place_cursor(&iter);
                    }
                    buf.paste_clipboard(&view.clipboard(), None, editable);
                    view.scroll_mark_onscreen(&insert_mark);
                }
            } else {
                apply_editor_buffer_outcome(
                    view,
                    buf,
                    &insert_mark,
                    outcome.transform,
                    outcome.selection,
                );
            }
            return true;
        }

        let (emacs_outcome, suppress_yank_flag) = {
            let (emacs_cursor, emacs_sel_len) =
                emacs_editor_cursor_and_selection(inv.command, point_char, selection_range);
            let mut guard = ctx.borrow_mut();
            let outcome = guard.emacs_editor.execute_with_point(
                &text,
                emacs_cursor,
                emacs_sel_len,
                point_char,
                editable,
                inv,
            );
            (outcome, guard.suppress_yank_invalidation.clone())
        };

        if emacs_outcome.handled {
            if let Some(ref clip_text) = emacs_outcome.clipboard_write {
                view.clipboard().set_text(clip_text);
            }
            if emacs_outcome.paste_system_clipboard {
                if editable {
                    buf.paste_clipboard(&view.clipboard(), None, editable);
                    view.scroll_mark_onscreen(&insert_mark);
                }
            } else {
                let _yank_guard =
                    matches!(inv.command, CommandId::EmacsYank | CommandId::EmacsYankPop)
                        .then(|| ProgrammaticEditGuard::new(suppress_yank_flag));
                apply_editor_buffer_outcome(
                    view,
                    buf,
                    &insert_mark,
                    emacs_outcome.transform,
                    emacs_outcome.selection,
                );
            }
            if emacs_outcome.recenter {
                let mut center_iter = buf.iter_at_mark(&insert_mark);
                view.scroll_to_iter(&mut center_iter, 0.0, true, 0.0, EMACS_RECENTER_YALIGN);
            }
            if emacs_outcome.quit_requested {
                let was_find_visible = {
                    let mut guard = ctx.borrow_mut();
                    let was_visible = guard.workspace.layout().find_replace.visible;
                    if was_visible {
                        guard.workspace.layout_mut().close_editor_find();
                    }
                    guard.clear_status();
                    was_visible
                };
                let quit_iter = buf.iter_at_mark(&insert_mark);
                buf.place_cursor(&quit_iter);
                if was_find_visible {
                    Self::sync_find_replace_ui(ctx, false, false);
                }
            }
            return true;
        }

        match inv.command {
            CommandId::EmacsMoveBackwardChar | CommandId::EditorMoveLeft => {
                iter.backward_chars(count);
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::EmacsMoveForwardChar | CommandId::EditorMoveRight => {
                iter.forward_chars(count);
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::EmacsMoveNextLine | CommandId::EditorMoveDown => {
                let col = iter.line_offset();
                if iter.forward_lines(count) {
                    move_iter_to_clamped_col(&mut iter, col);
                }
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::EmacsMovePrevLine | CommandId::EditorMoveUp => {
                let col = iter.line_offset();
                if iter.backward_lines(count) {
                    move_iter_to_clamped_col(&mut iter, col);
                }
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::EmacsMoveLineStart | CommandId::EditorMoveLineStart => {
                iter.set_line_offset(0);
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::EmacsMoveLineEnd | CommandId::EditorMoveLineEnd => {
                if !iter.ends_line() {
                    iter.forward_to_line_end();
                }
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::EmacsMoveDocStart | CommandId::EditorMoveDocStart => {
                iter = buf.start_iter();
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::EmacsMoveDocEnd | CommandId::EditorMoveDocEnd => {
                iter = buf.end_iter();
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::EmacsMoveForwardWord | CommandId::EditorMoveWordForward => {
                iter.forward_word_ends(count);
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::EmacsMoveBackwardWord | CommandId::EditorMoveWordBackward => {
                iter.backward_word_starts(count);
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::EmacsScrollUp | CommandId::EditorPageUp => {
                let col = iter.line_offset();
                iter.backward_lines(count.saturating_mul(16));
                move_iter_to_clamped_col(&mut iter, col);
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::EmacsScrollDown | CommandId::EditorPageDown => {
                let col = iter.line_offset();
                iter.forward_lines(count.saturating_mul(16));
                move_iter_to_clamped_col(&mut iter, col);
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::EmacsDeleteForwardChar | CommandId::EditorDeleteForward => {
                if editable && !iter.is_end() {
                    let mut end = iter;
                    end.forward_chars(count);
                    buf.begin_user_action();
                    buf.delete(&mut iter, &mut end);
                    buf.end_user_action();
                    view.scroll_mark_onscreen(&insert_mark);
                }
                true
            }
            CommandId::EditorDeleteBackward => {
                if editable && !iter.is_start() {
                    let mut start = iter;
                    start.backward_chars(count);
                    buf.begin_user_action();
                    buf.delete(&mut start, &mut iter);
                    buf.end_user_action();
                    view.scroll_mark_onscreen(&insert_mark);
                }
                true
            }
            CommandId::VimUndo | CommandId::EmacsUndo | CommandId::EditorUndo => {
                if editable && buf.can_undo() {
                    for _ in 0..count {
                        if !buf.can_undo() {
                            break;
                        }
                        buf.undo();
                    }
                    view.scroll_mark_onscreen(&insert_mark);
                }
                true
            }
            CommandId::VimRedo | CommandId::EditorRedo => {
                if editable && buf.can_redo() {
                    for _ in 0..count {
                        if !buf.can_redo() {
                            break;
                        }
                        buf.redo();
                    }
                    view.scroll_mark_onscreen(&insert_mark);
                }
                true
            }
            CommandId::EditorSelectAll => {
                let start = buf.start_iter();
                let end = buf.end_iter();
                buf.select_range(&start, &end);
                true
            }
            CommandId::EditorCopy => {
                buf.copy_clipboard(&view.clipboard());
                true
            }
            CommandId::EditorCut => {
                buf.cut_clipboard(&view.clipboard(), editable);
                true
            }
            CommandId::EditorPaste => {
                buf.paste_clipboard(&view.clipboard(), None, editable);
                true
            }
            _ => false,
        }
    }
}

fn write_export_atomically(dest: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let pid = std::process::id();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for attempt in 0..16_u32 {
        let tmp_path = parent.join(format!(".typica-export.tmp-{pid}-{nonce}-{attempt}"));
        let mut open_options = fs::OpenOptions::new();
        open_options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open_options.mode(0o600);
        }
        match open_options.open(&tmp_path) {
            Ok(mut file) => {
                let write_res = (|| -> std::io::Result<()> {
                    file.write_all(bytes)?;
                    file.sync_all()?;
                    match fs::metadata(dest) {
                        Ok(metadata) => fs::set_permissions(&tmp_path, metadata.permissions())?,
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                        Err(err) => return Err(err),
                    }
                    Ok(())
                })();
                if let Err(err) = write_res {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(err);
                }
                if let Err(err) = fs::rename(&tmp_path, dest) {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(err);
                }
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "failed to allocate temporary export file",
    ))
}

fn save_exported_item_to_gio_file(file: &gtk4::gio::File, bytes: &[u8]) -> Result<(), String> {
    if let Some(path) = gtk4::gio::prelude::FileExt::path(file) {
        write_export_atomically(&path, bytes).map_err(|e| e.to_string())
    } else {
        gtk4::gio::prelude::FileExt::replace_contents(
            file,
            bytes,
            None,
            false,
            gtk4::gio::FileCreateFlags::REPLACE_DESTINATION,
            gtk4::gio::Cancellable::NONE,
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    }
}

pub fn build_application() -> adw::Application {
    let app = adw::Application::builder()
        .application_id(KEYRING_APPLICATION_ID)
        .build();

    app.connect_activate(|app| {
        let data_dir = glib::user_data_dir().join("typica");
        let db_path = data_dir.join("typica.db");
        let blobs_dir = data_dir.join("blobs");
        let keyring: Arc<dyn SecretKeyring> = Arc::new(LibsecretKeyring::default());
        let mut workspace =
            LinuxWorkspaceState::open(db_path, blobs_dir, 256 * 1024 * 1024, keyring)
                .expect("open workspace");
        let snapshot = workspace
            .bootstrap_cold_start(50)
            .expect("bootstrap cold start");

        let css = ThemeCssController::new();
        css.apply(&snapshot.active_theme);

        let mut key_controller =
            LinuxKeymapController::new(snapshot.keymap_mode, ImeCoordinator::system_default());
        let _ = key_controller.apply_synced_config_with_approval(
            snapshot.keymap_mode,
            snapshot.keymap_overrides_json.as_deref(),
            snapshot.keymap_overrides_locally_approved,
        );

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Typica")
            .default_width(1280)
            .default_height(840)
            .build();
        window.add_css_class("typica-window");

        let sidebar_list = gtk4::ListBox::new();
        sidebar_list.add_css_class("typica-sidebar");
        let sidebar_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&sidebar_list)
            .build();
        let sidebar_toolbar = adw::ToolbarView::new();
        let sidebar_header = adw::HeaderBar::new();
        let manage_folders_btn = gtk4::Button::with_label("Folders");
        let manage_tags_btn = gtk4::Button::with_label("Tags");
        sidebar_header.pack_start(&manage_folders_btn);
        sidebar_header.pack_end(&manage_tags_btn);
        sidebar_toolbar.add_top_bar(&sidebar_header);
        sidebar_toolbar.set_content(Some(&sidebar_scroller));
        let sidebar_page = adw::NavigationPage::new(&sidebar_toolbar, "Workspace");

        let search_entry = gtk4::SearchEntry::new();
        search_entry.set_placeholder_text(Some("Search notes..."));
        let search_mode_labels: Vec<&str> = SearchMode::all().iter().map(|m| m.label()).collect();
        let search_mode_dropdown = gtk4::DropDown::from_strings(&search_mode_labels);
        search_mode_dropdown.set_hexpand(true);
        let search_mode_label = gtk4::Label::new(Some("Mode"));
        search_mode_label.add_css_class("dim-label");
        let search_mode_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        search_mode_row.append(&search_mode_label);
        search_mode_row.append(&search_mode_dropdown);
        let search_notice_label = gtk4::Label::new(None);
        search_notice_label.set_halign(gtk4::Align::Start);
        search_notice_label.set_wrap(true);
        search_notice_label.add_css_class("typica-status-banner");
        search_notice_label.set_visible(false);
        let trash_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let trash_bar_label = gtk4::Label::new(Some("Trash (Deleted Items)"));
        trash_bar_label.set_halign(gtk4::Align::Start);
        trash_bar_label.set_hexpand(true);
        trash_bar_label.add_css_class("heading");
        let trash_back_btn = gtk4::Button::with_label("All Items");
        trash_bar.append(&trash_bar_label);
        trash_bar.append(&trash_back_btn);
        trash_bar.set_visible(false);
        let item_list = gtk4::ListBox::new();
        item_list.add_css_class("typica-item-list");
        let item_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&item_list)
            .build();
        let item_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        item_list_box.set_margin_top(6);
        item_list_box.set_margin_bottom(6);
        item_list_box.set_margin_start(6);
        item_list_box.set_margin_end(6);
        item_list_box.append(&search_entry);
        item_list_box.append(&search_mode_row);
        item_list_box.append(&search_notice_label);
        item_list_box.append(&trash_bar);
        item_list_box.append(&item_scroller);

        let new_note_btn = gtk4::Button::with_label("New");
        let list_header = adw::HeaderBar::new();
        list_header.pack_end(&new_note_btn);
        let list_toolbar = adw::ToolbarView::new();
        list_toolbar.add_top_bar(&list_header);
        list_toolbar.set_content(Some(&item_list_box));
        let list_page = adw::NavigationPage::new(&list_toolbar, "Items");

        let palette_btn = gtk4::Button::with_label("Commands");
        let theme_btn = gtk4::Button::with_label("Theme Studio");
        let config_btn = gtk4::Button::with_label("Config & AI");
        let security_btn = gtk4::Button::with_label("Security");
        let graph_btn = gtk4::Button::with_label("Graph");
        let watch_btn = gtk4::Button::with_label("Watch");
        let share_btn = gtk4::Button::with_label("Share");
        let export_btn = gtk4::Button::with_label("Export");
        let pin_btn = gtk4::Button::with_label("Pin");
        let save_btn = gtk4::Button::with_label("Save");
        let inspector_btn = gtk4::Button::with_label("Inspector");
        let mode_badge = gtk4::Label::new(Some("DEFAULT"));
        mode_badge.add_css_class("typica-vim-badge");
        let security_badge = gtk4::Label::new(Some("Vault: Off · Sync: Offline"));
        security_badge.add_css_class("dim-label");

        let detail_header = adw::HeaderBar::new();
        detail_header.pack_start(&palette_btn);
        detail_header.pack_start(&mode_badge);
        detail_header.pack_start(&security_badge);
        detail_header.pack_end(&inspector_btn);
        detail_header.pack_end(&save_btn);
        detail_header.pack_end(&pin_btn);
        detail_header.pack_end(&export_btn);
        detail_header.pack_end(&share_btn);
        detail_header.pack_end(&graph_btn);
        detail_header.pack_end(&watch_btn);
        detail_header.pack_end(&security_btn);
        detail_header.pack_end(&config_btn);
        detail_header.pack_end(&theme_btn);

        let status_label = gtk4::Label::new(None);
        status_label.set_halign(gtk4::Align::Start);
        status_label.set_wrap(true);
        status_label.add_css_class("typica-status-banner");
        status_label.set_visible(false);

        let keymap_approval_banner_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        keymap_approval_banner_box.add_css_class("typica-status-banner");
        keymap_approval_banner_box.set_visible(false);
        let keymap_approval_label = gtk4::Label::new(None);
        keymap_approval_label.set_halign(gtk4::Align::Start);
        keymap_approval_label.set_hexpand(true);
        keymap_approval_label.set_wrap(true);
        let keymap_approval_reject_btn = gtk4::Button::with_label("Reject");
        keymap_approval_reject_btn.add_css_class("destructive-action");
        let keymap_approval_approve_btn = gtk4::Button::with_label("Approve");
        keymap_approval_approve_btn.add_css_class("suggested-action");
        keymap_approval_banner_box.append(&keymap_approval_label);
        keymap_approval_banner_box.append(&keymap_approval_reject_btn);
        keymap_approval_banner_box.append(&keymap_approval_approve_btn);

        let nav_back_btn = gtk4::Button::with_label("←");
        nav_back_btn.set_tooltip_text(Some("Navigate Back (Alt+Left)"));
        nav_back_btn.set_sensitive(false);
        let nav_forward_btn = gtk4::Button::with_label("→");
        nav_forward_btn.set_tooltip_text(Some("Navigate Forward (Alt+Right)"));
        nav_forward_btn.set_sensitive(false);
        let nav_history_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        nav_history_box.add_css_class("linked");
        nav_history_box.append(&nav_back_btn);
        nav_history_box.append(&nav_forward_btn);
        let tabs_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let tabs_scroller = gtk4::ScrolledWindow::builder()
            .hexpand(true)
            .vexpand(false)
            .child(&tabs_box)
            .build();
        tabs_scroller.set_policy(gtk4::PolicyType::Automatic, gtk4::PolicyType::Never);
        let nav_tabs_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        nav_tabs_row.append(&nav_history_box);
        nav_tabs_row.append(&tabs_scroller);
        nav_tabs_row.set_visible(false);

        let title_entry = gtk4::Entry::new();
        title_entry.set_placeholder_text(Some("Item title"));
        title_entry.set_hexpand(true);
        let mode_live_btn = gtk4::ToggleButton::with_label("Live");
        let mode_source_btn = gtk4::ToggleButton::with_label("Source");
        mode_source_btn.set_group(Some(&mode_live_btn));
        let mode_split_btn = gtk4::ToggleButton::with_label("Split");
        mode_split_btn.set_group(Some(&mode_live_btn));
        mode_live_btn.set_active(true);
        let editor_mode_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        editor_mode_box.add_css_class("linked");
        editor_mode_box.append(&mode_live_btn);
        editor_mode_box.append(&mode_source_btn);
        editor_mode_box.append(&mode_split_btn);
        editor_mode_box.set_visible(false);
        let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        title_row.append(&title_entry);
        title_row.append(&editor_mode_box);

        let format_bold_btn = gtk4::Button::with_label("Bold");
        format_bold_btn.set_tooltip_text(Some("Toggle Bold (Ctrl+B)"));
        let format_italic_btn = gtk4::Button::with_label("Italic");
        format_italic_btn.set_tooltip_text(Some("Toggle Italic (Ctrl+I)"));
        let format_code_btn = gtk4::Button::with_label("Code");
        format_code_btn.set_tooltip_text(Some("Toggle Inline Code (Ctrl+`)"));
        let format_link_btn = gtk4::Button::with_label("Link");
        format_link_btn.set_tooltip_text(Some("Insert Link (Ctrl+L)"));
        let format_outdent_btn = gtk4::Button::with_label("Outdent");
        format_outdent_btn.set_tooltip_text(Some("Outdent Lines (Ctrl+[)"));
        let format_indent_btn = gtk4::Button::with_label("Indent");
        format_indent_btn.set_tooltip_text(Some("Indent Lines (Ctrl+])"));
        let format_bar_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        format_bar_box.add_css_class("linked");
        format_bar_box.append(&format_bold_btn);
        format_bar_box.append(&format_italic_btn);
        format_bar_box.append(&format_code_btn);
        format_bar_box.append(&format_link_btn);
        format_bar_box.append(&format_outdent_btn);
        format_bar_box.append(&format_indent_btn);
        format_bar_box.set_visible(false);

        let find_entry = gtk4::Entry::new();
        find_entry.set_placeholder_text(Some("Find in item..."));
        find_entry.set_hexpand(true);
        let find_count_label = gtk4::Label::new(Some("0"));
        find_count_label.add_css_class("dim-label");
        let find_case_btn = gtk4::ToggleButton::with_label("Aa");
        let find_prev_btn = gtk4::Button::with_label("Prev");
        let find_next_btn = gtk4::Button::with_label("Next");
        let find_replace_toggle_btn = gtk4::ToggleButton::with_label("Replace");
        let find_close_btn = gtk4::Button::with_label("Close");
        let find_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        find_row.append(&find_entry);
        find_row.append(&find_count_label);
        find_row.append(&find_case_btn);
        find_row.append(&find_prev_btn);
        find_row.append(&find_next_btn);
        find_row.append(&find_replace_toggle_btn);
        find_row.append(&find_close_btn);

        let replace_entry = gtk4::Entry::new();
        replace_entry.set_placeholder_text(Some("Replace with..."));
        replace_entry.set_hexpand(true);
        let replace_one_btn = gtk4::Button::with_label("Replace");
        let replace_all_btn = gtk4::Button::with_label("All");
        let replace_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        replace_row.append(&replace_entry);
        replace_row.append(&replace_one_btn);
        replace_row.append(&replace_all_btn);
        replace_row.set_visible(false);

        let find_bar_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        find_bar_box.add_css_class("typica-status-banner");
        find_bar_box.append(&find_row);
        find_bar_box.append(&replace_row);
        find_bar_box.set_visible(false);

        let editor_view = gtk4::TextView::new();
        editor_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        editor_view.set_top_margin(12);
        editor_view.set_bottom_margin(12);
        editor_view.set_left_margin(16);
        editor_view.set_right_margin(16);
        editor_view.add_css_class("typica-prose-editor");
        let editor_buffer = editor_view.buffer();

        let editor_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&editor_view)
            .build();

        let markdown_preview_view = gtk4::TextView::new();
        markdown_preview_view.set_editable(false);
        markdown_preview_view.set_cursor_visible(false);
        markdown_preview_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        markdown_preview_view.set_top_margin(12);
        markdown_preview_view.set_bottom_margin(12);
        markdown_preview_view.set_left_margin(16);
        markdown_preview_view.set_right_margin(16);
        markdown_preview_view.add_css_class("typica-prose-editor");
        let markdown_preview_buffer = markdown_preview_view.buffer();
        let markdown_preview_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&markdown_preview_view)
            .build();
        markdown_preview_scroller.set_visible(false);

        let editor_split_paned = gtk4::Paned::new(gtk4::Orientation::Horizontal);
        editor_split_paned.set_vexpand(true);
        editor_split_paned.set_hexpand(true);
        editor_split_paned.set_start_child(Some(&editor_scroller));
        editor_split_paned.set_end_child(Some(&markdown_preview_scroller));
        editor_split_paned.set_resize_start_child(true);
        editor_split_paned.set_resize_end_child(true);
        editor_split_paned.set_shrink_start_child(false);
        editor_split_paned.set_shrink_end_child(false);

        let sync_programmatic_edit = Rc::new(Cell::new(false));
        let suppress_yank_invalidation = Rc::new(Cell::new(false));
        let decorator = Rc::new(RefCell::new(MarkdownLiveDecorator::new()));
        let draft_content_sink: Rc<RefCell<Option<Rc<RefCell<AppContext>>>>> =
            Rc::new(RefCell::new(None));
        let sink_for_viewer = draft_content_sink.clone();
        let viewer_pane = MultiFormatViewerPane::new(&editor_split_paned, move |updated_content| {
            if let Some(ctx_rc) = sink_for_viewer.borrow().as_ref() {
                let should_sync_find = {
                    let mut guard = ctx_rc.borrow_mut();
                    guard.workspace.layout_mut().draft.content_draft = updated_content;
                    guard.sync_cursor_selection_from_active_buffer();
                    let active_find = guard.workspace.layout().find_replace.visible
                        || !guard.workspace.layout().find_replace.query.is_empty();
                    if active_find {
                        guard.workspace.layout_mut().refresh_editor_find_matches(false);
                    }
                    active_find
                };
                if should_sync_find {
                    AppContext::sync_find_replace_ui(ctx_rc, false, false);
                }
            }
        });

        let active_pane_badge = gtk4::Label::new(Some("Active · Pane 1"));
        active_pane_badge.add_css_class("typica-vim-badge");
        let active_pane_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        active_pane_spacer.set_hexpand(true);
        let active_pane_switch_btn = gtk4::Button::with_label("Other Pane");
        active_pane_switch_btn.add_css_class("flat");
        let active_pane_close_others_btn = gtk4::Button::with_label("Single Pane");
        active_pane_close_others_btn.add_css_class("flat");
        let active_pane_banner_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        active_pane_banner_row.append(&active_pane_badge);
        active_pane_banner_row.append(&active_pane_spacer);
        active_pane_banner_row.append(&active_pane_switch_btn);
        active_pane_banner_row.append(&active_pane_close_others_btn);
        active_pane_banner_row.set_visible(false);

        let active_pane_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        active_pane_box.set_vexpand(true);
        active_pane_box.set_hexpand(true);
        active_pane_box.append(&active_pane_banner_row);
        active_pane_box.append(&title_row);
        active_pane_box.append(&format_bar_box);
        active_pane_box.append(&find_bar_box);
        active_pane_box.append(viewer_pane.widget());

        let secondary_pane_badge = gtk4::Label::new(Some("Pane 2"));
        secondary_pane_badge.add_css_class("typica-vim-badge");
        secondary_pane_badge.add_css_class("dim-label");
        let secondary_title_label = gtk4::Label::new(None);
        secondary_title_label.set_halign(gtk4::Align::Start);
        secondary_title_label.set_hexpand(true);
        secondary_title_label.add_css_class("heading");
        let secondary_focus_btn = gtk4::Button::with_label("Focus");
        secondary_focus_btn.add_css_class("flat");
        let secondary_close_btn = gtk4::Button::with_label("×");
        secondary_close_btn.add_css_class("flat");
        secondary_close_btn.set_tooltip_text(Some("Close Other Window (C-x 1)"));
        let secondary_header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        secondary_header_row.append(&secondary_pane_badge);
        secondary_header_row.append(&secondary_title_label);
        secondary_header_row.append(&secondary_focus_btn);
        secondary_header_row.append(&secondary_close_btn);

        let secondary_preview_view = gtk4::TextView::new();
        secondary_preview_view.set_editable(false);
        secondary_preview_view.set_cursor_visible(false);
        secondary_preview_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        secondary_preview_view.set_top_margin(12);
        secondary_preview_view.set_bottom_margin(12);
        secondary_preview_view.set_left_margin(16);
        secondary_preview_view.set_right_margin(16);
        secondary_preview_view.add_css_class("typica-prose-editor");
        let secondary_preview_buffer = secondary_preview_view.buffer();
        let secondary_preview_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&secondary_preview_view)
            .build();
        let secondary_pane_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        secondary_pane_box.set_vexpand(true);
        secondary_pane_box.set_hexpand(true);
        secondary_pane_box.set_focusable(true);
        secondary_pane_box.append(&secondary_header_row);
        secondary_pane_box.append(&secondary_preview_scroller);
        secondary_pane_box.set_visible(false);

        let split_paned = gtk4::Paned::new(gtk4::Orientation::Horizontal);
        split_paned.set_vexpand(true);
        split_paned.set_hexpand(true);
        split_paned.set_start_child(Some(&active_pane_box));
        split_paned.set_end_child(Some(&secondary_pane_box));
        split_paned.set_resize_start_child(true);
        split_paned.set_resize_end_child(true);
        split_paned.set_shrink_start_child(false);
        split_paned.set_shrink_end_child(false);

        let editor_column = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        editor_column.add_css_class("typica-editor-surface");
        editor_column.set_margin_top(8);
        editor_column.set_margin_bottom(8);
        editor_column.set_margin_start(12);
        editor_column.set_margin_end(12);
        editor_column.append(&status_label);
        editor_column.append(&keymap_approval_banner_box);
        editor_column.append(&nav_tabs_row);
        editor_column.append(&split_paned);

        let inspector_meta_label = gtk4::Label::new(Some("No item selected"));
        inspector_meta_label.set_halign(gtk4::Align::Start);
        inspector_meta_label.set_valign(gtk4::Align::Start);
        inspector_meta_label.set_wrap(true);
        let item_org_title_label = gtk4::Label::new(Some("Organization"));
        item_org_title_label.set_halign(gtk4::Align::Start);
        item_org_title_label.add_css_class("heading");
        let item_folder_dropdown = gtk4::DropDown::from_strings(&["(No Folder)"]);
        item_folder_dropdown.set_hexpand(true);
        let item_move_folder_btn = gtk4::Button::with_label("Move");
        let item_folder_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        item_folder_row.append(&item_folder_dropdown);
        item_folder_row.append(&item_move_folder_btn);
        let item_tags_entry = gtk4::Entry::new();
        item_tags_entry.set_placeholder_text(Some("Comma-separated tags (e.g. linux, gtk4)"));
        item_tags_entry.set_hexpand(true);
        let item_tags_save_btn = gtk4::Button::with_label("Save Tags");
        let item_tags_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        item_tags_row.append(&item_tags_entry);
        item_tags_row.append(&item_tags_save_btn);
        let item_tag_add_dropdown = gtk4::DropDown::from_strings(&["(No workspace tags)"]);
        item_tag_add_dropdown.set_hexpand(true);
        let item_tag_add_btn = gtk4::Button::with_label("Add Tag");
        let item_tag_add_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        item_tag_add_row.append(&item_tag_add_dropdown);
        item_tag_add_row.append(&item_tag_add_btn);
        let item_manage_tags_btn = gtk4::Button::with_label("Manage Tags...");
        let item_pin_btn = gtk4::Button::with_label("Pin");
        let item_soft_delete_btn = gtk4::Button::with_label("Move to Trash");
        item_soft_delete_btn.add_css_class("destructive-action");
        let item_org_footer_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        item_org_footer_row.append(&item_manage_tags_btn);
        item_org_footer_row.append(&item_pin_btn);
        item_org_footer_row.append(&item_soft_delete_btn);
        let item_org_section_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        item_org_section_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        item_org_section_box.append(&item_org_title_label);
        item_org_section_box.append(&item_folder_row);
        item_org_section_box.append(&item_tags_row);
        item_org_section_box.append(&item_tag_add_row);
        item_org_section_box.append(&item_org_footer_row);
        item_org_section_box.set_visible(false);

        let trash_actions_title = gtk4::Label::new(Some("Trash Item"));
        trash_actions_title.set_halign(gtk4::Align::Start);
        trash_actions_title.add_css_class("heading");
        let trash_restore_btn = gtk4::Button::with_label("Restore from Trash");
        trash_restore_btn.add_css_class("suggested-action");
        let trash_purge_btn = gtk4::Button::with_label("Purge Forever");
        trash_purge_btn.add_css_class("destructive-action");
        let trash_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        trash_btn_row.append(&trash_restore_btn);
        trash_btn_row.append(&trash_purge_btn);
        let trash_item_actions_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        trash_item_actions_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        trash_item_actions_box.append(&trash_actions_title);
        trash_item_actions_box.append(&trash_btn_row);
        trash_item_actions_box.set_visible(false);
        let ai_title_label = gtk4::Label::new(Some("AI Index"));
        ai_title_label.set_halign(gtk4::Align::Start);
        ai_title_label.add_css_class("heading");
        let ai_policy_banner_label = gtk4::Label::new(None);
        ai_policy_banner_label.set_halign(gtk4::Align::Start);
        ai_policy_banner_label.set_wrap(true);
        ai_policy_banner_label.add_css_class("typica-status-banner");
        ai_policy_banner_label.set_visible(false);
        let ai_status_badge = gtk4::Label::new(Some("Unknown"));
        ai_status_badge.set_halign(gtk4::Align::Start);
        ai_status_badge.add_css_class("typica-vim-badge");
        let ai_detail_label = gtk4::Label::new(None);
        ai_detail_label.set_halign(gtk4::Align::Start);
        ai_detail_label.set_wrap(true);
        ai_detail_label.add_css_class("dim-label");
        ai_detail_label.set_visible(false);
        let ai_refresh_btn = gtk4::Button::with_label("Refresh AI");
        let ai_reindex_btn = gtk4::Button::with_label("Reindex AI");
        ai_reindex_btn.add_css_class("suggested-action");
        let ai_buttons_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        ai_buttons_box.append(&ai_refresh_btn);
        ai_buttons_box.append(&ai_reindex_btn);
        let ai_policy_btn = gtk4::Button::with_label("Policy Settings...");
        ai_policy_btn.set_halign(gtk4::Align::Start);
        let ai_section_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        ai_section_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        ai_section_box.append(&ai_title_label);
        ai_section_box.append(&ai_policy_banner_label);
        ai_section_box.append(&ai_status_badge);
        ai_section_box.append(&ai_detail_label);
        ai_section_box.append(&ai_buttons_box);
        ai_section_box.append(&ai_policy_btn);
        ai_section_box.set_visible(false);
        let revisions_title_label = gtk4::Label::new(Some("Revisions"));
        revisions_title_label.set_halign(gtk4::Align::Start);
        revisions_title_label.add_css_class("heading");
        let revisions_notice_label = gtk4::Label::new(None);
        revisions_notice_label.set_halign(gtk4::Align::Start);
        revisions_notice_label.set_wrap(true);
        revisions_notice_label.add_css_class("typica-status-banner");
        revisions_notice_label.set_visible(false);
        let revisions_list = gtk4::ListBox::new();
        revisions_list.set_selection_mode(gtk4::SelectionMode::None);
        revisions_list.add_css_class("typica-viewer-card");
        let revisions_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&revisions_list)
            .build();
        let revisions_section_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        revisions_section_box.set_vexpand(true);
        revisions_section_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        revisions_section_box.append(&revisions_title_label);
        revisions_section_box.append(&revisions_notice_label);
        revisions_section_box.append(&revisions_scroller);
        revisions_section_box.set_visible(false);
        let inspector_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        inspector_box.add_css_class("typica-inspector");
        inspector_box.set_focusable(true);
        inspector_box.set_width_request(260);
        inspector_box.set_margin_top(12);
        inspector_box.set_margin_bottom(12);
        inspector_box.set_margin_start(12);
        inspector_box.set_margin_end(12);
        inspector_box.set_visible(false);
        inspector_box.append(&inspector_meta_label);
        inspector_box.append(&item_org_section_box);
        inspector_box.append(&trash_item_actions_box);
        inspector_box.append(&ai_section_box);
        inspector_box.append(&revisions_section_box);

        let detail_paned = gtk4::Paned::new(gtk4::Orientation::Horizontal);
        detail_paned.set_start_child(Some(&editor_column));
        detail_paned.set_end_child(Some(&inspector_box));
        detail_paned.set_resize_start_child(true);
        detail_paned.set_resize_end_child(false);

        let detail_toolbar = adw::ToolbarView::new();
        detail_toolbar.add_top_bar(&detail_header);
        detail_toolbar.set_content(Some(&detail_paned));
        let detail_page = adw::NavigationPage::new(&detail_toolbar, "Editor");

        let inner_split = adw::NavigationSplitView::new();
        inner_split.set_sidebar(Some(&list_page));
        inner_split.set_content(Some(&detail_page));
        let inner_page = adw::NavigationPage::new(&inner_split, "Notes");

        let outer_split = adw::NavigationSplitView::new();
        outer_split.set_sidebar(Some(&sidebar_page));
        outer_split.set_content(Some(&inner_page));

        let lock_gate_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        lock_gate_box.add_css_class("typica-lock-gate");
        lock_gate_box.set_halign(gtk4::Align::Center);
        lock_gate_box.set_valign(gtk4::Align::Center);
        let lock_title = gtk4::Label::new(Some("Typica Workspace Locked"));
        lock_title.add_css_class("title-2");
        let lock_status_label = gtk4::Label::new(Some("Enter your local PIN to unlock."));
        let lock_pin_entry = gtk4::PasswordEntry::new();
        lock_pin_entry.set_show_peek_icon(true);
        lock_pin_entry.set_width_request(280);
        let lock_unlock_btn = gtk4::Button::with_label("Unlock Workspace");
        lock_unlock_btn.add_css_class("suggested-action");
        lock_gate_box.append(&lock_title);
        lock_gate_box.append(&lock_status_label);
        lock_gate_box.append(&lock_pin_entry);
        lock_gate_box.append(&lock_unlock_btn);

        let root_stack = gtk4::Stack::new();
        root_stack.add_named(&outer_split, Some("workspace"));
        root_stack.add_named(&lock_gate_box, Some("lock_gate"));
        window.set_content(Some(&root_stack));

        let im_context = gtk4::IMMulticontext::new();

        let ctx = Rc::new(RefCell::new(AppContext {
            workspace,
            key_controller,
            vim_editor: VimEditorState::new(),
            emacs_editor: EmacsEditorState::new(),
            css,
            decorator: decorator.clone(),
            viewer_pane,
            root_stack,
            lock_status_label: lock_status_label.clone(),
            window: window.clone(),
            outer_split,
            inner_split,
            sidebar_list: sidebar_list.clone(),
            item_list: item_list.clone(),
            trash_bar: trash_bar.clone(),
            search_entry: search_entry.clone(),
            search_mode_dropdown: search_mode_dropdown.clone(),
            search_notice_label,
            status_label,
            keymap_approval_banner_box,
            keymap_approval_label,
            keymap_approval_approve_btn: keymap_approval_approve_btn.clone(),
            keymap_approval_reject_btn: keymap_approval_reject_btn.clone(),
            nav_tabs_row: nav_tabs_row.clone(),
            nav_back_btn: nav_back_btn.clone(),
            nav_forward_btn: nav_forward_btn.clone(),
            tabs_box: tabs_box.clone(),
            title_entry: title_entry.clone(),
            editor_mode_box: editor_mode_box.clone(),
            mode_live_btn: mode_live_btn.clone(),
            mode_source_btn: mode_source_btn.clone(),
            mode_split_btn: mode_split_btn.clone(),
            format_bar_box: format_bar_box.clone(),
            find_bar_box: find_bar_box.clone(),
            find_entry: find_entry.clone(),
            find_count_label: find_count_label.clone(),
            find_case_btn: find_case_btn.clone(),
            find_prev_btn: find_prev_btn.clone(),
            find_next_btn: find_next_btn.clone(),
            find_replace_toggle_btn: find_replace_toggle_btn.clone(),
            replace_row: replace_row.clone(),
            replace_entry: replace_entry.clone(),
            replace_one_btn: replace_one_btn.clone(),
            replace_all_btn: replace_all_btn.clone(),
            editor_split_paned: editor_split_paned.clone(),
            split_paned: split_paned.clone(),
            active_pane_box: active_pane_box.clone(),
            active_pane_banner_row: active_pane_banner_row.clone(),
            active_pane_badge: active_pane_badge.clone(),
            secondary_pane_box: secondary_pane_box.clone(),
            secondary_pane_badge: secondary_pane_badge.clone(),
            secondary_title_label: secondary_title_label.clone(),
            secondary_preview_view: secondary_preview_view.clone(),
            secondary_preview_buffer: secondary_preview_buffer.clone(),
            split_start_is_active: true,
            markdown_preview_scroller: markdown_preview_scroller.clone(),
            markdown_preview_view: markdown_preview_view.clone(),
            markdown_preview_buffer: markdown_preview_buffer.clone(),
            editor_view: editor_view.clone(),
            editor_buffer: editor_buffer.clone(),
            im_context: im_context.clone(),
            mode_badge,
            security_badge,
            inspector_box,
            inspector_meta_label,
            item_org_section_box,
            item_folder_dropdown: item_folder_dropdown.clone(),
            item_folder_choices: RefCell::new(Vec::new()),
            item_move_folder_btn: item_move_folder_btn.clone(),
            item_tags_entry: item_tags_entry.clone(),
            item_tags_save_btn: item_tags_save_btn.clone(),
            item_tag_add_dropdown: item_tag_add_dropdown.clone(),
            item_tag_add_choices: RefCell::new(Vec::new()),
            item_tag_add_btn: item_tag_add_btn.clone(),
            item_manage_tags_btn: item_manage_tags_btn.clone(),
            item_pin_btn: item_pin_btn.clone(),
            item_soft_delete_btn: item_soft_delete_btn.clone(),
            trash_item_actions_box,
            trash_restore_btn: trash_restore_btn.clone(),
            trash_purge_btn: trash_purge_btn.clone(),
            last_inspector_item: RefCell::new(None),
            revisions_section_box,
            revisions_notice_label,
            revisions_scroller,
            revisions_list,
            self_weak: None,
            ai_section_box,
            ai_policy_banner_label,
            ai_status_badge,
            ai_detail_label,
            ai_buttons_box,
            ai_refresh_btn: ai_refresh_btn.clone(),
            ai_reindex_btn: ai_reindex_btn.clone(),
            ai_policy_btn: ai_policy_btn.clone(),
            config_btn: config_btn.clone(),
            graph_btn: graph_btn.clone(),
            share_btn: share_btn.clone(),
            export_btn: export_btn.clone(),
            pin_btn: pin_btn.clone(),
            watch_btn: watch_btn.clone(),
            active_graph_dialog: None,
            active_config_dialog: None,
            watch_in_flight: false,
            sync_in_flight: false,
            sync_programmatic_edit: sync_programmatic_edit.clone(),
            suppress_yank_invalidation: suppress_yank_invalidation.clone(),
        }));
        ctx.borrow_mut().self_weak = Some(Rc::downgrade(&ctx));
        *draft_content_sink.borrow_mut() = Some(ctx.clone());

        {
            let ctx_weak = Rc::downgrade(&ctx);
            let sync_flag = sync_programmatic_edit.clone();
            let viewer_ref = ctx.borrow().viewer_pane.clone();
            viewer_ref.connect_source_selection_changed(move |cursor_char, sel_len| {
                if sync_flag.get() {
                    return;
                }
                if let Some(ctx_rc) = ctx_weak.upgrade() {
                    let mut guard = ctx_rc.borrow_mut();
                    let layout = guard.workspace.layout_mut();
                    layout.editor_cursor_offset = cursor_char;
                    layout.editor_selection_len = sel_len;
                }
            });
        }

        {
            let ctx_weak_fetch = Rc::downgrade(&ctx);
            let ctx_weak_thumb = Rc::downgrade(&ctx);
            let ctx_weak_upload = Rc::downgrade(&ctx);
            let viewer_ref = ctx.borrow().viewer_pane.clone();
            viewer_ref.set_blob_callbacks(ViewerBlobCallbacks {
                on_fetch_blob: Rc::new(move |sha, pinned| {
                    let Some(ctx_rc) = ctx_weak_fetch.upgrade() else {
                        return;
                    };
                    let (service, handle, pane) = {
                        let guard = ctx_rc.borrow();
                        match guard.workspace.prepare_blob_service() {
                            Ok(svc) => (
                                svc,
                                guard.workspace.tokio_handle(),
                                guard.viewer_pane.clone(),
                            ),
                            Err(err) => {
                                guard
                                    .viewer_pane
                                    .set_blob_action_status(&sha, &format!("Fetch failed: {err}"));
                                return;
                            }
                        }
                    };
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    let sha_bg = sha.clone();
                    handle.spawn(async move {
                        let res = service.fetch_blob(&sha_bg, pinned).await;
                        let _ = tx.send(res);
                    });
                    glib::MainContext::default().spawn_local(async move {
                        if let Ok(res) = rx.await {
                            match res {
                                Ok(bytes) => {
                                    let (app_locked, is_cached, detail, content) = {
                                        let guard = ctx_rc.borrow();
                                        let app_locked = guard.workspace.is_app_locked();
                                        if !app_locked {
                                            guard.clear_status();
                                            guard.refresh_inspector();
                                            guard.update_security_badge();
                                        }
                                        let is_cached =
                                            guard.workspace.is_blob_cached(&sha).unwrap_or(false);
                                        let detail = if app_locked {
                                            None
                                        } else {
                                            guard
                                                .workspace
                                                .layout()
                                                .draft
                                                .selected_item_id
                                                .as_deref()
                                                .and_then(|id| {
                                                    guard
                                                        .workspace
                                                        .get_item_snapshot(id)
                                                        .ok()
                                                        .flatten()
                                                })
                                        };
                                        let content =
                                            guard.workspace.layout().draft.content_draft.clone();
                                        (app_locked, is_cached, detail, content)
                                    };
                                    if !app_locked
                                        && let Some(ref d) = detail
                                        && d.item.blob_sha256.as_deref() == Some(sha.as_str())
                                    {
                                        pane.apply_fetched_blob(
                                            d, &content, &sha, &bytes, is_cached,
                                        );
                                    }
                                }
                                Err(err) => {
                                    pane.set_blob_action_status(
                                        &sha,
                                        &format!("Fetch blob failed: {err}"),
                                    );
                                    ctx_rc
                                        .borrow()
                                        .set_error_status(&format!("Fetch blob failed: {err}"));
                                }
                            }
                        }
                    });
                }),
                on_fetch_thumbnail: Rc::new(move |sha| {
                    let Some(ctx_rc) = ctx_weak_thumb.upgrade() else {
                        return;
                    };
                    let (service, handle, pane) = {
                        let guard = ctx_rc.borrow();
                        match guard.workspace.prepare_blob_service() {
                            Ok(svc) => (
                                svc,
                                guard.workspace.tokio_handle(),
                                guard.viewer_pane.clone(),
                            ),
                            Err(err) => {
                                guard.viewer_pane.set_blob_action_status(
                                    &sha,
                                    &format!("Fetch thumb failed: {err}"),
                                );
                                return;
                            }
                        }
                    };
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    let sha_bg = sha.clone();
                    handle.spawn(async move {
                        let res = service.fetch_blob_thumbnail(&sha_bg).await;
                        let _ = tx.send(res);
                    });
                    glib::MainContext::default().spawn_local(async move {
                        if let Ok(res) = rx.await {
                            match res {
                                Ok(bytes_opt) => {
                                    pane.apply_fetched_thumbnail(&sha, bytes_opt.as_deref());
                                }
                                Err(err) => {
                                    pane.set_blob_action_status(
                                        &sha,
                                        &format!("Fetch thumb failed: {err}"),
                                    );
                                }
                            }
                        }
                    });
                }),
                on_upload_thumbnail: Rc::new(move |sha, bytes, mime| {
                    let Some(ctx_rc) = ctx_weak_upload.upgrade() else {
                        return;
                    };
                    let (service, handle, pane) = {
                        let guard = ctx_rc.borrow();
                        match guard.workspace.prepare_blob_service() {
                            Ok(svc) => (
                                svc,
                                guard.workspace.tokio_handle(),
                                guard.viewer_pane.clone(),
                            ),
                            Err(err) => {
                                guard.viewer_pane.set_blob_action_status(
                                    &sha,
                                    &format!("Upload thumb failed: {err}"),
                                );
                                return;
                            }
                        }
                    };
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    let sha_bg = sha.clone();
                    handle.spawn(async move {
                        let res = service.upload_blob_thumbnail(&sha_bg, &bytes, &mime).await;
                        let _ = tx.send(res);
                    });
                    glib::MainContext::default().spawn_local(async move {
                        if let Ok(res) = rx.await {
                            match res {
                                Ok(()) => {
                                    pane.set_blob_action_status(&sha, "Thumbnail uploaded.");
                                }
                                Err(err) => {
                                    pane.set_blob_action_status(
                                        &sha,
                                        &format!("Upload thumb failed: {err}"),
                                    );
                                }
                            }
                        }
                    });
                }),
            });
        }

        {
            let mut guard = ctx.borrow_mut();
            guard.refresh_sidebar();
            if !guard.workspace.is_app_locked() {
                guard.refresh_item_list(None);
            }
            guard.update_mode_badge();
            guard.update_security_badge();
            guard.apply_adaptive_layout(1280);
            guard.sync_lock_gate_view();
        }
        AppContext::sync_editor_from_draft(&ctx);

        {
            let ctx_ref = ctx.clone();
            let pin_ref = lock_pin_entry.clone();
            let status_ref = lock_status_label.clone();
            let try_unlock = Rc::new(move || {
                let pin = pin_ref.text().to_string();
                let (unlocked, has_pending_rotation) = {
                    let mut guard = ctx_ref.borrow_mut();
                    match guard.workspace.unlock_app_with_pin(&pin) {
                        Ok(true) => {
                            pin_ref.set_text("");
                            guard.reload_keymap_controller();
                            guard.refresh_sidebar();
                            guard.refresh_item_list(None);
                            guard.update_security_badge();
                            guard.sync_lock_gate_view();
                            let pending = guard.workspace.has_pending_vault_rotation_outcome();
                            if pending {
                                guard.set_info_status(
                                    "Privacy Vault passphrase rotated while locked. Save your new recovery key in Auth & Security.",
                                );
                            }
                            (true, pending)
                        }
                        Ok(false) => {
                            guard.sync_lock_gate_view();
                            (false, false)
                        }
                        Err(err) => {
                            status_ref.set_text(&err.to_string());
                            (false, false)
                        }
                    }
                };
                if unlocked {
                    AppContext::sync_editor_from_draft(&ctx_ref);
                    if has_pending_rotation {
                        AppContext::open_security_dialog(&ctx_ref);
                    }
                }
            });
            let f1 = try_unlock.clone();
            lock_unlock_btn.connect_clicked(move |_| f1());
            lock_pin_entry.connect_activate(move |_| try_unlock());
        }

        {
            let ctx_ref = ctx.clone();
            sidebar_list.connect_row_activated(move |_list, row| {
                let name = row.widget_name().to_string();
                if name == "folders:manage" {
                    AppContext::open_folder_manager_dialog(&ctx_ref);
                    return;
                }
                if name == "tags:manage" {
                    AppContext::open_tag_manager_dialog(&ctx_ref);
                    return;
                }
                if name == "graph" {
                    AppContext::open_knowledge_graph(&ctx_ref);
                    return;
                }
                if name == "studio" {
                    AppContext::open_theme_studio(&ctx_ref);
                    return;
                }
                if name == "config" {
                    AppContext::open_workspace_config_dialog(&ctx_ref);
                    return;
                }
                if name == "security" {
                    AppContext::open_security_dialog(&ctx_ref);
                    return;
                }
                let mut theme_to_apply = None;
                let filter_changed = {
                    let mut guard = ctx_ref.borrow_mut();
                    let prev_kind = guard.workspace.filter().kind;
                    let prev_folder_id = guard.workspace.filter().normalized_folder_id();
                    let prev_trash = guard.workspace.filter().trash_only;
                    let prev_tag = guard.workspace.filter().tag_name.clone();
                    if name == "all" {
                        let _ = guard.workspace.select_folder(None);
                    } else if name == "pinned" {
                        let _ = guard.workspace.set_pinned_only(true);
                    } else if name == "trash" {
                        let _ = guard.workspace.select_trash();
                    } else if let Some(folder_id) = name.strip_prefix("folder:") {
                        let _ = guard.workspace.select_folder(Some(folder_id.to_string()));
                    } else if let Some(tag_name) = name.strip_prefix("tag:") {
                        let _ = guard.workspace.select_tag(Some(tag_name.to_string()));
                    } else if let Some(theme_id) = name.strip_prefix("theme:") {
                        if let Ok(resolved) = guard.workspace.set_active_theme(theme_id) {
                            theme_to_apply = Some(resolved);
                        }
                    } else if let Some(mode_id) = name.strip_prefix("keymap:") {
                        let mode = match mode_id {
                            "vim" => KeymapMode::Vim,
                            "emacs" => KeymapMode::Emacs,
                            _ => KeymapMode::Default,
                        };
                        if guard.workspace.set_keymap_mode(mode).is_ok() {
                            guard.reload_keymap_controller();
                        }
                    }
                    let new_folder_id = guard.workspace.filter().normalized_folder_id();
                    let changed = guard.workspace.filter().kind != prev_kind
                        || new_folder_id != prev_folder_id
                        || guard.workspace.filter().trash_only != prev_trash
                        || guard.workspace.filter().tag_name != prev_tag;
                    guard.refresh_item_list(None);
                    changed
                };
                if filter_changed && !ctx_ref.borrow().search_entry.text().trim().is_empty() {
                    AppContext::trigger_search(&ctx_ref);
                }
                if let Some(resolved) = theme_to_apply {
                    AppContext::apply_theme_and_decorate(&ctx_ref, resolved);
                }
            });
        }

        {
            let ctx_ref = ctx.clone();
            item_list.connect_row_activated(move |_list, row| {
                let id = row.widget_name().to_string();
                let (should_sync_editor, remote_to_resolve) = {
                    let mut guard = ctx_ref.borrow_mut();
                    if guard.workspace.layout().draft.selected_item_id.as_deref()
                        == Some(id.as_str())
                    {
                        if guard.workspace.graph_state().resolving_item_id.is_some() {
                            guard.workspace.cancel_graph_resolve();
                            guard.clear_status();
                        }
                        (false, None)
                    } else if guard
                        .workspace
                        .get_item_snapshot(&id)
                        .ok()
                        .flatten()
                        .is_some()
                    {
                        match guard.workspace.select_item(Some(&id)) {
                            Ok(_) => {
                                guard.clear_status();
                                guard.refresh_item_list(None);
                                (true, None)
                            }
                            Err(err) => {
                                guard.set_error_status(&format!(
                                    "Could not switch item; unsaved draft preserved: {err}"
                                ));
                                guard.refresh_item_list(None);
                                (false, None)
                            }
                        }
                    } else {
                        (false, Some(id))
                    }
                };
                if let Some(remote_id) = remote_to_resolve {
                    AppContext::resolve_and_open_remote_item(&ctx_ref, &remote_id);
                } else if should_sync_editor {
                    if ctx_ref.borrow().should_rerun_active_search() {
                        AppContext::trigger_search(&ctx_ref);
                    }
                    AppContext::sync_editor_from_draft(&ctx_ref);
                }
            });
        }

        {
            let ctx_ref = ctx.clone();
            search_entry.connect_search_changed(move |_entry| {
                AppContext::trigger_search(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            search_mode_dropdown.connect_selected_notify(move |_dd| {
                let q_non_empty = !ctx_ref.borrow().search_entry.text().trim().is_empty();
                if q_non_empty {
                    AppContext::trigger_search(&ctx_ref);
                } else {
                    let mut guard = ctx_ref.borrow_mut();
                    let mode =
                        SearchMode::from_index(guard.search_mode_dropdown.selected() as usize);
                    guard.workspace.set_search_mode(mode);
                }
            });
        }

        {
            let ctx_ref = ctx.clone();
            let sync_flag = sync_programmatic_edit.clone();
            title_entry.connect_changed(move |entry| {
                if sync_flag.get() {
                    return;
                }
                ctx_ref
                    .borrow_mut()
                    .workspace
                    .layout_mut()
                    .draft
                    .title_draft = entry.text().to_string();
            });
        }

        {
            let ctx_ref = ctx.clone();
            let sync_flag = sync_programmatic_edit.clone();
            editor_buffer.connect_insert_text(move |_buf, location, text| {
                if sync_flag.get() {
                    return;
                }
                let edit_start = location.offset().max(0) as usize;
                let inserted_chars = text.chars().count();
                if inserted_chars > 0 {
                    let mut guard = ctx_ref.borrow_mut();
                    guard
                        .emacs_editor
                        .adjust_marks_for_edit(edit_start, 0, inserted_chars);
                }
            });
        }

        {
            let ctx_ref = ctx.clone();
            let sync_flag = sync_programmatic_edit.clone();
            editor_buffer.connect_delete_range(move |_buf, start, end| {
                if sync_flag.get() {
                    return;
                }
                let start_char = start.offset().max(0) as usize;
                let end_char = end.offset().max(0) as usize;
                let edit_start = start_char.min(end_char);
                let deleted_chars = end_char.max(start_char).saturating_sub(edit_start);
                if deleted_chars > 0 {
                    let mut guard = ctx_ref.borrow_mut();
                    guard
                        .emacs_editor
                        .adjust_marks_for_edit(edit_start, deleted_chars, 0);
                }
            });
        }

        {
            let ctx_ref = ctx.clone();
            let sync_flag = sync_programmatic_edit.clone();
            let suppress_yank_flag = suppress_yank_invalidation.clone();
            let dec_ref = decorator.clone();
            editor_buffer.connect_changed(move |buf| {
                if sync_flag.get() {
                    return;
                }
                let start = buf.start_iter();
                let end = buf.end_iter();
                let text = buf.text(&start, &end, false).to_string();
                let (cursor_char, sel_len) = buffer_selection_char_range(buf);
                let (
                    theme,
                    is_md,
                    mode,
                    preview_buf,
                    find_replace,
                    refresh_find_ui,
                ) = {
                    let mut guard = ctx_ref.borrow_mut();
                    if !suppress_yank_flag.get() {
                        guard.emacs_editor.invalidate_yank_pop();
                    }
                    let layout = guard.workspace.layout_mut();
                    layout.draft.content_draft = text.clone();
                    layout.editor_cursor_offset = cursor_char;
                    layout.editor_selection_len = sel_len;
                    let refresh_find_ui =
                        layout.find_replace.visible || !layout.find_replace.query.is_empty();
                    if refresh_find_ui {
                        layout.refresh_editor_find_matches(false);
                    }
                    let is_md = guard.is_selected_item_markdown();
                    let mode = guard.workspace.layout().editor_presentation_mode;
                    let find_replace = guard.workspace.layout().find_replace.clone();
                    (
                        guard.workspace.active_theme().clone(),
                        is_md,
                        mode,
                        guard.markdown_preview_buffer.clone(),
                        find_replace,
                        refresh_find_ui,
                    )
                };
                if should_decorate_markdown_editor(is_md, mode) {
                    dec_ref.borrow_mut().decorate_if_safe(buf, &theme, false);
                } else if should_show_split_preview(is_md, mode) {
                    preview_buf.set_text(&text);
                    dec_ref.borrow().decorate_preview(&preview_buf, &theme);
                }
                if find_replace.visible {
                    apply_find_highlights(buf, &find_replace, &theme);
                }
                if refresh_find_ui {
                    AppContext::sync_find_replace_ui(&ctx_ref, false, false);
                }
            });
        }

        {
            let ctx_ref = ctx.clone();
            let sync_flag = sync_programmatic_edit.clone();
            let suppress_yank_flag = suppress_yank_invalidation.clone();
            let dec_ref = decorator.clone();
            editor_buffer.connect_mark_set(move |buf, _iter, mark| {
                if sync_flag.get() {
                    return;
                }
                if matches!(
                    mark.name().as_deref(),
                    Some("insert" | "selection_bound")
                ) {
                    let (cursor_char, sel_len) = buffer_selection_char_range(buf);
                    let (theme, is_md, mode, find_replace) = {
                        let mut guard = ctx_ref.borrow_mut();
                        if !suppress_yank_flag.get() {
                            guard.emacs_editor.invalidate_yank_pop();
                        }
                        let layout = guard.workspace.layout_mut();
                        layout.editor_cursor_offset = cursor_char;
                        layout.editor_selection_len = sel_len;
                        let is_md = guard.is_selected_item_markdown();
                        let mode = guard.workspace.layout().editor_presentation_mode;
                        let find_replace = guard.workspace.layout().find_replace.clone();
                        (guard.workspace.active_theme().clone(), is_md, mode, find_replace)
                    };
                    if mark.name().as_deref() == Some("insert")
                        && should_decorate_markdown_editor(is_md, mode)
                    {
                        dec_ref.borrow_mut().decorate_if_safe(buf, &theme, false);
                        if find_replace.visible {
                            apply_find_highlights(buf, &find_replace, &theme);
                        }
                    }
                }
            });
        }

        {
            let ctx_ref = ctx.clone();
            let dec_ref = decorator.clone();
            im_context.connect_preedit_start(move |_| {
                dec_ref.borrow_mut().set_preedit_active(true);
                ctx_ref
                    .borrow_mut()
                    .key_controller
                    .ime_mut()
                    .on_preedit_start();
            });
        }

        {
            let ctx_ref = ctx.clone();
            let dec_ref = decorator.clone();
            im_context.connect_preedit_changed(move |im| {
                let (text, _attrs, cursor_pos) = im.preedit_string();
                let mut guard = ctx_ref.borrow_mut();
                guard
                    .key_controller
                    .ime_mut()
                    .on_preedit_changed(text.as_str(), cursor_pos.max(0) as usize);
                dec_ref
                    .borrow_mut()
                    .set_preedit_active(guard.key_controller.ime().has_active_preedit());
            });
        }

        {
            let ctx_ref = ctx.clone();
            let dec_ref = decorator.clone();
            im_context.connect_preedit_end(move |_| {
                let (
                    outcome,
                    editor_buffer,
                    im_context,
                    theme,
                    has_preedit,
                    is_md,
                    mode,
                    find_replace,
                ) = {
                    let mut guard = ctx_ref.borrow_mut();
                    let outcome = guard.key_controller.on_ime_preedit_end();
                    guard.update_mode_badge();
                    let is_md = guard.is_selected_item_markdown();
                    (
                        outcome,
                        guard.editor_buffer.clone(),
                        guard.im_context.clone(),
                        guard.workspace.active_theme().clone(),
                        guard.key_controller.ime().has_active_preedit(),
                        is_md,
                        guard.workspace.layout().editor_presentation_mode,
                        guard.workspace.layout().find_replace.clone(),
                    )
                };
                AppContext::apply_ime_actions(&editor_buffer, &im_context, &outcome.ime_actions);
                for inv in &outcome.commands {
                    let _ = AppContext::dispatch_command_invocation(&ctx_ref, inv);
                }
                let mut dec = dec_ref.borrow_mut();
                dec.set_preedit_active(has_preedit);
                if should_decorate_markdown_editor(is_md, mode)
                    && !dec.is_preedit_active()
                    && dec.has_pending_redecorate()
                {
                    dec.decorate_if_safe(&editor_buffer, &theme, true);
                    if find_replace.visible {
                        apply_find_highlights(&editor_buffer, &find_replace, &theme);
                    }
                }
            });
        }

        {
            let ctx_ref = ctx.clone();
            let dec_ref = decorator.clone();
            im_context.connect_commit(move |_, text| {
                let (
                    outcome,
                    editor_buffer,
                    im_context,
                    theme,
                    has_preedit,
                    is_md,
                    mode,
                    find_replace,
                ) = {
                    let mut guard = ctx_ref.borrow_mut();
                    let outcome = guard.key_controller.on_ime_commit(text);
                    guard.update_mode_badge();
                    let is_md = guard.is_selected_item_markdown();
                    (
                        outcome,
                        guard.editor_buffer.clone(),
                        guard.im_context.clone(),
                        guard.workspace.active_theme().clone(),
                        guard.key_controller.ime().has_active_preedit(),
                        is_md,
                        guard.workspace.layout().editor_presentation_mode,
                        guard.workspace.layout().find_replace.clone(),
                    )
                };
                AppContext::apply_ime_actions(&editor_buffer, &im_context, &outcome.ime_actions);
                for inv in &outcome.commands {
                    let _ = AppContext::dispatch_command_invocation(&ctx_ref, inv);
                }
                let mut dec = dec_ref.borrow_mut();
                dec.set_preedit_active(has_preedit);
                if should_decorate_markdown_editor(is_md, mode) && !dec.is_preedit_active() {
                    let force = dec.has_pending_redecorate();
                    dec.decorate_if_safe(&editor_buffer, &theme, force);
                    if find_replace.visible {
                        apply_find_highlights(&editor_buffer, &find_replace, &theme);
                    }
                }
            });
        }

        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.set_im_context(Some(&im_context));
        {
            let ctx_ref = ctx.clone();
            key_ctrl.connect_key_pressed(move |_ctrl, key, _keycode, state| {
                let mods = modifiers_from_gdk(state);
                let keyval = key.into_glib();
                let (outcome, editor_buffer, im_context) = {
                    let mut guard = ctx_ref.borrow_mut();
                    let out = guard.key_controller.handle_gdk_key(keyval, mods);
                    guard.update_mode_badge();
                    (out, guard.editor_buffer.clone(), guard.im_context.clone())
                };
                AppContext::apply_ime_actions(&editor_buffer, &im_context, &outcome.ime_actions);
                let mut any_handled = false;
                for inv in &outcome.commands {
                    if AppContext::dispatch_command_invocation(&ctx_ref, inv) {
                        any_handled = true;
                    }
                }
                if outcome.forward_to_ime
                    || !outcome.consumed
                    || (!outcome.commands.is_empty() && !any_handled)
                {
                    glib::Propagation::Proceed
                } else {
                    glib::Propagation::Stop
                }
            });
        }
        editor_view.add_controller(key_ctrl);

        let window_capture_key_ctrl = gtk4::EventControllerKey::new();
        window_capture_key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        {
            let ctx_ref = ctx.clone();
            window_capture_key_ctrl.connect_key_pressed(move |_ctrl, key, _keycode, state| {
                let (app_locked, has_visible_dialog) = {
                    let guard = ctx_ref.borrow();
                    (
                        guard.workspace.is_app_locked(),
                        guard.window.visible_dialog().is_some(),
                    )
                };
                let mods = modifiers_from_gdk(state);
                let keyval = key.into_glib();
                if let Some(command) =
                    resolve_window_capture_command(app_locked, has_visible_dialog, keyval, mods)
                {
                    AppContext::dispatch_command(&ctx_ref, command);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }
        window.add_controller(window_capture_key_ctrl);

        let window_key_ctrl = gtk4::EventControllerKey::new();
        {
            let ctx_ref = ctx.clone();
            let emacs_pending_prefix = Rc::new(Cell::new(WindowEmacsPrefix::None));
            window_key_ctrl.connect_key_pressed(move |_ctrl, key, _keycode, state| {
                if ctx_ref.borrow().workspace.is_app_locked() {
                    emacs_pending_prefix.set(WindowEmacsPrefix::None);
                    return glib::Propagation::Proceed;
                }
                let mods = modifiers_from_gdk(state);
                let keyval = key.into_glib();
                let Some(ev) = typica_linux_core::translate_gdk_keyval(keyval, mods) else {
                    return glib::Propagation::Proceed;
                };
                let pending_prefix = emacs_pending_prefix.replace(WindowEmacsPrefix::None);
                if pending_prefix == WindowEmacsPrefix::None && !mods.ctrl && !mods.alt && !mods.meta
                {
                    return glib::Propagation::Proceed;
                }
                let (resolution, mode) = {
                    let guard = ctx_ref.borrow();
                    let mode = guard.key_controller.mode();
                    let editor_has_focus = guard.editor_view.has_focus();
                    let entry_has_focus = guard.search_entry.has_focus()
                        || guard.title_entry.has_focus()
                        || guard.find_entry.has_focus()
                        || guard.replace_entry.has_focus();
                    let has_visible_dialog = guard.window.visible_dialog().is_some();
                    let res = resolve_window_shortcut(
                        &guard.key_controller,
                        WindowEmacsContext {
                            app_locked: false,
                            has_visible_dialog,
                            mode,
                            editor_focused: editor_has_focus,
                            entry_focused: entry_has_focus,
                            pending_prefix,
                        },
                        ev,
                        mods,
                    );
                    (res, mode)
                };
                match resolution {
                    WindowKeyResolution::PrefixPending(next_prefix) => {
                        emacs_pending_prefix.set(next_prefix);
                        return glib::Propagation::Stop;
                    }
                    WindowKeyResolution::Dispatch(inv) => {
                        let _ = AppContext::dispatch_command_invocation(&ctx_ref, &inv);
                        return glib::Propagation::Stop;
                    }
                    WindowKeyResolution::Suppressed => {
                        return glib::Propagation::Proceed;
                    }
                    WindowKeyResolution::Proceed => {}
                }
                let is_default_mode = mode == KeymapMode::Default;
                if ev.modifiers.ctrl && !ev.modifiers.alt && !ev.modifiers.meta {
                    if !ev.modifiers.shift {
                        match ev.code {
                            typica_keymap::KeyCode::Char('k')
                            | typica_keymap::KeyCode::Char('K') => {
                                AppContext::dispatch_command(
                                    &ctx_ref,
                                    CommandId::NavCommandPalette,
                                );
                                return glib::Propagation::Stop;
                            }
                            typica_keymap::KeyCode::Char('g')
                            | typica_keymap::KeyCode::Char('G') => {
                                AppContext::open_knowledge_graph(&ctx_ref);
                                return glib::Propagation::Stop;
                            }
                            typica_keymap::KeyCode::Char('f')
                            | typica_keymap::KeyCode::Char('F') => {
                                AppContext::dispatch_command(&ctx_ref, CommandId::EditorFind);
                                return glib::Propagation::Stop;
                            }
                            typica_keymap::KeyCode::Char('1') if is_default_mode => {
                                AppContext::dispatch_command(&ctx_ref, CommandId::NavFocusSidebar);
                                return glib::Propagation::Stop;
                            }
                            typica_keymap::KeyCode::Char('2') if is_default_mode => {
                                AppContext::dispatch_command(&ctx_ref, CommandId::NavFocusList);
                                return glib::Propagation::Stop;
                            }
                            typica_keymap::KeyCode::Char('3') if is_default_mode => {
                                AppContext::dispatch_command(&ctx_ref, CommandId::NavFocusEditor);
                                return glib::Propagation::Stop;
                            }
                            typica_keymap::KeyCode::Char('4') if is_default_mode => {
                                AppContext::dispatch_command(
                                    &ctx_ref,
                                    CommandId::NavFocusInspector,
                                );
                                return glib::Propagation::Stop;
                            }
                            typica_keymap::KeyCode::Char('w')
                            | typica_keymap::KeyCode::Char('W')
                                if is_default_mode =>
                            {
                                AppContext::dispatch_command(&ctx_ref, CommandId::NavCloseTab);
                                return glib::Propagation::Stop;
                            }
                            _ => {}
                        }
                        let editor_focused = {
                            let guard = ctx_ref.borrow();
                            guard.editor_view.has_focus()
                                || guard
                                    .active_find_target()
                                    .is_some_and(|(v, _, _)| v.has_focus())
                        };
                        if is_default_mode && editor_focused {
                            let cmd = match ev.code {
                                typica_keymap::KeyCode::Char('b')
                                | typica_keymap::KeyCode::Char('B') => {
                                    Some(CommandId::EditorToggleBold)
                                }
                                typica_keymap::KeyCode::Char('i')
                                | typica_keymap::KeyCode::Char('I') => {
                                    Some(CommandId::EditorToggleItalic)
                                }
                                typica_keymap::KeyCode::Char('`') => {
                                    Some(CommandId::EditorToggleCode)
                                }
                                typica_keymap::KeyCode::Char('l')
                                | typica_keymap::KeyCode::Char('L') => {
                                    Some(CommandId::EditorInsertLink)
                                }
                                typica_keymap::KeyCode::Char(']') => {
                                    Some(CommandId::EditorIndent)
                                }
                                typica_keymap::KeyCode::Char('[') => {
                                    Some(CommandId::EditorOutdent)
                                }
                                _ => None,
                            };
                            if let Some(command) = cmd {
                                AppContext::dispatch_command(&ctx_ref, command);
                                return glib::Propagation::Stop;
                            }
                        }
                    }
                } else if ev.modifiers.alt
                    && !ev.modifiers.ctrl
                    && !ev.modifiers.meta
                    && !ev.modifiers.shift
                {
                    match ev.code {
                        typica_keymap::KeyCode::Left => {
                            AppContext::dispatch_command(&ctx_ref, CommandId::NavBack);
                            return glib::Propagation::Stop;
                        }
                        typica_keymap::KeyCode::Right => {
                            AppContext::dispatch_command(&ctx_ref, CommandId::NavForward);
                            return glib::Propagation::Stop;
                        }
                        _ => {}
                    }
                }
                glib::Propagation::Proceed
            });
        }
        window.add_controller(window_key_ctrl);

        {
            let ctx_ref = ctx.clone();
            nav_back_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::NavBack);
            });
        }
        {
            let ctx_ref = ctx.clone();
            nav_forward_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::NavForward);
            });
        }
        {
            let ctx_ref = ctx.clone();
            format_bold_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::EditorToggleBold);
            });
        }
        {
            let ctx_ref = ctx.clone();
            format_italic_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::EditorToggleItalic);
            });
        }
        {
            let ctx_ref = ctx.clone();
            format_code_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::EditorToggleCode);
            });
        }
        {
            let ctx_ref = ctx.clone();
            format_link_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::EditorInsertLink);
            });
        }
        {
            let ctx_ref = ctx.clone();
            format_outdent_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::EditorOutdent);
            });
        }
        {
            let ctx_ref = ctx.clone();
            format_indent_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::EditorIndent);
            });
        }

        AppContext::attach_mode_toggle_handler(
            &mode_live_btn,
            EditorPresentationMode::LivePreview,
            &sync_programmatic_edit,
            &ctx,
        );

        AppContext::attach_mode_toggle_handler(
            &mode_source_btn,
            EditorPresentationMode::Source,
            &sync_programmatic_edit,
            &ctx,
        );

        AppContext::attach_mode_toggle_handler(
            &mode_split_btn,
            EditorPresentationMode::Split,
            &sync_programmatic_edit,
            &ctx,
        );

        {
            let ctx_ref = ctx.clone();
            let sync_flag = sync_programmatic_edit.clone();
            find_entry.connect_changed(move |entry| {
                if sync_flag.get() {
                    return;
                }
                let q = entry.text().to_string();
                {
                    let mut guard = ctx_ref.borrow_mut();
                    if guard.workspace.is_app_locked() {
                        return;
                    }
                    guard.sync_cursor_selection_from_active_buffer();
                    guard.workspace.layout_mut().update_editor_find_query(&q);
                }
                AppContext::sync_find_replace_ui(&ctx_ref, true, false);
            });
        }
        {
            let ctx_ref = ctx.clone();
            find_entry.connect_activate(move |_| {
                if ctx_ref.borrow().workspace.is_app_locked() {
                    return;
                }
                let cmd = find_entry_activate_command(
                    ctx_ref
                        .borrow()
                        .workspace
                        .layout()
                        .find_replace
                        .initial_direction,
                );
                AppContext::dispatch_command(&ctx_ref, cmd);
            });
        }
        {
            let ctx_ref = ctx.clone();
            let sync_flag = sync_programmatic_edit.clone();
            find_case_btn.connect_toggled(move |btn| {
                if sync_flag.get() {
                    return;
                }
                let active = btn.is_active();
                {
                    let mut guard = ctx_ref.borrow_mut();
                    if guard.workspace.is_app_locked() {
                        return;
                    }
                    guard.sync_cursor_selection_from_active_buffer();
                    guard
                        .workspace
                        .layout_mut()
                        .set_editor_find_case_sensitive(active);
                }
                AppContext::sync_find_replace_ui(&ctx_ref, true, false);
            });
        }
        {
            let ctx_ref = ctx.clone();
            find_prev_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::EditorFindPrev);
            });
        }
        {
            let ctx_ref = ctx.clone();
            find_next_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::EditorFindNext);
            });
        }
        {
            let ctx_ref = ctx.clone();
            let sync_flag = sync_programmatic_edit.clone();
            find_replace_toggle_btn.connect_toggled(move |btn| {
                if sync_flag.get() {
                    return;
                }
                let active = btn.is_active();
                {
                    let mut guard = ctx_ref.borrow_mut();
                    if guard.workspace.is_app_locked() {
                        return;
                    }
                    guard.workspace.layout_mut().find_replace.replace_visible = active;
                }
                AppContext::sync_find_replace_ui(&ctx_ref, false, false);
            });
        }
        {
            let ctx_ref = ctx.clone();
            find_close_btn.connect_clicked(move |_| {
                ctx_ref
                    .borrow_mut()
                    .workspace
                    .layout_mut()
                    .close_editor_find();
                AppContext::sync_find_replace_ui(&ctx_ref, false, false);
                ctx_ref.borrow().editor_view.grab_focus();
            });
        }
        {
            let ctx_ref = ctx.clone();
            let sync_flag = sync_programmatic_edit.clone();
            replace_entry.connect_changed(move |entry| {
                if sync_flag.get() {
                    return;
                }
                let rep = entry.text().to_string();
                let mut guard = ctx_ref.borrow_mut();
                if !guard.workspace.is_app_locked() {
                    guard.workspace.layout_mut().find_replace.replacement = rep;
                }
            });
        }
        {
            let ctx_ref = ctx.clone();
            replace_entry.connect_activate(move |_| {
                AppContext::trigger_replace_current(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            replace_one_btn.connect_clicked(move |_| {
                AppContext::trigger_replace_current(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            replace_all_btn.connect_clicked(move |_| {
                let edits = {
                    let mut guard = ctx_ref.borrow_mut();
                    guard.sync_cursor_selection_from_active_buffer();
                    if guard.workspace.is_active_item_replaceable().unwrap_or(false) {
                        let count = guard.workspace.layout_mut().replace_all_editor_matches();
                        if count > 0 {
                            guard.workspace.layout_mut().take_last_replace_edits()
                        } else {
                            Vec::new()
                        }
                    } else {
                        Vec::new()
                    }
                };
                if !edits.is_empty() {
                    AppContext::apply_draft_content_to_active_buffer_after_replace(
                        &ctx_ref, &edits,
                    );
                }
            });
        }
        AppContext::attach_find_escape_handler(&find_entry, &ctx);
        AppContext::attach_find_escape_handler(&replace_entry, &ctx);

        {
            let ctx_ref = ctx.clone();
            palette_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::NavCommandPalette);
            });
        }
        {
            let ctx_ref = ctx.clone();
            keymap_approval_approve_btn.connect_clicked(move |_| {
                let mut guard = ctx_ref.borrow_mut();
                match guard.workspace.approve_pending_remote_keymap_overrides() {
                    Ok(Some(approved)) => {
                        guard.reload_keymap_controller();
                        guard.set_info_status(&format!(
                            "Approved remote keymap.overrides (rev {}).",
                            approved.revision
                        ));
                    }
                    Ok(None) => {
                        guard.refresh_keymap_approval_banner();
                    }
                    Err(err) => {
                        guard.set_error_status(&format!(
                            "Could not approve keymap overrides: {err}"
                        ));
                    }
                }
            });
        }
        {
            let ctx_ref = ctx.clone();
            keymap_approval_reject_btn.connect_clicked(move |_| {
                let mut guard = ctx_ref.borrow_mut();
                match guard.workspace.reject_pending_remote_keymap_overrides() {
                    Ok(Some(rejected)) => {
                        guard.reload_keymap_controller();
                        guard.set_info_status(&format!(
                            "Rejected remote keymap.overrides (rev {}); keeping previous overrides.",
                            rejected.revision
                        ));
                    }
                    Ok(None) => {
                        guard.refresh_keymap_approval_banner();
                    }
                    Err(err) => {
                        guard.set_error_status(&format!(
                            "Could not reject keymap overrides: {err}"
                        ));
                    }
                }
            });
        }
        {
            let ctx_ref = ctx.clone();
            theme_btn.connect_clicked(move |_| {
                AppContext::open_theme_studio(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            config_btn.connect_clicked(move |_| {
                AppContext::open_workspace_config_dialog(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            security_btn.connect_clicked(move |_| {
                AppContext::open_security_dialog(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            new_note_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::ItemNew);
            });
        }
        {
            let ctx_ref = ctx.clone();
            save_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::ItemSave);
            });
        }
        {
            let ctx_ref = ctx.clone();
            pin_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::ItemPinToggle);
            });
        }
        {
            let ctx_ref = ctx.clone();
            active_pane_switch_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::EmacsOtherWindow);
            });
        }
        {
            let ctx_ref = ctx.clone();
            active_pane_close_others_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::EmacsDeleteOtherWindows);
            });
        }
        {
            let ctx_ref = ctx.clone();
            secondary_focus_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::EmacsOtherWindow);
            });
        }
        {
            let ctx_ref = ctx.clone();
            secondary_close_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::EmacsDeleteOtherWindows);
            });
        }
        {
            let ctx_ref = ctx.clone();
            let click = gtk4::GestureClick::new();
            click.connect_pressed(move |_, _, _, _| {
                AppContext::dispatch_command(&ctx_ref, CommandId::EmacsOtherWindow);
            });
            secondary_preview_view.add_controller(click);
        }
        {
            let ctx_ref = ctx.clone();
            share_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::ItemShare);
            });
        }
        {
            let ctx_ref = ctx.clone();
            export_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::ItemExport);
            });
        }
        {
            let ctx_ref = ctx.clone();
            graph_btn.connect_clicked(move |_| {
                AppContext::open_knowledge_graph(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            ai_refresh_btn.connect_clicked(move |_| {
                AppContext::trigger_ai_status_refresh(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            ai_reindex_btn.connect_clicked(move |_| {
                AppContext::trigger_ai_reindex(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            ai_policy_btn.connect_clicked(move |_| {
                AppContext::open_workspace_config_dialog(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            watch_btn.connect_clicked(move |_| {
                AppContext::trigger_watch_sync(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            inspector_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::NavToggleInspector);
            });
        }
        {
            let ctx_ref = ctx.clone();
            manage_folders_btn.connect_clicked(move |_| {
                AppContext::open_folder_manager_dialog(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            manage_tags_btn.connect_clicked(move |_| {
                AppContext::open_tag_manager_dialog(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            trash_back_btn.connect_clicked(move |_| {
                {
                    let mut guard = ctx_ref.borrow_mut();
                    let _ = guard.workspace.select_folder(None);
                    guard.refresh_item_list(None);
                }
                if ctx_ref.borrow().should_rerun_active_search() {
                    AppContext::trigger_search(&ctx_ref);
                }
            });
        }
        {
            let ctx_ref = ctx.clone();
            item_move_folder_btn.connect_clicked(move |_| {
                AppContext::move_selected_item_to_folder(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            let entry_ref = item_tags_entry.clone();
            item_tags_save_btn.connect_clicked(move |_| {
                let tags = parse_comma_separated_tags(&entry_ref.text());
                AppContext::save_selected_item_tags(&ctx_ref, tags);
            });
        }
        {
            let ctx_ref = ctx.clone();
            item_tag_add_btn.connect_clicked(move |_| {
                AppContext::add_existing_tag_to_selected_item(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            item_manage_tags_btn.connect_clicked(move |_| {
                AppContext::open_tag_manager_dialog(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            item_pin_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::ItemPinToggle);
            });
        }
        {
            let ctx_ref = ctx.clone();
            item_soft_delete_btn.connect_clicked(move |_| {
                AppContext::soft_delete_selected_item(&ctx_ref);
            });
        }
        {
            let ctx_ref = ctx.clone();
            trash_restore_btn.connect_clicked(move |_| {
                let item_id = ctx_ref
                    .borrow()
                    .workspace
                    .layout()
                    .draft
                    .selected_item_id
                    .clone();
                if let Some(id) = item_id {
                    AppContext::restore_item_from_trash(&ctx_ref, &id);
                }
            });
        }
        {
            let ctx_ref = ctx.clone();
            trash_purge_btn.connect_clicked(move |_| {
                let item_id = ctx_ref
                    .borrow()
                    .workspace
                    .layout()
                    .draft
                    .selected_item_id
                    .clone();
                if let Some(id) = item_id {
                    AppContext::purge_item_permanently(&ctx_ref, &id);
                }
            });
        }
        let medium_bp = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            959.0,
            adw::LengthUnit::Px,
        ));
        let compact_bp = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            599.0,
            adw::LengthUnit::Px,
        ));
        window.add_breakpoint(medium_bp.clone());
        window.add_breakpoint(compact_bp.clone());
        {
            let ctx_ref = ctx.clone();
            let medium_bp_ref = medium_bp;
            let compact_bp_ref = compact_bp;
            window.connect_current_breakpoint_notify(move |win| {
                let allocated = win.width();
                let width = match win.current_breakpoint() {
                    Some(bp) if bp == compact_bp_ref => {
                        if (1..600).contains(&allocated) {
                            allocated
                        } else {
                            599
                        }
                    }
                    Some(bp) if bp == medium_bp_ref => {
                        if (600..960).contains(&allocated) {
                            allocated
                        } else {
                            959
                        }
                    }
                    _ => {
                        if allocated >= 960 {
                            allocated
                        } else {
                            win.default_width().max(960)
                        }
                    }
                };
                ctx_ref.borrow_mut().apply_adaptive_layout(width);
            });
        }
        {
            let ctx_ref = ctx.clone();
            window.connect_default_width_notify(move |win| {
                let width = if win.width() > 0 {
                    win.width()
                } else {
                    win.default_width()
                };
                ctx_ref.borrow_mut().apply_adaptive_layout(width);
            });
        }

        window.present();
    });

    app
}

#[cfg(test)]
mod tests {
    use super::*;
    use typica_linux_core::AiIndexStatusResponse;

    #[test]
    fn search_hit_badge_and_snippet_helpers_format_cleanly() {
        let hit = WorkspaceSearchHit {
            item_id: "i1".to_string(),
            title: "Alpha".to_string(),
            kind: ItemKind::Markdown,
            mime_type: "text/markdown".to_string(),
            folder_id: None,
            snippet: "  hello\n   world   from   search  ".to_string(),
            score: 0.9,
            fts_rank: Some(1),
            vector_rank: Some(3),
            vector_score: Some(0.88),
            tags: Vec::new(),
            created_at: 0,
            updated_at: 0,
            is_vault: false,
            is_remote: true,
        };
        assert_eq!(format_search_hit_badges(&hit), "F#1 · V#3 · Remote");
        assert_eq!(truncate_snippet(&hit.snippet, 18), "hello world from …");
    }

    #[test]
    fn ai_status_and_detail_formatters_isolate_vault_and_show_messages() {
        let mut st = AiIndexState::default();
        st.is_vault_blocked = true;
        assert_eq!(format_ai_status_label(&st, true), "Vault Isolated");
        let (detail, is_err) = format_ai_detail(&st, true);
        assert!(!is_err);
        assert!(detail.expect("vault detail").contains("e2ee_v1"));

        st.is_vault_blocked = false;
        st.status = Some(AiIndexStatusResponse {
            item_id: "i1".to_string(),
            ai_index_status: AiIndexStatus::Indexed,
            ai_enabled: true,
            policy_reason: None,
            revision: 1,
            updated_at: 100,
        });
        assert_eq!(format_ai_status_label(&st, true), "Indexed");

        st.is_reindexing = true;
        assert_eq!(format_ai_status_label(&st, true), "Reindexing...");
        st.error_message = Some("Server timeout".to_string());
        let (err_msg, err_flag) = format_ai_detail(&st, true);
        assert!(err_flag);
        assert_eq!(err_msg.as_deref(), Some("Server timeout"));
    }

    #[test]
    fn global_ai_policy_banner_and_reindex_gating_preserve_vault_exclusion() {
        let disabled_policy = AiGlobalPolicy {
            key: typica_linux_core::AI_GLOBAL_ENABLED_KEY.to_string(),
            enabled: false,
            configured: true,
            revision: Some(2),
            updated_at: Some(200),
        };
        let enabled_policy = AiGlobalPolicy::from_config_entry(None);

        assert_eq!(
            format_ai_global_policy_banner(true, &disabled_policy, true),
            None
        );
        let online_banner = format_ai_global_policy_banner(false, &disabled_policy, false)
            .expect("disabled banner");
        assert!(online_banner.contains("ai.global_enabled = false"));
        assert!(!online_banner.contains("cached offline"));

        let offline_banner = format_ai_global_policy_banner(false, &disabled_policy, true)
            .expect("offline disabled banner");
        assert!(offline_banner.contains("ai.global_enabled = false"));
        assert!(offline_banner.contains("cached offline"));

        assert_eq!(
            format_ai_global_policy_banner(false, &enabled_policy, false),
            None
        );

        let mut ai_state = AiIndexState::default();
        assert!(!can_trigger_ai_reindex(
            &ai_state,
            &disabled_policy,
            true,
            false
        ));
        assert!(can_refresh_ai_status(&ai_state, true, false));
        assert!(can_trigger_ai_reindex(
            &ai_state,
            &enabled_policy,
            true,
            false
        ));

        ai_state.is_vault_blocked = true;
        assert!(!can_trigger_ai_reindex(
            &ai_state,
            &enabled_policy,
            true,
            false
        ));
        assert!(!can_refresh_ai_status(&ai_state, true, false));
    }

    #[test]
    fn revision_inspector_formatters_and_vault_locked_notice_behave_cleanly() {
        let rev = ItemRevision {
            id: "r1".to_string(),
            item_id: "i1".to_string(),
            revision: 3,
            kind: Some(ItemKind::Markdown),
            mime_type: Some("text/markdown".to_string()),
            title: "  Design Notes  ".to_string(),
            content_inline: Some("body".to_string()),
            blob_sha256: None,
            metadata: serde_json::json!({}),
            encryption_mode: EncryptionMode::None,
            encryption_meta: None,
            actor: "owner".to_string(),
            created_at: 0,
        };
        assert_eq!(format_revision_timestamp(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(
            format_revision_timestamp(1_700_000_000_000),
            "2023-11-14 22:13:20 UTC"
        );
        assert_eq!(
            format_revision_row_header(&rev, true),
            "Rev 3 (Current) · owner"
        );
        assert_eq!(format_revision_row_header(&rev, false), "Rev 3 · owner");
        assert_eq!(format_revision_row_title(&rev), "Design Notes");

        let mut blank_title_rev = rev.clone();
        blank_title_rev.title = "   ".to_string();
        blank_title_rev.actor = "".to_string();
        assert_eq!(format_revision_row_title(&blank_title_rev), "Untitled");
        assert_eq!(
            format_revision_row_header(&blank_title_rev, false),
            "Rev 3 · owner"
        );

        let locked_notice = format_revisions_notice(true, 0).expect("locked notice");
        assert!(locked_notice.contains("e2ee_v1"));
        assert!(locked_notice.contains("Unlock"));
        assert_eq!(
            format_revisions_notice(false, 0),
            Some("No revision history yet.")
        );
        assert_eq!(format_revisions_notice(false, 2), None);
    }

    #[test]
    fn keymap_approval_banner_text_formats_revision_and_commands() {
        let pending = PendingRemoteKeymapOverrides {
            value_json: "{}".to_string(),
            revision: 7,
            updated_at: 100,
            payload_digest: "deadbeef".to_string(),
            sensitive_commands: vec!["item.delete".to_string(), "app.lock_vault".to_string()],
        };
        let text = format_keymap_approval_banner_text(&pending);
        assert!(text.contains("rev 7"));
        assert!(text.contains("item.delete, app.lock_vault"));
    }

    #[test]
    fn write_export_atomically_creates_and_replaces_without_leftover_temp_files() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "typica-linux-app-export-test-{}-{nanos}",
            std::process::id()
        ));
        let dest = dir.join("nested").join("note.md");
        write_export_atomically(&dest, b"first payload").expect("first write");
        assert_eq!(fs::read(&dest).expect("read first"), b"first payload");

        write_export_atomically(&dest, b"second payload").expect("overwrite");
        assert_eq!(fs::read(&dest).expect("read second"), b"second payload");

        let entries: Vec<String> = fs::read_dir(dest.parent().expect("parent"))
            .expect("read_dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(entries, vec!["note.md".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_export_atomically_handles_243_byte_cjk_filename() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "typica-linux-app-export-cjk-test-{}-{nanos}",
            std::process::id()
        ));
        let filename = format!("{}.md", "测".repeat(80));
        assert_eq!(filename.len(), 243);
        let dest = dir.join(&filename);

        write_export_atomically(&dest, b"cjk export payload").expect("cjk write");
        assert_eq!(fs::read(&dest).expect("read cjk"), b"cjk export payload");

        let entries: Vec<String> = fs::read_dir(&dir)
            .expect("read_dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(entries, vec![filename]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn write_export_atomically_sets_0o600_and_preserves_existing_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "typica-linux-app-export-perm-test-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create test dir");

        let fresh_dest = dir.join("fresh.md");
        write_export_atomically(&fresh_dest, b"secret").expect("fresh write");
        let fresh_mode = fs::metadata(&fresh_dest)
            .expect("fresh metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(fresh_mode, 0o600);

        let restricted_dest = dir.join("restricted.md");
        fs::write(&restricted_dest, b"old secret").expect("seed restricted");
        fs::set_permissions(&restricted_dest, fs::Permissions::from_mode(0o600))
            .expect("set 0o600");
        write_export_atomically(&restricted_dest, b"new secret").expect("overwrite 0o600");
        assert_eq!(
            fs::read(&restricted_dest).expect("read restricted"),
            b"new secret"
        );
        let restricted_mode = fs::metadata(&restricted_dest)
            .expect("restricted metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(restricted_mode, 0o600);

        let shared_dest = dir.join("shared.md");
        fs::write(&shared_dest, b"old shared").expect("seed shared");
        fs::set_permissions(&shared_dest, fs::Permissions::from_mode(0o644)).expect("set 0o644");
        write_export_atomically(&shared_dest, b"new shared").expect("overwrite 0o644");
        let shared_mode = fs::metadata(&shared_dest)
            .expect("shared metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(shared_mode, 0o644);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_format_labels_match_spec_order() {
        let labels: Vec<&str> = ExportFormat::all()
            .iter()
            .map(|f| f.display_title())
            .collect();
        assert_eq!(labels, vec!["Markdown", "Original File", "JSON"]);
    }

    #[test]
    fn editor_presentation_and_find_replace_ui_helpers_enforce_guards() {
        assert!(should_decorate_markdown_editor(
            true,
            EditorPresentationMode::LivePreview
        ));
        assert!(!should_decorate_markdown_editor(
            true,
            EditorPresentationMode::Source
        ));
        assert!(!should_decorate_markdown_editor(
            true,
            EditorPresentationMode::Split
        ));
        assert!(!should_decorate_markdown_editor(
            false,
            EditorPresentationMode::LivePreview
        ));

        assert!(should_show_split_preview(
            true,
            EditorPresentationMode::Split
        ));
        assert!(!should_show_split_preview(
            true,
            EditorPresentationMode::LivePreview
        ));
        assert!(!should_show_split_preview(
            false,
            EditorPresentationMode::Split
        ));

        assert!(editor_uses_monospace(true, EditorPresentationMode::Source));
        assert!(editor_uses_monospace(true, EditorPresentationMode::Split));
        assert!(!editor_uses_monospace(
            true,
            EditorPresentationMode::LivePreview
        ));
        assert!(!editor_uses_monospace(
            false,
            EditorPresentationMode::Source
        ));

        let mut find = EditorFindReplaceState::default();
        assert_eq!(format_find_match_badge(&find), "0");
        find.query = "你好".to_string();
        assert_eq!(format_find_match_badge(&find), "0/0");
        find.active_match_index = Some(1);
        find.matches = vec![
            typica_linux_core::EditorMatchRange {
                utf8_start: 0,
                utf8_end: 6,
                char_start: 0,
                char_end: 2,
            },
            typica_linux_core::EditorMatchRange {
                utf8_start: 7,
                utf8_end: 13,
                char_start: 3,
                char_end: 5,
            },
        ];
        assert_eq!(format_find_match_badge(&find), "2/2");

        assert!(can_replace_in_editor(true, false, false, 1));
        assert!(!can_replace_in_editor(false, false, false, 1));
        assert!(!can_replace_in_editor(true, true, false, 1));
        assert!(!can_replace_in_editor(true, false, true, 1));
        assert!(!can_replace_in_editor(true, false, false, 0));

        assert!(should_reveal_source_for_find(true, false, false));
        assert!(should_reveal_source_for_find(false, true, true));
        assert!(!should_reveal_source_for_find(false, true, false));
        assert!(!should_reveal_source_for_find(false, false, true));

        assert!(should_select_active_find_match(true, true));
        assert!(!should_select_active_find_match(false, true));
        assert!(!should_select_active_find_match(true, false));
    }

    #[test]
    fn format_bar_nav_tabs_and_pane_focus_helpers_enforce_guards() {
        assert!(should_show_markdown_format_bar(
            false, true, false, false, true
        ));
        assert!(!should_show_markdown_format_bar(
            true, true, false, false, true
        ));
        assert!(!should_show_markdown_format_bar(
            false, false, false, false, true
        ));
        assert!(!should_show_markdown_format_bar(
            false, true, true, false, true
        ));
        assert!(!should_show_markdown_format_bar(
            false, true, false, true, true
        ));
        assert!(!should_show_markdown_format_bar(
            false, true, false, false, false
        ));

        assert!(!should_show_nav_tabs_bar(false, 0, false, false));
        assert!(should_show_nav_tabs_bar(false, 1, false, false));
        assert!(should_show_nav_tabs_bar(false, 0, true, false));
        assert!(!should_show_nav_tabs_bar(true, 2, true, true));

        assert_eq!(format_tab_button_title("   "), "Untitled");
        assert_eq!(format_tab_button_title("Short Note"), "Short Note");
        assert_eq!(
            format_tab_button_title("A Very Long Markdown Note Title For Tabs"),
            "A Very Long Markdown No…"
        );

        assert_eq!(
            pane_focus_split_visibility(FocusPane::Sidebar),
            (false, false)
        );
        assert_eq!(pane_focus_split_visibility(FocusPane::List), (true, false));
        assert_eq!(pane_focus_split_visibility(FocusPane::Editor), (true, true));
        assert_eq!(
            pane_focus_split_visibility(FocusPane::Inspector),
            (true, true)
        );

        assert!(!should_sync_editor_after_tab_change(
            Some("tab-a"),
            Some("tab-a")
        ));
        assert!(!should_sync_editor_after_tab_change(None, None));
        assert!(should_sync_editor_after_tab_change(
            Some("tab-a"),
            Some("tab-b")
        ));
        assert!(should_sync_editor_after_tab_change(Some("tab-a"), None));
        assert!(should_sync_editor_after_tab_change(None, Some("tab-b")));

        let ctrl = KeyModifiers {
            ctrl: true,
            ..Default::default()
        };
        let ctrl_shift = KeyModifiers {
            ctrl: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            resolve_window_capture_command(false, false, 0xff09, ctrl),
            Some(CommandId::NavNextTab)
        );
        assert_eq!(
            resolve_window_capture_command(false, false, 0xff09, ctrl_shift),
            Some(CommandId::NavPrevTab)
        );
        assert_eq!(
            resolve_window_capture_command(false, false, 0xfe20, ctrl),
            Some(CommandId::NavPrevTab)
        );
        assert_eq!(
            resolve_window_capture_command(true, false, 0xff09, ctrl),
            None
        );
        assert_eq!(
            resolve_window_capture_command(false, true, 0xff09, ctrl),
            None
        );
        assert_eq!(
            resolve_window_capture_command(false, false, 0x006b, ctrl),
            None
        );

        assert!(should_focus_find_entry_on_isearch(false, false, true));
        assert!(should_focus_find_entry_on_isearch(false, true, true));
        assert!(should_focus_find_entry_on_isearch(true, false, true));
        assert!(!should_focus_find_entry_on_isearch(true, true, true));
        assert!(!should_focus_find_entry_on_isearch(false, false, false));

        assert!(should_focus_find_entry_for_command(
            CommandId::VimSearchForward,
            true,
            true,
            true
        ));
        assert!(should_focus_find_entry_for_command(
            CommandId::VimSearchBackward,
            true,
            true,
            true
        ));
        assert!(!should_focus_find_entry_for_command(
            CommandId::VimSearchForward,
            false,
            false,
            false
        ));
        assert!(!should_focus_find_entry_for_command(
            CommandId::EmacsIsearchForward,
            true,
            true,
            true
        ));
        assert_eq!(
            find_entry_activate_command(VimSearchDirection::Forward),
            CommandId::EditorFindNext
        );
        assert_eq!(
            find_entry_activate_command(VimSearchDirection::Backward),
            CommandId::EditorFindPrev
        );

        let alt = KeyModifiers {
            alt: true,
            ..Default::default()
        };
        let base_emacs = WindowEmacsContext {
            app_locked: false,
            has_visible_dialog: false,
            mode: KeymapMode::Emacs,
            editor_focused: false,
            entry_focused: false,
            pending_prefix: WindowEmacsPrefix::None,
        };
        assert_eq!(
            resolve_window_emacs_command(
                WindowEmacsContext {
                    entry_focused: true,
                    ..base_emacs
                },
                typica_keymap::KeyCode::Char('x'),
                alt,
            ),
            WindowEmacsResolution::Dispatch(CommandId::EmacsExecuteExtendedCommand)
        );
        assert_eq!(
            resolve_window_emacs_command(base_emacs, typica_keymap::KeyCode::Char('x'), ctrl),
            WindowEmacsResolution::PrefixPending(WindowEmacsPrefix::CtrlX)
        );
        assert_eq!(
            resolve_window_emacs_command(base_emacs, typica_keymap::KeyCode::Char('c'), ctrl),
            WindowEmacsResolution::PrefixPending(WindowEmacsPrefix::CtrlC)
        );
        assert_eq!(
            resolve_window_emacs_command(
                WindowEmacsContext {
                    entry_focused: true,
                    ..base_emacs
                },
                typica_keymap::KeyCode::Char('x'),
                ctrl,
            ),
            WindowEmacsResolution::None
        );
        assert_eq!(
            resolve_window_emacs_command(
                WindowEmacsContext {
                    entry_focused: true,
                    ..base_emacs
                },
                typica_keymap::KeyCode::Char('c'),
                ctrl,
            ),
            WindowEmacsResolution::None
        );
        assert_eq!(
            resolve_window_emacs_command(
                WindowEmacsContext {
                    pending_prefix: WindowEmacsPrefix::CtrlX,
                    ..base_emacs
                },
                typica_keymap::KeyCode::Char('f'),
                ctrl,
            ),
            WindowEmacsResolution::Dispatch(CommandId::EmacsFindFile)
        );
        assert_eq!(
            resolve_window_emacs_command(
                WindowEmacsContext {
                    pending_prefix: WindowEmacsPrefix::CtrlX,
                    ..base_emacs
                },
                typica_keymap::KeyCode::Char('s'),
                ctrl,
            ),
            WindowEmacsResolution::Dispatch(CommandId::EmacsSaveBuffer)
        );
        assert_eq!(
            resolve_window_emacs_command(
                WindowEmacsContext {
                    pending_prefix: WindowEmacsPrefix::CtrlC,
                    ..base_emacs
                },
                typica_keymap::KeyCode::Char('s'),
                KeyModifiers::default(),
            ),
            WindowEmacsResolution::Dispatch(CommandId::NavSearch)
        );
        assert_eq!(
            resolve_window_emacs_command(
                WindowEmacsContext {
                    pending_prefix: WindowEmacsPrefix::CtrlC,
                    ..base_emacs
                },
                typica_keymap::KeyCode::Char('s'),
                ctrl,
            ),
            WindowEmacsResolution::Dispatch(CommandId::NavSearch)
        );
        assert_eq!(
            resolve_window_emacs_command(
                WindowEmacsContext {
                    app_locked: true,
                    ..base_emacs
                },
                typica_keymap::KeyCode::Char('x'),
                alt,
            ),
            WindowEmacsResolution::None
        );
        assert_eq!(
            resolve_window_emacs_command(
                WindowEmacsContext {
                    has_visible_dialog: true,
                    pending_prefix: WindowEmacsPrefix::CtrlX,
                    ..base_emacs
                },
                typica_keymap::KeyCode::Char('f'),
                ctrl,
            ),
            WindowEmacsResolution::None
        );
        assert_eq!(
            resolve_window_emacs_command(
                WindowEmacsContext {
                    mode: KeymapMode::Vim,
                    ..base_emacs
                },
                typica_keymap::KeyCode::Char('x'),
                alt,
            ),
            WindowEmacsResolution::None
        );

        let meta_shift = KeyModifiers {
            meta: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            resolve_window_nav_search_command(
                false,
                false,
                KeymapMode::Default,
                typica_keymap::KeyCode::Char('F'),
                ctrl_shift,
            ),
            Some(CommandId::NavSearch)
        );
        assert_eq!(
            resolve_window_nav_search_command(
                false,
                false,
                KeymapMode::Emacs,
                typica_keymap::KeyCode::Char('f'),
                ctrl_shift,
            ),
            Some(CommandId::NavSearch)
        );
        assert_eq!(
            resolve_window_nav_search_command(
                false,
                false,
                KeymapMode::Default,
                typica_keymap::KeyCode::Char('F'),
                meta_shift,
            ),
            Some(CommandId::NavSearch)
        );
        assert_eq!(
            resolve_window_nav_search_command(
                false,
                false,
                KeymapMode::Emacs,
                typica_keymap::KeyCode::Char('F'),
                meta_shift,
            ),
            None
        );
        assert_eq!(
            resolve_window_nav_search_command(
                false,
                false,
                KeymapMode::Default,
                typica_keymap::KeyCode::Char('f'),
                ctrl,
            ),
            None
        );
        assert_eq!(
            resolve_window_nav_search_command(
                true,
                false,
                KeymapMode::Default,
                typica_keymap::KeyCode::Char('F'),
                ctrl_shift,
            ),
            None
        );
        assert_eq!(
            resolve_window_nav_search_command(
                false,
                true,
                KeymapMode::Default,
                typica_keymap::KeyCode::Char('F'),
                ctrl_shift,
            ),
            None
        );

        assert_eq!(
            resolve_window_emacs_isearch_command(
                false,
                false,
                KeymapMode::Emacs,
                false,
                typica_keymap::KeyCode::Char('s'),
                ctrl,
            ),
            Some(CommandId::EmacsIsearchForward)
        );
        assert_eq!(
            resolve_window_emacs_isearch_command(
                false,
                false,
                KeymapMode::Emacs,
                false,
                typica_keymap::KeyCode::Char('r'),
                ctrl,
            ),
            Some(CommandId::EmacsIsearchBackward)
        );
        assert_eq!(
            resolve_window_emacs_isearch_command(
                false,
                false,
                KeymapMode::Emacs,
                true,
                typica_keymap::KeyCode::Char('s'),
                ctrl,
            ),
            None
        );
        assert_eq!(
            resolve_window_emacs_isearch_command(
                false,
                false,
                KeymapMode::Default,
                false,
                typica_keymap::KeyCode::Char('s'),
                ctrl,
            ),
            None
        );
        assert_eq!(
            resolve_window_emacs_isearch_command(
                true,
                false,
                KeymapMode::Emacs,
                false,
                typica_keymap::KeyCode::Char('s'),
                ctrl,
            ),
            None
        );
        assert_eq!(
            resolve_window_emacs_isearch_command(
                false,
                true,
                KeymapMode::Emacs,
                false,
                typica_keymap::KeyCode::Char('r'),
                ctrl,
            ),
            None
        );

        let switcher = Arc::new(typica_linux_core::InMemoryImeSwitcher::ascii_only(
            "keyboard-us",
        ));
        let mut default_kc =
            LinuxKeymapController::new(KeymapMode::Default, ImeCoordinator::new(switcher.clone()));
        let meta_shift_ev = KeyEvent::new(typica_keymap::KeyCode::Char('F'), meta_shift.into());
        let ctrl_shift_ev = KeyEvent::new(typica_keymap::KeyCode::Char('F'), ctrl_shift.into());
        let default_ctx_editor = WindowEmacsContext {
            app_locked: false,
            has_visible_dialog: false,
            mode: KeymapMode::Default,
            editor_focused: true,
            entry_focused: false,
            pending_prefix: WindowEmacsPrefix::None,
        };
        let default_ctx_non_editor = WindowEmacsContext {
            editor_focused: false,
            ..default_ctx_editor
        };

        assert_eq!(
            resolve_window_shortcut(
                &default_kc,
                default_ctx_non_editor,
                meta_shift_ev,
                meta_shift
            ),
            WindowKeyResolution::Dispatch(CommandInvocation::simple(CommandId::NavSearch))
        );
        assert_eq!(
            resolve_window_shortcut(
                &default_kc,
                default_ctx_non_editor,
                ctrl_shift_ev,
                ctrl_shift
            ),
            WindowKeyResolution::Dispatch(CommandInvocation::simple(CommandId::NavSearch))
        );
        assert_eq!(
            resolve_window_shortcut(&default_kc, default_ctx_editor, ctrl_shift_ev, ctrl_shift),
            WindowKeyResolution::Dispatch(CommandInvocation::simple(CommandId::NavSearch))
        );

        default_kc
            .set_overrides_json(
                r#"{"version":1,"imeAutoSwitch":true,"disabled":[{"keys":"Cmd+Shift+F"}],"global":[],"presets":{}}"#,
            )
            .expect("set disabled Cmd+Shift+F");
        let editor_pass_through = default_kc.handle_key(meta_shift_ev);
        assert!(!editor_pass_through.consumed);
        assert!(editor_pass_through.commands.is_empty());
        assert_eq!(
            resolve_window_shortcut(&default_kc, default_ctx_editor, meta_shift_ev, meta_shift),
            WindowKeyResolution::Suppressed
        );
        assert_eq!(
            resolve_window_shortcut(
                &default_kc,
                default_ctx_non_editor,
                meta_shift_ev,
                meta_shift
            ),
            WindowKeyResolution::Suppressed
        );
        assert_eq!(
            resolve_window_shortcut(&default_kc, default_ctx_editor, ctrl_shift_ev, ctrl_shift),
            WindowKeyResolution::Dispatch(CommandInvocation::simple(CommandId::NavSearch))
        );

        default_kc
            .set_overrides_json(
                r#"{"version":1,"imeAutoSwitch":true,"disabled":[{"keys":"Cmd+Shift+F","when":"editor"}],"global":[],"presets":{}}"#,
            )
            .expect("set editor-scoped disabled Cmd+Shift+F");
        assert_eq!(
            resolve_window_shortcut(&default_kc, default_ctx_editor, meta_shift_ev, meta_shift),
            WindowKeyResolution::Suppressed
        );
        assert_eq!(
            resolve_window_shortcut(
                &default_kc,
                default_ctx_non_editor,
                meta_shift_ev,
                meta_shift
            ),
            WindowKeyResolution::Dispatch(CommandInvocation::simple(CommandId::NavSearch))
        );

        default_kc
            .set_overrides_json(
                r#"{"version":1,"imeAutoSwitch":true,"disabled":[{"keys":"Ctrl+Shift+F"}],"global":[{"keys":"Alt+s","command":"nav.search"}],"presets":{"default":{"bindings":[{"keys":"Cmd+Shift+F","command":"nav.quick_open"}]}}}"#,
            )
            .expect("set mixed overrides");
        assert_eq!(
            resolve_window_shortcut(&default_kc, default_ctx_editor, ctrl_shift_ev, ctrl_shift),
            WindowKeyResolution::Suppressed
        );
        assert_eq!(
            resolve_window_shortcut(
                &default_kc,
                default_ctx_non_editor,
                ctrl_shift_ev,
                ctrl_shift
            ),
            WindowKeyResolution::Suppressed
        );
        assert_eq!(
            resolve_window_shortcut(&default_kc, default_ctx_editor, meta_shift_ev, meta_shift),
            WindowKeyResolution::Suppressed
        );
        assert_eq!(
            resolve_window_shortcut(
                &default_kc,
                default_ctx_non_editor,
                meta_shift_ev,
                meta_shift
            ),
            WindowKeyResolution::Dispatch(CommandInvocation::simple(CommandId::NavQuickOpen))
        );
        let alt_s_ev = KeyEvent::new(typica_keymap::KeyCode::Char('s'), alt.into());
        assert_eq!(
            resolve_window_shortcut(&default_kc, default_ctx_non_editor, alt_s_ev, alt),
            WindowKeyResolution::Dispatch(CommandInvocation::simple(CommandId::NavSearch))
        );

        let mut emacs_kc =
            LinuxKeymapController::new(KeymapMode::Emacs, ImeCoordinator::new(switcher));
        let ctrl_c_ev = KeyEvent::ctrl('c');
        let plain_s_ev = KeyEvent::char('s');
        let plain = KeyModifiers::default();
        assert_eq!(
            resolve_window_shortcut(&emacs_kc, base_emacs, ctrl_c_ev, ctrl),
            WindowKeyResolution::PrefixPending(WindowEmacsPrefix::CtrlC)
        );
        assert_eq!(
            resolve_window_shortcut(
                &emacs_kc,
                WindowEmacsContext {
                    pending_prefix: WindowEmacsPrefix::CtrlC,
                    ..base_emacs
                },
                plain_s_ev,
                plain,
            ),
            WindowKeyResolution::Dispatch(CommandInvocation::simple(CommandId::NavSearch))
        );

        emacs_kc
            .set_overrides_json(
                r#"{"version":1,"imeAutoSwitch":true,"disabled":[{"keys":"C-c s","when":"emacs"}],"global":[],"presets":{}}"#,
            )
            .expect("set disabled C-c s");
        assert_eq!(
            resolve_window_shortcut(&emacs_kc, base_emacs, ctrl_c_ev, ctrl),
            WindowKeyResolution::PrefixPending(WindowEmacsPrefix::CtrlC)
        );
        assert_eq!(
            resolve_window_shortcut(
                &emacs_kc,
                WindowEmacsContext {
                    pending_prefix: WindowEmacsPrefix::CtrlC,
                    ..base_emacs
                },
                plain_s_ev,
                plain,
            ),
            WindowKeyResolution::Suppressed
        );
    }

    #[test]
    fn pin_and_split_pane_ui_helpers_format_and_enforce_guards() {
        assert_eq!(format_pin_button_label(false), "Pin");
        assert_eq!(format_pin_button_label(true), "Unpin");

        assert_eq!(format_active_pane_header(0), "Active · Pane 1");
        assert_eq!(format_active_pane_header(1), "Active · Pane 2");

        assert!(!should_show_secondary_split_pane(
            true,
            SplitOrientation::Horizontal
        ));
        assert!(!should_show_secondary_split_pane(
            false,
            SplitOrientation::None
        ));
        assert!(should_show_secondary_split_pane(
            false,
            SplitOrientation::Horizontal
        ));
        assert!(should_show_secondary_split_pane(
            false,
            SplitOrientation::Vertical
        ));

        assert!(split_pane_child_order_active_first(0));
        assert!(!split_pane_child_order_active_first(1));

        assert_eq!(
            format_secondary_pane_header(0, Some("Alpha"), false, true),
            ("Pane 2", "Alpha".to_string())
        );
        assert_eq!(
            format_secondary_pane_header(1, Some("Secret"), true, true),
            ("Pane 1", "[Encrypted]".to_string())
        );
        assert_eq!(
            format_secondary_pane_header(0, None, false, false),
            ("Pane 2", "No Item Selected".to_string())
        );

        assert_eq!(
            format_secondary_pane_body(None),
            ("Select an item to view in this pane.".to_string(), false)
        );
    }

    #[test]
    fn split_command_ui_refresh_updates_saved_item_ui_when_active_item_unchanged() {
        assert!(!did_command_commit_dirty_draft(
            false,
            Some(1),
            false,
            Some(1)
        ));
        assert!(!did_command_commit_dirty_draft(
            true,
            Some(1),
            true,
            Some(1)
        ));
        assert!(did_command_commit_dirty_draft(
            true,
            Some(1),
            false,
            Some(2)
        ));
        assert!(did_command_commit_dirty_draft(
            true,
            Some(1),
            false,
            Some(1)
        ));
        assert!(did_command_commit_dirty_draft(true, Some(1), true, Some(2)));

        let dirty_before = SplitCommandSnapshot {
            selected_item_id: Some("item-a".to_string()),
            is_dirty: true,
            base_revision: Some(1),
            active_split_pane: 0,
            split_orientation: SplitOrientation::None,
        };
        let saved_same_item_split = SplitCommandSnapshot {
            selected_item_id: Some("item-a".to_string()),
            is_dirty: false,
            base_revision: Some(2),
            active_split_pane: 0,
            split_orientation: SplitOrientation::Vertical,
        };
        assert_eq!(
            plan_split_command_ui_refresh(
                CommandId::EmacsSplitWindowBelow,
                true,
                &dirty_before,
                &saved_same_item_split,
            ),
            SplitCommandUiRefresh {
                sync_editor: false,
                refresh_saved_item: true,
                sync_split_panes: true,
                focus_active_pane: false,
            }
        );

        let saved_same_item_other_pane = SplitCommandSnapshot {
            selected_item_id: Some("item-a".to_string()),
            is_dirty: false,
            base_revision: Some(2),
            active_split_pane: 1,
            split_orientation: SplitOrientation::Horizontal,
        };
        assert_eq!(
            plan_split_command_ui_refresh(
                CommandId::EmacsOtherWindow,
                true,
                &SplitCommandSnapshot {
                    split_orientation: SplitOrientation::Horizontal,
                    ..dirty_before.clone()
                },
                &saved_same_item_other_pane,
            ),
            SplitCommandUiRefresh {
                sync_editor: false,
                refresh_saved_item: true,
                sync_split_panes: true,
                focus_active_pane: true,
            }
        );

        assert_eq!(
            plan_split_command_ui_refresh(
                CommandId::EmacsDeleteOtherWindows,
                false,
                &dirty_before,
                &SplitCommandSnapshot {
                    is_dirty: false,
                    base_revision: Some(2),
                    ..dirty_before.clone()
                },
            ),
            SplitCommandUiRefresh {
                sync_editor: false,
                refresh_saved_item: true,
                sync_split_panes: false,
                focus_active_pane: false,
            }
        );

        let clean_before = SplitCommandSnapshot {
            is_dirty: false,
            ..dirty_before.clone()
        };
        assert_eq!(
            plan_split_command_ui_refresh(
                CommandId::EmacsSplitWindowRight,
                true,
                &clean_before,
                &SplitCommandSnapshot {
                    split_orientation: SplitOrientation::Horizontal,
                    ..clean_before.clone()
                },
            ),
            SplitCommandUiRefresh {
                sync_editor: false,
                refresh_saved_item: false,
                sync_split_panes: true,
                focus_active_pane: false,
            }
        );

        let switched_item_after = SplitCommandSnapshot {
            selected_item_id: Some("item-b".to_string()),
            is_dirty: false,
            base_revision: Some(4),
            active_split_pane: 1,
            split_orientation: SplitOrientation::Horizontal,
        };
        assert_eq!(
            plan_split_command_ui_refresh(
                CommandId::EmacsOtherWindow,
                true,
                &SplitCommandSnapshot {
                    split_orientation: SplitOrientation::Horizontal,
                    ..dirty_before.clone()
                },
                &switched_item_after,
            ),
            SplitCommandUiRefresh {
                sync_editor: true,
                refresh_saved_item: true,
                sync_split_panes: false,
                focus_active_pane: true,
            }
        );

        assert_eq!(
            plan_split_command_ui_refresh(
                CommandId::EmacsSplitWindowBelow,
                false,
                &dirty_before,
                &dirty_before,
            ),
            SplitCommandUiRefresh {
                sync_editor: false,
                refresh_saved_item: false,
                sync_split_panes: false,
                focus_active_pane: false,
            }
        );
    }

    #[test]
    fn emacs_yank_pop_invalidation_cursor_and_recenter_helpers() {
        assert!(!should_invalidate_emacs_yank_pop(CommandId::EmacsYank));
        assert!(!should_invalidate_emacs_yank_pop(CommandId::EmacsYankPop));
        assert!(should_invalidate_emacs_yank_pop(
            CommandId::EmacsMoveForwardChar
        ));
        assert!(should_invalidate_emacs_yank_pop(CommandId::EmacsSetMark));
        assert!(should_invalidate_emacs_yank_pop(CommandId::EmacsKillLine));
        assert!(should_invalidate_emacs_yank_pop(CommandId::EmacsKillRegion));
        assert!(should_invalidate_emacs_yank_pop(CommandId::EmacsCopyRegion));
        assert!(should_invalidate_emacs_yank_pop(CommandId::EmacsRecenter));
        assert!(should_invalidate_emacs_yank_pop(
            CommandId::EmacsKeyboardQuit
        ));
        assert!(should_invalidate_emacs_yank_pop(CommandId::ItemSave));

        assert_eq!(
            emacs_editor_cursor_and_selection(CommandId::EmacsSetMark, 9, (2, 7)),
            (9, 0)
        );
        assert_eq!(
            emacs_editor_cursor_and_selection(CommandId::EmacsExchangePointAndMark, 9, (2, 7)),
            (9, 0)
        );
        assert_eq!(
            emacs_editor_cursor_and_selection(CommandId::EmacsKillLine, 9, (2, 7)),
            (9, 0)
        );
        assert_eq!(
            emacs_editor_cursor_and_selection(CommandId::EmacsKeyboardQuit, 9, (2, 7)),
            (9, 0)
        );
        assert_eq!(
            emacs_editor_cursor_and_selection(CommandId::EmacsKillRegion, 9, (2, 7)),
            (2, 7)
        );
        assert_eq!(
            emacs_editor_cursor_and_selection(CommandId::EmacsCopyRegion, 9, (2, 7)),
            (2, 7)
        );
        assert_eq!(
            emacs_editor_cursor_and_selection(CommandId::EmacsYank, 9, (2, 7)),
            (2, 7)
        );

        assert!((EMACS_RECENTER_YALIGN - 0.5).abs() < f64::EPSILON);
    }
}

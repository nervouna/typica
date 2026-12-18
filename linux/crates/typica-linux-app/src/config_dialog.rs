use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use typica_keymap::KeymapMode;
use typica_linux_core::{
    AI_GLOBAL_ENABLED_KEY, AiGlobalPolicy, AiGlobalPolicyLoadRunner, AiGlobalPolicyLoadTicket,
    AiGlobalPolicyUpdateRunner, AiGlobalPolicyUpdateTicket, ConfigConflictNotice, ConfigEntry,
    ConfigFetchExecution, ConfigLoadRunner, ConfigLoadTicket, ConfigSaveExecution,
    ConfigSaveRunner, ConfigSaveTicket, KEYMAP_MODE_CONFIG_KEY, KEYMAP_OVERRIDES_CONFIG_KEY,
    LinuxCoreError, PendingRemoteKeymapOverrides, default_keymap_overrides_pretty_json,
    keymap_mode_as_str, validate_config_base_revision_input, validate_keymap_overrides_json,
    validate_remote_keymap_overrides_json,
};

type RefreshUiCallback = Rc<dyn Fn()>;
type RefreshUiSlot = RefCell<Option<RefreshUiCallback>>;

#[derive(Clone, Default)]
pub struct WorkspaceConfigDialogHandle {
    close_and_clear: Rc<RefreshUiSlot>,
}

impl WorkspaceConfigDialogHandle {
    pub fn close_and_clear(&self) {
        let cb = self.close_and_clear.borrow_mut().take();
        if let Some(func) = cb {
            func();
        }
    }
}

#[derive(Debug, Clone)]
pub struct WorkspaceConfigDialogSnapshot {
    pub is_app_locked: bool,
    pub is_sync_configured: bool,
    pub ai_global_policy: AiGlobalPolicy,
    pub is_loading_ai_policy: bool,
    pub is_updating_ai_policy: bool,
    pub ai_policy_is_cached_fallback: bool,
    pub ai_policy_message: Option<String>,
    pub ai_policy_error: Option<String>,
    pub ai_policy_conflict: Option<ConfigConflictNotice>,
    pub keymap_mode: KeymapMode,
    pub keymap_overrides_json: Option<String>,
    pub keymap_overrides_locally_approved: bool,
    pub pending_remote_keymap_overrides: Option<PendingRemoteKeymapOverrides>,
    pub inspected_config: Option<ConfigEntry>,
    pub cached_configs: Vec<ConfigEntry>,
    pub is_loading_config: bool,
    pub is_saving_config: bool,
    pub saving_config_key: Option<String>,
    pub config_is_cached_fallback: bool,
    pub config_message: Option<String>,
    pub config_error: Option<String>,
    pub config_conflict: Option<ConfigConflictNotice>,
}

pub trait WorkspaceConfigUiContext {
    fn snapshot_config(&self) -> WorkspaceConfigDialogSnapshot;
    fn tokio_handle(&self) -> tokio::runtime::Handle;
    fn begin_refresh_ai_global_policy(
        &mut self,
    ) -> Result<AiGlobalPolicyLoadRunner, LinuxCoreError>;
    fn finish_refresh_ai_global_policy(
        &mut self,
        ticket: &AiGlobalPolicyLoadTicket,
        result: Result<ConfigFetchExecution, LinuxCoreError>,
    ) -> bool;
    fn begin_set_ai_global_enabled(
        &mut self,
        enabled: bool,
        base_revision: Option<u64>,
    ) -> Result<AiGlobalPolicyUpdateRunner, LinuxCoreError>;
    fn finish_set_ai_global_enabled(
        &mut self,
        ticket: &AiGlobalPolicyUpdateTicket,
        result: Result<ConfigSaveExecution, LinuxCoreError>,
    ) -> bool;
    fn begin_get_remote_config(&mut self, key: &str) -> Result<ConfigLoadRunner, LinuxCoreError>;
    fn finish_get_remote_config(
        &mut self,
        ticket: &ConfigLoadTicket,
        result: Result<ConfigFetchExecution, LinuxCoreError>,
    ) -> bool;
    fn begin_put_remote_config(
        &mut self,
        key: &str,
        value_json: &str,
        base_revision: Option<u64>,
    ) -> Result<ConfigSaveRunner, LinuxCoreError>;
    fn finish_put_remote_config(
        &mut self,
        ticket: &ConfigSaveTicket,
        result: Result<ConfigSaveExecution, LinuxCoreError>,
    ) -> bool;
    fn clear_ai_policy_feedback(&mut self);
    fn clear_config_feedback(&mut self);
    fn approve_pending_remote_keymap_overrides(
        &mut self,
    ) -> Result<Option<PendingRemoteKeymapOverrides>, LinuxCoreError>;
    fn reject_pending_remote_keymap_overrides(
        &mut self,
    ) -> Result<Option<PendingRemoteKeymapOverrides>, LinuxCoreError>;
}

pub(crate) fn validate_base_revision_input(raw: &str) -> Result<Option<u64>, String> {
    validate_config_base_revision_input(raw).map_err(|e| e.to_string())
}

pub(crate) fn can_toggle_ai_policy(snap: &WorkspaceConfigDialogSnapshot) -> bool {
    let saving_ai_policy_key =
        snap.is_saving_config && snap.saving_config_key.as_deref() == Some(AI_GLOBAL_ENABLED_KEY);
    !snap.is_app_locked
        && !snap.is_loading_ai_policy
        && !snap.is_updating_ai_policy
        && !saving_ai_policy_key
}

pub(crate) fn can_fetch_remote_config(
    snap: &WorkspaceConfigDialogSnapshot,
    key_input: &str,
) -> bool {
    let trimmed = key_input.trim();
    let policy_conflict = trimmed == AI_GLOBAL_ENABLED_KEY
        && (snap.is_loading_ai_policy || snap.is_updating_ai_policy);
    !snap.is_app_locked
        && !snap.is_loading_config
        && !snap.is_saving_config
        && !trimmed.is_empty()
        && !policy_conflict
}

pub(crate) fn can_save_remote_config(
    snap: &WorkspaceConfigDialogSnapshot,
    key_input: &str,
    value_input: &str,
    base_revision_input: &str,
) -> bool {
    let trimmed = key_input.trim();
    let policy_conflict = trimmed == AI_GLOBAL_ENABLED_KEY
        && (snap.is_loading_ai_policy || snap.is_updating_ai_policy);
    !snap.is_app_locked
        && !snap.is_loading_config
        && !snap.is_saving_config
        && !trimmed.is_empty()
        && !value_input.trim().is_empty()
        && !policy_conflict
        && validate_base_revision_input(base_revision_input).is_ok()
}

pub(crate) fn format_ai_policy_revision_summary(snap: &WorkspaceConfigDialogSnapshot) -> String {
    if snap.is_app_locked {
        return "Workspace locked".to_string();
    }
    let rev_text = snap
        .ai_global_policy
        .revision
        .map(|r| format!("rev {r}"))
        .unwrap_or_else(|| "unconfigured (default enabled)".to_string());
    let mode_text = if snap.is_updating_ai_policy {
        "Updating..."
    } else if snap.is_loading_ai_policy {
        "Refreshing..."
    } else if snap.ai_policy_is_cached_fallback {
        "Cached (Offline)"
    } else if snap.is_sync_configured {
        "Synced"
    } else {
        "Local"
    };
    format!("Policy: {rev_text} · {mode_text}")
}

pub(crate) fn format_ai_policy_banner(
    snap: &WorkspaceConfigDialogSnapshot,
) -> (Option<String>, bool) {
    if snap.is_app_locked {
        return (None, false);
    }
    if let Some(ref conflict) = snap.ai_policy_conflict {
        let base_str = conflict
            .base_revision
            .map(|r| r.to_string())
            .unwrap_or_else(|| "none".to_string());
        let server_str = conflict
            .current_revision
            .map(|r| r.to_string())
            .unwrap_or_else(|| "unknown".to_string());
        return (
            Some(format!(
                "Revision conflict (409) on {} (sent rev {base_str}, server rev {server_str}): {}",
                conflict.key, conflict.message
            )),
            true,
        );
    }
    if let Some(ref err) = snap.ai_policy_error {
        return (Some(err.clone()), true);
    }
    if let Some(ref msg) = snap.ai_policy_message {
        return (Some(msg.clone()), false);
    }
    (None, false)
}

pub(crate) fn format_remote_config_banner(
    snap: &WorkspaceConfigDialogSnapshot,
) -> (Option<String>, bool) {
    if snap.is_app_locked {
        return (None, false);
    }
    if let Some(ref conflict) = snap.config_conflict {
        let base_str = conflict
            .base_revision
            .map(|r| r.to_string())
            .unwrap_or_else(|| "none".to_string());
        let server_str = conflict
            .current_revision
            .map(|r| r.to_string())
            .unwrap_or_else(|| "unknown".to_string());
        return (
            Some(format!(
                "Revision conflict (409) on {} (sent rev {base_str}, server rev {server_str}): {}",
                conflict.key, conflict.message
            )),
            true,
        );
    }
    if let Some(ref err) = snap.config_error {
        return (Some(err.clone()), true);
    }
    if let Some(ref msg) = snap.config_message {
        return (Some(msg.clone()), false);
    }
    (None, false)
}

pub(crate) fn keymap_mode_index(mode: KeymapMode) -> u32 {
    match mode {
        KeymapMode::Default => 0,
        KeymapMode::Vim => 1,
        KeymapMode::Emacs => 2,
    }
}

pub(crate) fn keymap_mode_from_index(idx: u32) -> KeymapMode {
    match idx {
        1 => KeymapMode::Vim,
        2 => KeymapMode::Emacs,
        _ => KeymapMode::Default,
    }
}

pub(crate) fn keymap_mode_json_value(mode: KeymapMode) -> String {
    format!("\"{}\"", keymap_mode_as_str(mode))
}

pub(crate) fn find_cached_config<'a>(
    snap: &'a WorkspaceConfigDialogSnapshot,
    key: &str,
) -> Option<&'a ConfigEntry> {
    snap.cached_configs.iter().find(|entry| entry.key == key)
}

pub(crate) fn cached_revision_for_key(
    snap: &WorkspaceConfigDialogSnapshot,
    key: &str,
) -> Option<u64> {
    find_cached_config(snap, key).map(|entry| entry.revision)
}

pub(crate) fn is_keymap_config_key(key: &str) -> bool {
    key == KEYMAP_MODE_CONFIG_KEY || key == KEYMAP_OVERRIDES_CONFIG_KEY
}

pub(crate) fn format_keymap_key_status(
    snap: &WorkspaceConfigDialogSnapshot,
    key: &str,
    default_desc: &str,
) -> String {
    if snap.is_app_locked {
        return "Workspace locked".to_string();
    }
    let rev_text = cached_revision_for_key(snap, key)
        .map(|r| format!("rev {r}"))
        .unwrap_or_else(|| default_desc.to_string());
    let mode_text = if snap.is_saving_config && snap.saving_config_key.as_deref() == Some(key) {
        "Saving..."
    } else if snap.is_loading_config {
        "Syncing..."
    } else if snap.config_is_cached_fallback
        && snap.inspected_config.as_ref().is_some_and(|e| e.key == key)
    {
        "Cached (Offline)"
    } else if snap.is_sync_configured {
        "Ready"
    } else {
        "Local"
    };
    format!("{key}: {rev_text} · {mode_text}")
}

pub(crate) fn format_keymap_overrides_status(snap: &WorkspaceConfigDialogSnapshot) -> String {
    let base =
        format_keymap_key_status(snap, KEYMAP_OVERRIDES_CONFIG_KEY, "default (unconfigured)");
    if snap.is_app_locked {
        return base;
    }
    if snap.pending_remote_keymap_overrides.is_some() {
        format!("{base} · Pending Approval")
    } else if snap.keymap_overrides_locally_approved {
        format!("{base} · Locally Approved")
    } else {
        base
    }
}

pub(crate) fn format_pending_remote_keymap_summary(
    pending: &PendingRemoteKeymapOverrides,
) -> (String, Option<String>) {
    let title = format!("Pending Remote Keymap Overrides (rev {})", pending.revision);
    let cmds = if pending.sensitive_commands.is_empty() {
        None
    } else {
        Some(format!(
            "Sensitive commands: {}",
            pending.sensitive_commands.join(", ")
        ))
    };
    (title, cmds)
}

pub(crate) fn pretty_keymap_overrides_for_editor(snap: &WorkspaceConfigDialogSnapshot) -> String {
    if let Some(ref raw) = snap.keymap_overrides_json
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(raw)
        && let Ok(pretty) = serde_json::to_string_pretty(&val)
    {
        return pretty;
    }
    if snap.pending_remote_keymap_overrides.is_none()
        && let Some(entry) = find_cached_config(snap, KEYMAP_OVERRIDES_CONFIG_KEY)
        && let Ok(raw) = serde_json::to_string(&entry.value)
        && validate_remote_keymap_overrides_json(&raw, false).is_ok()
        && let Ok(pretty) = serde_json::to_string_pretty(&entry.value)
    {
        return pretty;
    }
    default_keymap_overrides_pretty_json()
}

pub(crate) fn validate_keymap_overrides_input(raw: &str) -> Result<(), String> {
    validate_keymap_overrides_json(raw)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub(crate) fn can_save_keymap_mode(snap: &WorkspaceConfigDialogSnapshot) -> bool {
    !snap.is_app_locked && !snap.is_loading_config && !snap.is_saving_config
}

pub(crate) fn can_save_keymap_overrides(
    snap: &WorkspaceConfigDialogSnapshot,
    raw_json: &str,
) -> bool {
    !snap.is_app_locked
        && !snap.is_loading_config
        && !snap.is_saving_config
        && validate_keymap_overrides_input(raw_json).is_ok()
}

pub(crate) fn format_keymap_banner(
    snap: &WorkspaceConfigDialogSnapshot,
    local_notice: Option<&(String, bool)>,
) -> (Option<String>, bool) {
    if snap.is_app_locked {
        return (None, false);
    }
    if let Some(ref conflict) = snap.config_conflict
        && is_keymap_config_key(&conflict.key)
    {
        let base_str = conflict
            .base_revision
            .map(|r| r.to_string())
            .unwrap_or_else(|| "none".to_string());
        let server_str = conflict
            .current_revision
            .map(|r| r.to_string())
            .unwrap_or_else(|| "unknown".to_string());
        return (
            Some(format!(
                "Revision conflict (409) on {} (sent rev {base_str}, server rev {server_str}): {}",
                conflict.key, conflict.message
            )),
            true,
        );
    }
    if let Some((msg, is_err)) = local_notice {
        return (Some(msg.clone()), *is_err);
    }
    let keymap_related = snap
        .saving_config_key
        .as_deref()
        .is_some_and(is_keymap_config_key)
        || snap
            .inspected_config
            .as_ref()
            .is_some_and(|e| is_keymap_config_key(&e.key));
    if keymap_related {
        if let Some(ref err) = snap.config_error {
            return (Some(err.clone()), true);
        }
        if let Some(ref msg) = snap.config_message {
            return (Some(msg.clone()), false);
        }
    }
    (None, false)
}

pub(crate) fn format_config_entry_summary(entry: &ConfigEntry, is_cached_fallback: bool) -> String {
    let val = serde_json::to_string(&entry.value).unwrap_or_else(|_| entry.value.to_string());
    let tag = if is_cached_fallback { "cached" } else { "rev" };
    format!("{} = {} ({tag} {})", entry.key, val, entry.revision)
}

fn clear_list_box(list: &gtk4::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

fn invoke_refresh_ui(weak: &Weak<RefreshUiSlot>) {
    let Some(cell) = weak.upgrade() else {
        return;
    };
    let func = cell.borrow().as_ref().map(Rc::clone);
    if let Some(f) = func {
        f();
    }
}

pub fn present_workspace_config_dialog<C: WorkspaceConfigUiContext + 'static>(
    parent: &impl IsA<gtk4::Widget>,
    ctx: Rc<RefCell<C>>,
    on_state_changed: Rc<dyn Fn()>,
) -> WorkspaceConfigDialogHandle {
    let dialog = adw::Dialog::builder()
        .title("Workspace Config & AI Policy")
        .content_width(640)
        .content_height(720)
        .build();

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    let refresh_all_btn = gtk4::Button::with_label("Refresh Policy");
    let close_btn = gtk4::Button::with_label("Done");
    header.pack_start(&refresh_all_btn);
    header.pack_end(&close_btn);
    toolbar_view.add_top_bar(&header);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    body.set_margin_top(12);
    body.set_margin_bottom(12);
    body.set_margin_start(16);
    body.set_margin_end(16);

    let ai_group = adw::PreferencesGroup::new();
    ai_group.set_title("Global AI Indexing Policy (ai.global_enabled)");
    let ai_toggle_row = adw::SwitchRow::new();
    ai_toggle_row.set_title("Global AI Indexing");
    ai_group.add(&ai_toggle_row);
    body.append(&ai_group);

    let ai_rev_label = gtk4::Label::new(Some("Policy: checking..."));
    ai_rev_label.set_halign(gtk4::Align::Start);
    ai_rev_label.add_css_class("dim-label");
    body.append(&ai_rev_label);

    let ai_banner = gtk4::Label::new(None);
    ai_banner.set_halign(gtk4::Align::Start);
    ai_banner.set_wrap(true);
    ai_banner.add_css_class("typica-status-banner");
    ai_banner.set_visible(false);
    body.append(&ai_banner);

    let ai_action_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let ai_reload_conflict_btn = gtk4::Button::with_label("Reload Latest Policy");
    ai_reload_conflict_btn.set_visible(false);
    let ai_dismiss_btn = gtk4::Button::with_label("Dismiss");
    ai_dismiss_btn.set_visible(false);
    ai_action_row.append(&ai_reload_conflict_btn);
    ai_action_row.append(&ai_dismiss_btn);
    body.append(&ai_action_row);

    let keymap_group = adw::PreferencesGroup::new();
    keymap_group.set_title("Keymap Preset & Overrides (keymap.mode, keymap.overrides)");
    let keymap_preset_dropdown = gtk4::DropDown::from_strings(&["Default", "Vim", "Emacs"]);
    let keymap_preset_row = adw::ActionRow::new();
    keymap_preset_row.set_title("Keymap Preset (keymap.mode)");
    keymap_preset_row.add_suffix(&keymap_preset_dropdown);
    keymap_group.add(&keymap_preset_row);
    body.append(&keymap_group);

    let keymap_mode_status_label = gtk4::Label::new(Some("keymap.mode: default"));
    keymap_mode_status_label.set_halign(gtk4::Align::Start);
    keymap_mode_status_label.add_css_class("dim-label");
    body.append(&keymap_mode_status_label);

    let keymap_mode_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let keymap_save_mode_btn = gtk4::Button::with_label("Save & Sync Mode");
    keymap_save_mode_btn.add_css_class("suggested-action");
    let keymap_refresh_btn = gtk4::Button::with_label("Refresh Keymap");
    keymap_mode_btn_row.append(&keymap_save_mode_btn);
    keymap_mode_btn_row.append(&keymap_refresh_btn);
    body.append(&keymap_mode_btn_row);

    let keymap_overrides_heading =
        gtk4::Label::new(Some("Keymap Overrides JSON (keymap.overrides)"));
    keymap_overrides_heading.set_halign(gtk4::Align::Start);
    keymap_overrides_heading.add_css_class("heading");
    body.append(&keymap_overrides_heading);

    let keymap_overrides_status_label = gtk4::Label::new(Some("keymap.overrides: default"));
    keymap_overrides_status_label.set_halign(gtk4::Align::Start);
    keymap_overrides_status_label.add_css_class("dim-label");
    body.append(&keymap_overrides_status_label);

    let keymap_pending_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    keymap_pending_box.add_css_class("typica-viewer-card");
    keymap_pending_box.set_visible(false);
    let keymap_pending_title_label = gtk4::Label::new(None);
    keymap_pending_title_label.set_halign(gtk4::Align::Start);
    keymap_pending_title_label.set_wrap(true);
    keymap_pending_title_label.add_css_class("heading");
    let keymap_pending_desc_label = gtk4::Label::new(Some(
        "This synced keymap update binds sensitive commands and is held until you approve it. Current active overrides remain in effect.",
    ));
    keymap_pending_desc_label.set_halign(gtk4::Align::Start);
    keymap_pending_desc_label.set_wrap(true);
    let keymap_pending_commands_label = gtk4::Label::new(None);
    keymap_pending_commands_label.set_halign(gtk4::Align::Start);
    keymap_pending_commands_label.set_wrap(true);
    keymap_pending_commands_label.set_selectable(true);
    keymap_pending_commands_label.add_css_class("typica-mono-editor");
    keymap_pending_commands_label.set_visible(false);
    let keymap_pending_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let keymap_approve_btn = gtk4::Button::with_label("Approve & Activate");
    keymap_approve_btn.add_css_class("suggested-action");
    let keymap_reject_btn = gtk4::Button::with_label("Reject");
    keymap_reject_btn.add_css_class("destructive-action");
    keymap_pending_btn_row.append(&keymap_approve_btn);
    keymap_pending_btn_row.append(&keymap_reject_btn);
    keymap_pending_box.append(&keymap_pending_title_label);
    keymap_pending_box.append(&keymap_pending_desc_label);
    keymap_pending_box.append(&keymap_pending_commands_label);
    keymap_pending_box.append(&keymap_pending_btn_row);
    body.append(&keymap_pending_box);

    let keymap_overrides_view = gtk4::TextView::new();
    keymap_overrides_view.set_wrap_mode(gtk4::WrapMode::WordChar);
    keymap_overrides_view.set_height_request(160);
    keymap_overrides_view.add_css_class("typica-mono-editor");
    let keymap_overrides_buffer = keymap_overrides_view.buffer();
    let keymap_overrides_scroller = gtk4::ScrolledWindow::builder()
        .hexpand(true)
        .height_request(160)
        .child(&keymap_overrides_view)
        .build();
    body.append(&keymap_overrides_scroller);

    let keymap_validation_label = gtk4::Label::new(None);
    keymap_validation_label.set_halign(gtk4::Align::Start);
    keymap_validation_label.set_wrap(true);
    keymap_validation_label.add_css_class("typica-status-banner");
    keymap_validation_label.set_visible(false);
    body.append(&keymap_validation_label);

    let keymap_overrides_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let keymap_validate_btn = gtk4::Button::with_label("Validate JSON");
    let keymap_template_btn = gtk4::Button::with_label("Reset Template");
    let keymap_save_overrides_btn = gtk4::Button::with_label("Save & Sync Overrides");
    keymap_save_overrides_btn.add_css_class("suggested-action");
    keymap_overrides_btn_row.append(&keymap_validate_btn);
    keymap_overrides_btn_row.append(&keymap_template_btn);
    keymap_overrides_btn_row.append(&keymap_save_overrides_btn);
    body.append(&keymap_overrides_btn_row);

    let keymap_banner = gtk4::Label::new(None);
    keymap_banner.set_halign(gtk4::Align::Start);
    keymap_banner.set_wrap(true);
    keymap_banner.add_css_class("typica-status-banner");
    keymap_banner.set_visible(false);
    body.append(&keymap_banner);

    let keymap_action_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let keymap_reload_conflict_btn = gtk4::Button::with_label("Reload Latest Keymap");
    keymap_reload_conflict_btn.set_visible(false);
    let keymap_dismiss_btn = gtk4::Button::with_label("Dismiss");
    keymap_dismiss_btn.set_visible(false);
    keymap_action_row.append(&keymap_reload_conflict_btn);
    keymap_action_row.append(&keymap_dismiss_btn);
    body.append(&keymap_action_row);

    let cfg_group = adw::PreferencesGroup::new();
    cfg_group.set_title("Remote Config (/v1/config/:key)");
    let cfg_key_row = adw::EntryRow::new();
    cfg_key_row.set_title("Config Key (e.g. theme.active)");
    let cfg_val_row = adw::EntryRow::new();
    cfg_val_row.set_title("Value JSON (e.g. \"dark\", true)");
    let cfg_rev_row = adw::EntryRow::new();
    cfg_rev_row.set_title("Base Revision (optional positive integer)");
    cfg_group.add(&cfg_key_row);
    cfg_group.add(&cfg_val_row);
    cfg_group.add(&cfg_rev_row);
    body.append(&cfg_group);

    let cfg_rev_error_label = gtk4::Label::new(None);
    cfg_rev_error_label.set_halign(gtk4::Align::Start);
    cfg_rev_error_label.set_wrap(true);
    cfg_rev_error_label.add_css_class("typica-status-error");
    cfg_rev_error_label.set_visible(false);
    body.append(&cfg_rev_error_label);

    let cfg_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let cfg_fetch_btn = gtk4::Button::with_label("Fetch");
    let cfg_save_btn = gtk4::Button::with_label("Save");
    cfg_save_btn.add_css_class("suggested-action");
    let cfg_reload_conflict_btn = gtk4::Button::with_label("Reload Latest Config");
    cfg_reload_conflict_btn.set_visible(false);
    let cfg_dismiss_btn = gtk4::Button::with_label("Dismiss");
    cfg_dismiss_btn.set_visible(false);
    cfg_btn_row.append(&cfg_fetch_btn);
    cfg_btn_row.append(&cfg_save_btn);
    cfg_btn_row.append(&cfg_reload_conflict_btn);
    cfg_btn_row.append(&cfg_dismiss_btn);
    body.append(&cfg_btn_row);

    let cfg_inspected_label = gtk4::Label::new(None);
    cfg_inspected_label.set_halign(gtk4::Align::Start);
    cfg_inspected_label.set_wrap(true);
    cfg_inspected_label.set_selectable(true);
    cfg_inspected_label.add_css_class("typica-mono-editor");
    cfg_inspected_label.set_visible(false);
    body.append(&cfg_inspected_label);

    let cfg_banner = gtk4::Label::new(None);
    cfg_banner.set_halign(gtk4::Align::Start);
    cfg_banner.set_wrap(true);
    cfg_banner.add_css_class("typica-status-banner");
    cfg_banner.set_visible(false);
    body.append(&cfg_banner);

    let cached_heading = gtk4::Label::new(Some("Cached Config Entries"));
    cached_heading.set_halign(gtk4::Align::Start);
    cached_heading.add_css_class("heading");
    body.append(&cached_heading);

    let cached_list = gtk4::ListBox::new();
    cached_list.set_selection_mode(gtk4::SelectionMode::None);
    cached_list.add_css_class("typica-viewer-card");
    body.append(&cached_list);

    let scroller = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&body)
        .build();
    toolbar_view.set_content(Some(&scroller));
    dialog.set_child(Some(&toolbar_view));

    let sync_flag = Rc::new(Cell::new(false));
    let keymap_preset_dirty = Rc::new(Cell::new(false));
    let keymap_overrides_dirty = Rc::new(Cell::new(false));
    let keymap_local_notice: Rc<RefCell<Option<(String, bool)>>> = Rc::new(RefCell::new(None));
    let refresh_ui_cell: Rc<RefreshUiSlot> = Rc::new(RefCell::new(None));

    let trigger_refresh_policy: Rc<dyn Fn()> = {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        Rc::new(move || {
            let runner_res = ctx_ref.borrow_mut().begin_refresh_ai_global_policy();
            invoke_refresh_ui(&refresh_weak);
            let Ok(runner) = runner_res else {
                return;
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let ticket = runner.ticket().clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = runner.run().await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            let on_changed_done = on_changed.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    let applied = if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_refresh_ai_global_policy(&ticket, res)
                    } else {
                        false
                    };
                    invoke_refresh_ui(&refresh_done);
                    if applied {
                        on_changed_done();
                    }
                }
            });
        })
    };

    let trigger_fetch_config: Rc<dyn Fn(String)> = {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        Rc::new(move |key: String| {
            let runner_res = ctx_ref.borrow_mut().begin_get_remote_config(&key);
            invoke_refresh_ui(&refresh_weak);
            let Ok(runner) = runner_res else {
                return;
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let ticket = runner.ticket().clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = runner.run().await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            let on_changed_done = on_changed.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    let applied = if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_get_remote_config(&ticket, res)
                    } else {
                        false
                    };
                    invoke_refresh_ui(&refresh_done);
                    if applied {
                        on_changed_done();
                    }
                }
            });
        })
    };

    let refresh_ui: RefreshUiCallback = {
        let ctx_ref = ctx.clone();
        let sync_flag = sync_flag.clone();
        let ai_toggle_row = ai_toggle_row.clone();
        let ai_rev_label = ai_rev_label.clone();
        let ai_banner = ai_banner.clone();
        let ai_reload_conflict_btn = ai_reload_conflict_btn.clone();
        let ai_dismiss_btn = ai_dismiss_btn.clone();
        let refresh_all_btn = refresh_all_btn.clone();
        let cfg_key_row = cfg_key_row.clone();
        let cfg_val_row = cfg_val_row.clone();
        let cfg_rev_row = cfg_rev_row.clone();
        let cfg_rev_error_label = cfg_rev_error_label.clone();
        let cfg_fetch_btn = cfg_fetch_btn.clone();
        let cfg_save_btn = cfg_save_btn.clone();
        let cfg_reload_conflict_btn = cfg_reload_conflict_btn.clone();
        let cfg_dismiss_btn = cfg_dismiss_btn.clone();
        let cfg_inspected_label = cfg_inspected_label.clone();
        let cfg_banner = cfg_banner.clone();
        let cached_list = cached_list.clone();
        let key_row_for_load = cfg_key_row.clone();
        let val_row_for_load = cfg_val_row.clone();
        let rev_row_for_load = cfg_rev_row.clone();
        let keymap_preset_dropdown = keymap_preset_dropdown.clone();
        let keymap_mode_status_label = keymap_mode_status_label.clone();
        let keymap_save_mode_btn = keymap_save_mode_btn.clone();
        let keymap_refresh_btn = keymap_refresh_btn.clone();
        let keymap_overrides_status_label = keymap_overrides_status_label.clone();
        let keymap_pending_box = keymap_pending_box.clone();
        let keymap_pending_title_label = keymap_pending_title_label.clone();
        let keymap_pending_commands_label = keymap_pending_commands_label.clone();
        let keymap_approve_btn = keymap_approve_btn.clone();
        let keymap_reject_btn = keymap_reject_btn.clone();
        let keymap_overrides_buffer = keymap_overrides_buffer.clone();
        let keymap_validation_label = keymap_validation_label.clone();
        let keymap_validate_btn = keymap_validate_btn.clone();
        let keymap_template_btn = keymap_template_btn.clone();
        let keymap_save_overrides_btn = keymap_save_overrides_btn.clone();
        let keymap_banner = keymap_banner.clone();
        let keymap_reload_conflict_btn = keymap_reload_conflict_btn.clone();
        let keymap_dismiss_btn = keymap_dismiss_btn.clone();
        let keymap_preset_dirty = keymap_preset_dirty.clone();
        let keymap_overrides_dirty = keymap_overrides_dirty.clone();
        let keymap_local_notice = keymap_local_notice.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);

        Rc::new(move || {
            let snap = ctx_ref.borrow().snapshot_config();
            sync_flag.set(true);

            if ai_toggle_row.is_active() != snap.ai_global_policy.enabled {
                ai_toggle_row.set_active(snap.ai_global_policy.enabled);
            }
            ai_toggle_row.set_sensitive(can_toggle_ai_policy(&snap));
            refresh_all_btn.set_sensitive(can_toggle_ai_policy(&snap));
            refresh_all_btn.set_label(if snap.is_loading_ai_policy {
                "Refreshing..."
            } else {
                "Refresh Policy"
            });
            ai_rev_label.set_text(&format_ai_policy_revision_summary(&snap));

            let (ai_msg_opt, ai_is_err) = format_ai_policy_banner(&snap);
            if ai_is_err {
                ai_banner.add_css_class("typica-status-error");
            } else {
                ai_banner.remove_css_class("typica-status-error");
            }
            if let Some(msg) = ai_msg_opt {
                ai_banner.set_text(&msg);
                ai_banner.set_visible(true);
            } else {
                ai_banner.set_text("");
                ai_banner.set_visible(false);
            }
            ai_reload_conflict_btn.set_visible(snap.ai_policy_conflict.is_some());
            ai_dismiss_btn
                .set_visible(snap.ai_policy_error.is_some() && snap.ai_policy_conflict.is_none());

            let key_txt = cfg_key_row.text().to_string();
            let val_txt = cfg_val_row.text().to_string();
            let rev_txt = cfg_rev_row.text().to_string();

            match validate_base_revision_input(&rev_txt) {
                Ok(_) => {
                    cfg_rev_error_label.set_text("");
                    cfg_rev_error_label.set_visible(false);
                }
                Err(err) => {
                    cfg_rev_error_label.set_text(&err);
                    cfg_rev_error_label.set_visible(true);
                }
            }

            cfg_fetch_btn.set_sensitive(can_fetch_remote_config(&snap, &key_txt));
            cfg_fetch_btn.set_label(if snap.is_loading_config {
                "Fetching..."
            } else {
                "Fetch"
            });
            cfg_save_btn.set_sensitive(can_save_remote_config(&snap, &key_txt, &val_txt, &rev_txt));
            cfg_save_btn.set_label(if snap.is_saving_config {
                "Saving..."
            } else {
                "Save"
            });

            if let Some(ref entry) = snap.inspected_config {
                cfg_inspected_label.set_text(&format_config_entry_summary(
                    entry,
                    snap.config_is_cached_fallback,
                ));
                cfg_inspected_label.set_visible(true);
            } else {
                cfg_inspected_label.set_text("");
                cfg_inspected_label.set_visible(false);
            }

            let (cfg_msg_opt, cfg_is_err) = format_remote_config_banner(&snap);
            if cfg_is_err {
                cfg_banner.add_css_class("typica-status-error");
            } else {
                cfg_banner.remove_css_class("typica-status-error");
            }
            if let Some(msg) = cfg_msg_opt {
                cfg_banner.set_text(&msg);
                cfg_banner.set_visible(true);
            } else {
                cfg_banner.set_text("");
                cfg_banner.set_visible(false);
            }
            cfg_reload_conflict_btn
                .set_visible(snap.config_conflict.is_some() && !key_txt.trim().is_empty());
            cfg_dismiss_btn
                .set_visible(snap.config_error.is_some() && snap.config_conflict.is_none());

            if !keymap_preset_dirty.get() {
                keymap_preset_dropdown.set_selected(keymap_mode_index(snap.keymap_mode));
            }
            keymap_preset_dropdown.set_sensitive(!snap.is_app_locked);
            keymap_mode_status_label.set_text(&format_keymap_key_status(
                &snap,
                KEYMAP_MODE_CONFIG_KEY,
                keymap_mode_as_str(snap.keymap_mode),
            ));
            keymap_save_mode_btn.set_sensitive(can_save_keymap_mode(&snap));
            keymap_refresh_btn.set_sensitive(can_save_keymap_mode(&snap));

            keymap_overrides_status_label.set_text(&format_keymap_overrides_status(&snap));
            if !snap.is_app_locked
                && let Some(ref pending) = snap.pending_remote_keymap_overrides
            {
                let (title, cmds_opt) = format_pending_remote_keymap_summary(pending);
                keymap_pending_title_label.set_text(&title);
                if let Some(cmds) = cmds_opt {
                    keymap_pending_commands_label.set_text(&cmds);
                    keymap_pending_commands_label.set_visible(true);
                } else {
                    keymap_pending_commands_label.set_text("");
                    keymap_pending_commands_label.set_visible(false);
                }
                keymap_approve_btn.set_sensitive(true);
                keymap_reject_btn.set_sensitive(true);
                keymap_pending_box.set_visible(true);
            } else {
                keymap_approve_btn.set_sensitive(false);
                keymap_reject_btn.set_sensitive(false);
                keymap_pending_box.set_visible(false);
            }
            if !keymap_overrides_dirty.get() {
                let target_json = pretty_keymap_overrides_for_editor(&snap);
                let s_iter = keymap_overrides_buffer.start_iter();
                let e_iter = keymap_overrides_buffer.end_iter();
                if keymap_overrides_buffer
                    .text(&s_iter, &e_iter, false)
                    .as_str()
                    != target_json
                {
                    keymap_overrides_buffer.set_text(&target_json);
                }
            }
            let ov_start = keymap_overrides_buffer.start_iter();
            let ov_end = keymap_overrides_buffer.end_iter();
            let current_ov_text = keymap_overrides_buffer
                .text(&ov_start, &ov_end, false)
                .to_string();
            match validate_keymap_overrides_input(&current_ov_text) {
                Ok(()) => {
                    keymap_validation_label.set_text("");
                    keymap_validation_label.set_visible(false);
                }
                Err(err) => {
                    keymap_validation_label.add_css_class("typica-status-error");
                    keymap_validation_label.set_text(&err);
                    keymap_validation_label.set_visible(true);
                }
            }
            keymap_validate_btn.set_sensitive(!snap.is_app_locked);
            keymap_template_btn.set_sensitive(!snap.is_app_locked);
            keymap_save_overrides_btn
                .set_sensitive(can_save_keymap_overrides(&snap, &current_ov_text));

            let local_notice_guard = keymap_local_notice.borrow();
            let (km_msg_opt, km_is_err) = format_keymap_banner(&snap, local_notice_guard.as_ref());
            drop(local_notice_guard);
            if km_is_err {
                keymap_banner.add_css_class("typica-status-error");
            } else {
                keymap_banner.remove_css_class("typica-status-error");
            }
            if let Some(msg) = km_msg_opt {
                keymap_banner.set_text(&msg);
                keymap_banner.set_visible(true);
            } else {
                keymap_banner.set_text("");
                keymap_banner.set_visible(false);
            }
            let has_keymap_conflict = snap
                .config_conflict
                .as_ref()
                .is_some_and(|c| is_keymap_config_key(&c.key));
            keymap_reload_conflict_btn.set_visible(has_keymap_conflict);
            keymap_dismiss_btn.set_visible(
                !has_keymap_conflict
                    && (keymap_local_notice.borrow().is_some()
                        || (snap.config_error.is_some()
                            && snap
                                .saving_config_key
                                .as_deref()
                                .is_some_and(is_keymap_config_key))),
            );

            clear_list_box(&cached_list);
            if snap.cached_configs.is_empty() {
                let row = gtk4::ListBoxRow::new();
                let lbl = gtk4::Label::new(Some("No cached config entries yet."));
                lbl.set_halign(gtk4::Align::Start);
                lbl.add_css_class("dim-label");
                row.set_child(Some(&lbl));
                cached_list.append(&row);
            } else {
                for entry in &snap.cached_configs {
                    let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    row_box.set_margin_top(6);
                    row_box.set_margin_bottom(6);
                    row_box.set_margin_start(8);
                    row_box.set_margin_end(8);

                    let val_json = serde_json::to_string(&entry.value)
                        .unwrap_or_else(|_| entry.value.to_string());
                    let summary_lbl =
                        gtk4::Label::new(Some(&format_config_entry_summary(entry, false)));
                    summary_lbl.set_halign(gtk4::Align::Start);
                    summary_lbl.set_hexpand(true);
                    summary_lbl.set_wrap(true);
                    summary_lbl.add_css_class("typica-mono-editor");

                    let load_btn = gtk4::Button::with_label("Load");
                    {
                        let key_target = key_row_for_load.clone();
                        let val_target = val_row_for_load.clone();
                        let rev_target = rev_row_for_load.clone();
                        let entry_key = entry.key.clone();
                        let entry_val = val_json.clone();
                        let entry_rev = entry.revision.to_string();
                        let r_weak = refresh_weak.clone();
                        load_btn.connect_clicked(move |_| {
                            key_target.set_text(&entry_key);
                            val_target.set_text(&entry_val);
                            rev_target.set_text(&entry_rev);
                            invoke_refresh_ui(&r_weak);
                        });
                    }

                    row_box.append(&summary_lbl);
                    row_box.append(&load_btn);
                    let list_row = gtk4::ListBoxRow::new();
                    list_row.set_child(Some(&row_box));
                    cached_list.append(&list_row);
                }
            }

            sync_flag.set(false);
        })
    };
    *refresh_ui_cell.borrow_mut() = Some(refresh_ui);

    {
        let sync_flag = sync_flag.clone();
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        ai_toggle_row.connect_active_notify(move |row| {
            if sync_flag.get() {
                return;
            }
            let snap = ctx_ref.borrow().snapshot_config();
            if !can_toggle_ai_policy(&snap) {
                invoke_refresh_ui(&refresh_weak);
                return;
            }
            let enabled = row.is_active();
            let runner_res = ctx_ref
                .borrow_mut()
                .begin_set_ai_global_enabled(enabled, None);
            invoke_refresh_ui(&refresh_weak);
            let Ok(runner) = runner_res else {
                return;
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let ticket = runner.ticket().clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = runner.run().await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            let on_changed_done = on_changed.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    let applied = if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_set_ai_global_enabled(&ticket, res)
                    } else {
                        false
                    };
                    invoke_refresh_ui(&refresh_done);
                    if applied {
                        on_changed_done();
                    }
                }
            });
        });
    }

    {
        let trig = trigger_refresh_policy.clone();
        refresh_all_btn.connect_clicked(move |_| trig());
    }
    {
        let trig = trigger_refresh_policy.clone();
        ai_reload_conflict_btn.connect_clicked(move |_| trig());
    }
    {
        let ctx_ref = ctx.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        ai_dismiss_btn.connect_clicked(move |_| {
            ctx_ref.borrow_mut().clear_ai_policy_feedback();
            invoke_refresh_ui(&refresh_weak);
        });
    }

    {
        let trig = trigger_fetch_config.clone();
        let key_row = cfg_key_row.clone();
        cfg_fetch_btn.connect_clicked(move |_| {
            trig(key_row.text().to_string());
        });
    }
    {
        let trig = trigger_fetch_config.clone();
        let key_row = cfg_key_row.clone();
        cfg_reload_conflict_btn.connect_clicked(move |_| {
            trig(key_row.text().to_string());
        });
    }
    {
        let ctx_ref = ctx.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        cfg_dismiss_btn.connect_clicked(move |_| {
            ctx_ref.borrow_mut().clear_config_feedback();
            invoke_refresh_ui(&refresh_weak);
        });
    }

    {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let key_row = cfg_key_row.clone();
        let val_row = cfg_val_row.clone();
        let rev_row = cfg_rev_row.clone();
        cfg_save_btn.connect_clicked(move |_| {
            let snap = ctx_ref.borrow().snapshot_config();
            if !can_save_remote_config(&snap, &key_row.text(), &val_row.text(), &rev_row.text()) {
                invoke_refresh_ui(&refresh_weak);
                return;
            }
            let Ok(base_rev) = validate_base_revision_input(&rev_row.text()) else {
                invoke_refresh_ui(&refresh_weak);
                return;
            };
            let runner_res = ctx_ref.borrow_mut().begin_put_remote_config(
                &key_row.text(),
                &val_row.text(),
                base_rev,
            );
            invoke_refresh_ui(&refresh_weak);
            let Ok(runner) = runner_res else {
                return;
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let ticket = runner.ticket().clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = runner.run().await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            let on_changed_done = on_changed.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    let applied = if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_put_remote_config(&ticket, res)
                    } else {
                        false
                    };
                    invoke_refresh_ui(&refresh_done);
                    if applied {
                        on_changed_done();
                    }
                }
            });
        });
    }

    {
        let sync_flag = sync_flag.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        cfg_key_row.connect_changed(move |_| {
            if !sync_flag.get() {
                invoke_refresh_ui(&refresh_weak);
            }
        });
    }
    {
        let sync_flag = sync_flag.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        cfg_val_row.connect_changed(move |_| {
            if !sync_flag.get() {
                invoke_refresh_ui(&refresh_weak);
            }
        });
    }
    {
        let sync_flag = sync_flag.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        cfg_rev_row.connect_changed(move |_| {
            if !sync_flag.get() {
                invoke_refresh_ui(&refresh_weak);
            }
        });
    }

    {
        let sync_flag = sync_flag.clone();
        let dirty = keymap_preset_dirty.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        keymap_preset_dropdown.connect_selected_notify(move |_| {
            if !sync_flag.get() {
                dirty.set(true);
                invoke_refresh_ui(&refresh_weak);
            }
        });
    }
    {
        let sync_flag = sync_flag.clone();
        let dirty = keymap_overrides_dirty.clone();
        let notice = keymap_local_notice.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        keymap_overrides_buffer.connect_changed(move |_| {
            if !sync_flag.get() {
                dirty.set(true);
                *notice.borrow_mut() = None;
                invoke_refresh_ui(&refresh_weak);
            }
        });
    }
    {
        let buf = keymap_overrides_buffer.clone();
        let notice = keymap_local_notice.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        keymap_validate_btn.connect_clicked(move |_| {
            let s = buf.start_iter();
            let e = buf.end_iter();
            let text = buf.text(&s, &e, false).to_string();
            match validate_keymap_overrides_input(&text) {
                Ok(()) => {
                    *notice.borrow_mut() =
                        Some(("Valid keymap.overrides JSON.".to_string(), false));
                }
                Err(err) => {
                    *notice.borrow_mut() = Some((err, true));
                }
            }
            invoke_refresh_ui(&refresh_weak);
        });
    }
    {
        let sync_flag = sync_flag.clone();
        let buf = keymap_overrides_buffer.clone();
        let dirty = keymap_overrides_dirty.clone();
        let notice = keymap_local_notice.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        keymap_template_btn.connect_clicked(move |_| {
            sync_flag.set(true);
            buf.set_text(&default_keymap_overrides_pretty_json());
            sync_flag.set(false);
            dirty.set(true);
            *notice.borrow_mut() = Some((
                "Loaded default keymap.overrides template.".to_string(),
                false,
            ));
            invoke_refresh_ui(&refresh_weak);
        });
    }
    {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let dd = keymap_preset_dropdown.clone();
        let dirty = keymap_preset_dirty.clone();
        let notice = keymap_local_notice.clone();
        keymap_save_mode_btn.connect_clicked(move |_| {
            let snap = ctx_ref.borrow().snapshot_config();
            if !can_save_keymap_mode(&snap) {
                invoke_refresh_ui(&refresh_weak);
                return;
            }
            *notice.borrow_mut() = None;
            let mode = keymap_mode_from_index(dd.selected());
            let json_val = keymap_mode_json_value(mode);
            let base_rev = cached_revision_for_key(&snap, KEYMAP_MODE_CONFIG_KEY);
            let runner_res = ctx_ref.borrow_mut().begin_put_remote_config(
                KEYMAP_MODE_CONFIG_KEY,
                &json_val,
                base_rev,
            );
            invoke_refresh_ui(&refresh_weak);
            let Ok(runner) = runner_res else {
                return;
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let ticket = runner.ticket().clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = runner.run().await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            let on_changed_done = on_changed.clone();
            let dirty_done = dirty.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    let applied = if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_put_remote_config(&ticket, res)
                    } else {
                        false
                    };
                    if applied {
                        let snap_after = ctx_done.borrow().snapshot_config();
                        if snap_after.config_conflict.is_none() && snap_after.config_error.is_none()
                        {
                            dirty_done.set(false);
                        }
                    }
                    invoke_refresh_ui(&refresh_done);
                    if applied {
                        on_changed_done();
                    }
                }
            });
        });
    }
    {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let buf = keymap_overrides_buffer.clone();
        let dirty = keymap_overrides_dirty.clone();
        let notice = keymap_local_notice.clone();
        keymap_save_overrides_btn.connect_clicked(move |_| {
            let s = buf.start_iter();
            let e = buf.end_iter();
            let raw_json = buf.text(&s, &e, false).to_string();
            let snap = ctx_ref.borrow().snapshot_config();
            if !can_save_keymap_overrides(&snap, &raw_json) {
                invoke_refresh_ui(&refresh_weak);
                return;
            }
            *notice.borrow_mut() = None;
            let base_rev = cached_revision_for_key(&snap, KEYMAP_OVERRIDES_CONFIG_KEY);
            let runner_res = ctx_ref.borrow_mut().begin_put_remote_config(
                KEYMAP_OVERRIDES_CONFIG_KEY,
                &raw_json,
                base_rev,
            );
            invoke_refresh_ui(&refresh_weak);
            let Ok(runner) = runner_res else {
                return;
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let ticket = runner.ticket().clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = runner.run().await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            let on_changed_done = on_changed.clone();
            let dirty_done = dirty.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    let applied = if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_put_remote_config(&ticket, res)
                    } else {
                        false
                    };
                    if applied {
                        let snap_after = ctx_done.borrow().snapshot_config();
                        if snap_after.config_conflict.is_none() && snap_after.config_error.is_none()
                        {
                            dirty_done.set(false);
                        }
                    }
                    invoke_refresh_ui(&refresh_done);
                    if applied {
                        on_changed_done();
                    }
                }
            });
        });
    }
    {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let preset_dirty = keymap_preset_dirty.clone();
        let overrides_dirty = keymap_overrides_dirty.clone();
        let notice = keymap_local_notice.clone();
        keymap_refresh_btn.connect_clicked(move |_| {
            *notice.borrow_mut() = None;
            let runner_res = ctx_ref
                .borrow_mut()
                .begin_get_remote_config(KEYMAP_MODE_CONFIG_KEY);
            invoke_refresh_ui(&refresh_weak);
            let Ok(runner) = runner_res else {
                return;
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let ticket = runner.ticket().clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = runner.run().await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            let on_changed_done = on_changed.clone();
            let p_dirty = preset_dirty.clone();
            let o_dirty = overrides_dirty.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    let applied_mode = if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_get_remote_config(&ticket, res)
                    } else {
                        false
                    };
                    if applied_mode {
                        p_dirty.set(false);
                        on_changed_done();
                    }
                    invoke_refresh_ui(&refresh_done);

                    let ov_runner_res = if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.begin_get_remote_config(KEYMAP_OVERRIDES_CONFIG_KEY)
                    } else {
                        return;
                    };
                    let Ok(ov_runner) = ov_runner_res else {
                        invoke_refresh_ui(&refresh_done);
                        return;
                    };
                    let ov_handle = ctx_done.borrow().tokio_handle();
                    let ov_ticket = ov_runner.ticket().clone();
                    let (ov_tx, ov_rx) = tokio::sync::oneshot::channel();
                    ov_handle.spawn(async move {
                        let res = ov_runner.run().await;
                        let _ = ov_tx.send((ov_ticket, res));
                    });
                    if let Ok((ov_t, ov_res)) = ov_rx.await {
                        let applied_ov = if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                            guard.finish_get_remote_config(&ov_t, ov_res)
                        } else {
                            false
                        };
                        if applied_ov {
                            o_dirty.set(false);
                            on_changed_done();
                        }
                        invoke_refresh_ui(&refresh_done);
                    }
                }
            });
        });
    }
    {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let p_dirty = keymap_preset_dirty.clone();
        let o_dirty = keymap_overrides_dirty.clone();
        let notice = keymap_local_notice.clone();
        keymap_reload_conflict_btn.connect_clicked(move |_| {
            let key_opt = ctx_ref
                .borrow()
                .snapshot_config()
                .config_conflict
                .map(|c| c.key)
                .filter(|k| is_keymap_config_key(k));
            let Some(key) = key_opt else {
                return;
            };
            *notice.borrow_mut() = None;
            let runner_res = ctx_ref.borrow_mut().begin_get_remote_config(&key);
            invoke_refresh_ui(&refresh_weak);
            let Ok(runner) = runner_res else {
                return;
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let ticket = runner.ticket().clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = runner.run().await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            let on_changed_done = on_changed.clone();
            let p_dirty_done = p_dirty.clone();
            let o_dirty_done = o_dirty.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    let applied = if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_get_remote_config(&ticket, res)
                    } else {
                        false
                    };
                    if applied {
                        if ticket.key == KEYMAP_MODE_CONFIG_KEY {
                            p_dirty_done.set(false);
                        } else if ticket.key == KEYMAP_OVERRIDES_CONFIG_KEY {
                            o_dirty_done.set(false);
                        }
                    }
                    invoke_refresh_ui(&refresh_done);
                    if applied {
                        on_changed_done();
                    }
                }
            });
        });
    }
    {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let dirty = keymap_overrides_dirty.clone();
        let notice = keymap_local_notice.clone();
        keymap_approve_btn.connect_clicked(move |_| {
            let res = ctx_ref
                .borrow_mut()
                .approve_pending_remote_keymap_overrides();
            match res {
                Ok(Some(approved)) => {
                    dirty.set(false);
                    *notice.borrow_mut() = Some((
                        format!(
                            "Approved remote keymap.overrides (rev {}).",
                            approved.revision
                        ),
                        false,
                    ));
                    invoke_refresh_ui(&refresh_weak);
                    on_changed();
                }
                Ok(None) => {
                    invoke_refresh_ui(&refresh_weak);
                }
                Err(err) => {
                    *notice.borrow_mut() = Some((err.to_string(), true));
                    invoke_refresh_ui(&refresh_weak);
                }
            }
        });
    }
    {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let dirty = keymap_overrides_dirty.clone();
        let notice = keymap_local_notice.clone();
        keymap_reject_btn.connect_clicked(move |_| {
            let res = ctx_ref
                .borrow_mut()
                .reject_pending_remote_keymap_overrides();
            match res {
                Ok(Some(rejected)) => {
                    dirty.set(false);
                    *notice.borrow_mut() = Some((
                        format!(
                            "Rejected remote keymap.overrides (rev {}); keeping previous overrides.",
                            rejected.revision
                        ),
                        false,
                    ));
                    invoke_refresh_ui(&refresh_weak);
                    on_changed();
                }
                Ok(None) => {
                    invoke_refresh_ui(&refresh_weak);
                }
                Err(err) => {
                    *notice.borrow_mut() = Some((err.to_string(), true));
                    invoke_refresh_ui(&refresh_weak);
                }
            }
        });
    }
    {
        let ctx_ref = ctx.clone();
        let notice = keymap_local_notice.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        keymap_dismiss_btn.connect_clicked(move |_| {
            *notice.borrow_mut() = None;
            ctx_ref.borrow_mut().clear_config_feedback();
            invoke_refresh_ui(&refresh_weak);
        });
    }

    {
        let dlg_weak = glib::object::ObjectExt::downgrade(&dialog);
        close_btn.connect_clicked(move |_| {
            if let Some(dlg) = dlg_weak.upgrade() {
                dlg.close();
            }
        });
    }

    let handle = WorkspaceConfigDialogHandle::default();
    {
        let dlg_weak = glib::object::ObjectExt::downgrade(&dialog);
        let refresh_cell = refresh_ui_cell.clone();
        let list_weak = glib::object::ObjectExt::downgrade(&cached_list);
        *handle.close_and_clear.borrow_mut() = Some(Rc::new(move || {
            if let Some(dlg) = dlg_weak.upgrade() {
                dlg.close();
            }
            if let Some(list) = list_weak.upgrade() {
                clear_list_box(&list);
            }
            *refresh_cell.borrow_mut() = None;
        }));
    }

    {
        let refresh_cell = refresh_ui_cell.clone();
        let list_weak = glib::object::ObjectExt::downgrade(&cached_list);
        let handle_slot = handle.close_and_clear.clone();
        dialog.connect_closed(move |_| {
            if let Some(list) = list_weak.upgrade() {
                clear_list_box(&list);
            }
            *refresh_cell.borrow_mut() = None;
            *handle_slot.borrow_mut() = None;
        });
    }

    invoke_refresh_ui(&Rc::downgrade(&refresh_ui_cell));
    dialog.present(Some(parent));
    trigger_refresh_policy();
    handle
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_snapshot() -> WorkspaceConfigDialogSnapshot {
        WorkspaceConfigDialogSnapshot {
            is_app_locked: false,
            is_sync_configured: true,
            ai_global_policy: AiGlobalPolicy::from_config_entry(None),
            is_loading_ai_policy: false,
            is_updating_ai_policy: false,
            ai_policy_is_cached_fallback: false,
            ai_policy_message: None,
            ai_policy_error: None,
            ai_policy_conflict: None,
            keymap_mode: KeymapMode::Default,
            keymap_overrides_json: None,
            keymap_overrides_locally_approved: false,
            pending_remote_keymap_overrides: None,
            inspected_config: None,
            cached_configs: Vec::new(),
            is_loading_config: false,
            is_saving_config: false,
            saving_config_key: None,
            config_is_cached_fallback: false,
            config_message: None,
            config_error: None,
            config_conflict: None,
        }
    }

    #[test]
    fn base_revision_validation_and_save_enablement() {
        assert_eq!(validate_base_revision_input("").unwrap(), None);
        assert_eq!(validate_base_revision_input("  12 ").unwrap(), Some(12));
        assert!(validate_base_revision_input("0").is_err());
        assert!(validate_base_revision_input("-1").is_err());
        assert!(validate_base_revision_input("abc").is_err());

        let mut snap = sample_snapshot();
        assert!(can_save_remote_config(
            &snap,
            "theme.active",
            "\"dark\"",
            ""
        ));
        assert!(can_save_remote_config(
            &snap,
            "theme.active",
            "\"dark\"",
            "3"
        ));
        assert!(!can_save_remote_config(
            &snap,
            "theme.active",
            "\"dark\"",
            "0"
        ));
        assert!(!can_save_remote_config(&snap, " ", "\"dark\"", ""));
        assert!(!can_save_remote_config(&snap, "theme.active", " ", ""));

        snap.is_saving_config = true;
        assert!(!can_save_remote_config(
            &snap,
            "theme.active",
            "\"dark\"",
            ""
        ));
        assert!(!can_fetch_remote_config(&snap, "theme.active"));

        snap.is_saving_config = false;
        snap.saving_config_key = None;
        snap.is_updating_ai_policy = true;
        assert!(!can_toggle_ai_policy(&snap));
        assert!(!can_save_remote_config(
            &snap,
            AI_GLOBAL_ENABLED_KEY,
            "false",
            ""
        ));
        assert!(!can_fetch_remote_config(&snap, AI_GLOBAL_ENABLED_KEY));
        assert!(can_save_remote_config(
            &snap,
            "theme.active",
            "\"dark\"",
            ""
        ));

        snap.is_updating_ai_policy = false;
        snap.is_saving_config = true;
        snap.saving_config_key = Some(AI_GLOBAL_ENABLED_KEY.to_string());
        assert!(!can_toggle_ai_policy(&snap));
        snap.saving_config_key = Some("theme.active".to_string());
        assert!(can_toggle_ai_policy(&snap));

        snap.is_saving_config = false;
        snap.saving_config_key = None;
        snap.is_app_locked = true;
        assert!(!can_save_remote_config(
            &snap,
            "theme.active",
            "\"dark\"",
            ""
        ));
        assert!(!can_fetch_remote_config(&snap, "theme.active"));
    }

    #[test]
    fn policy_and_config_banners_surface_conflicts_errors_and_offline_state() {
        let mut snap = sample_snapshot();
        snap.ai_global_policy = AiGlobalPolicy {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            enabled: false,
            configured: true,
            revision: Some(7),
            updated_at: Some(1_700_000_000_000),
        };
        snap.ai_policy_is_cached_fallback = true;
        assert_eq!(
            format_ai_policy_revision_summary(&snap),
            "Policy: rev 7 · Cached (Offline)"
        );

        snap.ai_policy_conflict = Some(ConfigConflictNotice {
            key: AI_GLOBAL_ENABLED_KEY.to_string(),
            base_revision: Some(5),
            current_revision: Some(7),
            current_entry: None,
            message: "stale revision".to_string(),
        });
        let (msg, is_err) = format_ai_policy_banner(&snap);
        assert!(is_err);
        let text = msg.expect("conflict banner");
        assert!(text.contains("409"));
        assert!(text.contains("sent rev 5"));
        assert!(text.contains("server rev 7"));

        let entry = ConfigEntry {
            key: "theme.active".to_string(),
            value: json!("dark"),
            revision: 4,
            updated_at: 100,
        };
        assert_eq!(
            format_config_entry_summary(&entry, true),
            "theme.active = \"dark\" (cached 4)"
        );
        snap.config_message = Some("Saved locally.".to_string());
        let (cfg_msg, cfg_err) = format_remote_config_banner(&snap);
        assert!(!cfg_err);
        assert_eq!(cfg_msg.as_deref(), Some("Saved locally."));
    }

    #[test]
    fn keymap_studio_helpers_validate_overrides_and_surface_conflicts() {
        let mut snap = sample_snapshot();
        assert_eq!(keymap_mode_index(KeymapMode::Vim), 1);
        assert_eq!(keymap_mode_from_index(2), KeymapMode::Emacs);
        assert_eq!(keymap_mode_json_value(KeymapMode::Vim), "\"vim\"");
        assert!(can_save_keymap_mode(&snap));

        let valid_json =
            r#"{"version":1,"global":[{"keys":"Ctrl+b","command":"nav.toggle_sidebar"}]}"#;
        assert!(validate_keymap_overrides_input(valid_json).is_ok());
        assert!(can_save_keymap_overrides(&snap, valid_json));
        assert!(validate_keymap_overrides_input("{bad").is_err());
        assert!(!can_save_keymap_overrides(&snap, "{bad"));
        assert!(
            validate_keymap_overrides_input(
                r#"{"version":1,"global":[{"keys":"Ctrl+b","command":"nonexistent.cmd"}]}"#
            )
            .is_err()
        );

        snap.cached_configs.push(ConfigEntry {
            key: KEYMAP_OVERRIDES_CONFIG_KEY.to_string(),
            value: json!({ "version": 1, "global": [{ "keys": "Ctrl+b", "command": "nav.toggle_sidebar" }] }),
            revision: 3,
            updated_at: 200,
        });
        assert_eq!(
            cached_revision_for_key(&snap, KEYMAP_OVERRIDES_CONFIG_KEY),
            Some(3)
        );
        assert!(pretty_keymap_overrides_for_editor(&snap).contains("nav.toggle_sidebar"));

        snap.config_conflict = Some(ConfigConflictNotice {
            key: KEYMAP_OVERRIDES_CONFIG_KEY.to_string(),
            base_revision: Some(2),
            current_revision: Some(3),
            current_entry: None,
            message: "revision mismatch".to_string(),
        });
        let (km_msg, km_err) = format_keymap_banner(&snap, None);
        assert!(km_err);
        let km_text = km_msg.expect("keymap conflict banner");
        assert!(km_text.contains("409"));
        assert!(km_text.contains("keymap.overrides"));

        snap.cached_configs.push(ConfigEntry {
            key: KEYMAP_OVERRIDES_CONFIG_KEY.to_string(),
            value: json!({ "version": 1, "global": [{ "keys": "Ctrl+Alt+d", "command": "item.delete" }] }),
            revision: 4,
            updated_at: 300,
        });
        snap.pending_remote_keymap_overrides = Some(PendingRemoteKeymapOverrides {
            value_json:
                "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+d\",\"command\":\"item.delete\"}]}"
                    .to_string(),
            revision: 4,
            updated_at: 300,
            payload_digest: "abc".to_string(),
            sensitive_commands: vec!["item.delete".to_string()],
        });
        assert!(!pretty_keymap_overrides_for_editor(&snap).contains("item.delete"));
        assert!(format_keymap_overrides_status(&snap).contains("Pending Approval"));
        let (pending_title, pending_cmds) = format_pending_remote_keymap_summary(
            snap.pending_remote_keymap_overrides.as_ref().unwrap(),
        );
        assert_eq!(pending_title, "Pending Remote Keymap Overrides (rev 4)");
        assert_eq!(
            pending_cmds.as_deref(),
            Some("Sensitive commands: item.delete")
        );

        snap.pending_remote_keymap_overrides = None;
        snap.keymap_overrides_json = Some(
            "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+s\",\"command\":\"item.save\"}]}"
                .to_string(),
        );
        snap.keymap_overrides_locally_approved = true;
        assert!(pretty_keymap_overrides_for_editor(&snap).contains("item.save"));
        assert!(format_keymap_overrides_status(&snap).contains("Locally Approved"));
    }
}

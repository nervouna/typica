use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use typica_linux_core::{
    AI_GLOBAL_ENABLED_KEY, AiGlobalPolicy, AiGlobalPolicyLoadRunner, AiGlobalPolicyLoadTicket,
    AiGlobalPolicyUpdateRunner, AiGlobalPolicyUpdateTicket, ConfigConflictNotice, ConfigEntry,
    ConfigFetchExecution, ConfigLoadRunner, ConfigLoadTicket, ConfigSaveExecution,
    ConfigSaveRunner, ConfigSaveTicket, LinuxCoreError, validate_config_base_revision_input,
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
}

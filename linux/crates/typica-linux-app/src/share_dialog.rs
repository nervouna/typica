use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::{Rc, Weak};

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use typica_linux_core::{
    CreatePublicShareRequest, LinuxCoreError, PublicShareRecord, RevokePublicShareResponse,
    ShareCreateTicket, ShareExpiryPreset, ShareHttpClient, ShareLoadTicket, ShareRevokeTicket,
    current_share_epoch_ms,
};

#[derive(Debug, Clone)]
pub struct ShareRowSnapshot {
    pub record: PublicShareRecord,
    pub resolved_url: String,
    pub status_label: String,
    pub is_active: bool,
}

#[derive(Debug, Clone)]
pub struct ShareDialogSnapshot {
    pub item_id: Option<String>,
    pub item_title: String,
    pub is_vault_blocked: bool,
    pub is_signed_in: bool,
    pub is_loading: bool,
    pub is_submitting: bool,
    pub revoking_slugs: BTreeSet<String>,
    pub custom_slug: String,
    pub password: String,
    pub expiry_preset: ShareExpiryPreset,
    pub allow_download: bool,
    pub status_message: Option<String>,
    pub error_message: Option<String>,
    pub shares: Vec<ShareRowSnapshot>,
}

pub trait ShareUiContext {
    fn snapshot_shares(&self) -> ShareDialogSnapshot;
    fn tokio_handle(&self) -> tokio::runtime::Handle;
    fn update_share_inputs(
        &mut self,
        custom_slug: String,
        password: String,
        expiry_preset: ShareExpiryPreset,
        allow_download: bool,
    );
    fn begin_load_shares(&mut self, item_id: &str) -> Result<ShareLoadTicket, LinuxCoreError>;
    fn finish_load_shares(
        &mut self,
        ticket: ShareLoadTicket,
        result: Result<Vec<PublicShareRecord>, LinuxCoreError>,
    ) -> bool;
    fn begin_create_share(
        &mut self,
        item_id: &str,
        request: CreatePublicShareRequest,
    ) -> Result<ShareCreateTicket, LinuxCoreError>;
    fn finish_create_share(
        &mut self,
        ticket: ShareCreateTicket,
        result: Result<PublicShareRecord, LinuxCoreError>,
    ) -> Option<PublicShareRecord>;
    fn begin_revoke_share(&mut self, slug: &str) -> Result<ShareRevokeTicket, LinuxCoreError>;
    fn finish_revoke_share(
        &mut self,
        ticket: ShareRevokeTicket,
        result: Result<RevokePublicShareResponse, LinuxCoreError>,
    ) -> bool;
    fn copy_share_link(&mut self, share: &PublicShareRecord) -> Result<String, LinuxCoreError>;
    fn close_share_sheet(&mut self);
}

pub fn format_share_row_subtitle(row: &ShareRowSnapshot) -> String {
    let pw = if row.record.has_password {
        "Password protected"
    } else {
        "No password"
    };
    let dl = if row.record.allow_download {
        "Download allowed"
    } else {
        "View only"
    };
    let exp = match row.record.expires_at {
        Some(ts) => format!("Expires at {ts} ms"),
        None => "Never expires".to_string(),
    };
    format!("{} · {pw} · {dl} · {exp}", row.resolved_url)
}

fn clear_list_box(list: &gtk4::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

type RefreshUiCallback = Rc<dyn Fn()>;
type RefreshUiSlot = RefCell<Option<RefreshUiCallback>>;

fn invoke_refresh_ui(weak: &Weak<RefreshUiSlot>) {
    let Some(cell) = weak.upgrade() else {
        return;
    };
    let func = cell.borrow().as_ref().map(Rc::clone);
    if let Some(f) = func {
        f();
    }
}

pub fn present_share_dialog<C: ShareUiContext + 'static>(
    parent: &impl IsA<gtk4::Widget>,
    ctx: Rc<RefCell<C>>,
    on_state_changed: Rc<dyn Fn()>,
) {
    let dialog = adw::Dialog::builder()
        .title("Public Share Links")
        .content_width(620)
        .content_height(680)
        .build();

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    let refresh_btn = gtk4::Button::with_label("Refresh");
    let close_btn = gtk4::Button::with_label("Done");
    header.pack_start(&refresh_btn);
    header.pack_end(&close_btn);
    toolbar_view.add_top_bar(&header);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    body.set_margin_top(12);
    body.set_margin_bottom(12);
    body.set_margin_start(16);
    body.set_margin_end(16);

    let item_label = gtk4::Label::new(None);
    item_label.set_halign(gtk4::Align::Start);
    item_label.add_css_class("title-4");
    body.append(&item_label);

    let vault_notice = gtk4::Label::new(Some(
        "Encrypted Privacy Vault items (e2ee_v1) cannot be publicly shared.",
    ));
    vault_notice.set_halign(gtk4::Align::Start);
    vault_notice.set_wrap(true);
    vault_notice.add_css_class("typica-status-banner");
    vault_notice.add_css_class("typica-status-error");
    vault_notice.set_visible(false);
    body.append(&vault_notice);

    let status_banner = gtk4::Label::new(None);
    status_banner.set_halign(gtk4::Align::Start);
    status_banner.set_wrap(true);
    status_banner.add_css_class("typica-status-banner");
    status_banner.set_visible(false);
    body.append(&status_banner);

    let create_group = adw::PreferencesGroup::new();
    create_group.set_title("Create Public Share Link");

    let slug_row = adw::EntryRow::new();
    slug_row.set_title("Custom Slug (optional, 4-64 chars)");
    let password_row = adw::PasswordEntryRow::new();
    password_row.set_title("Password (optional)");

    let presets = ShareExpiryPreset::all();
    let preset_labels: Vec<&str> = presets.iter().map(|p| p.display_title()).collect();
    let expiry_dropdown = gtk4::DropDown::from_strings(&preset_labels);
    let expiry_row = adw::ActionRow::new();
    expiry_row.set_title("Expiration");
    expiry_row.add_suffix(&expiry_dropdown);

    let allow_download_row = adw::SwitchRow::new();
    allow_download_row.set_title("Allow Download");
    allow_download_row.set_active(true);

    create_group.add(&slug_row);
    create_group.add(&password_row);
    create_group.add(&expiry_row);
    create_group.add(&allow_download_row);
    body.append(&create_group);

    let create_btn = gtk4::Button::with_label("Create Share Link");
    create_btn.add_css_class("suggested-action");
    create_btn.set_halign(gtk4::Align::Start);
    body.append(&create_btn);

    let links_heading = gtk4::Label::new(Some("Existing Links (Active, Revoked & Expired)"));
    links_heading.set_halign(gtk4::Align::Start);
    links_heading.add_css_class("heading");
    body.append(&links_heading);

    let shares_list = gtk4::ListBox::new();
    shares_list.set_selection_mode(gtk4::SelectionMode::None);
    shares_list.add_css_class("typica-viewer-card");
    body.append(&shares_list);

    let scroller = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&body)
        .build();
    toolbar_view.set_content(Some(&scroller));
    dialog.set_child(Some(&toolbar_view));

    let sync_flag = Rc::new(Cell::new(false));

    let refresh_ui_cell: Rc<RefreshUiSlot> = Rc::new(RefCell::new(None));
    let trigger_revoke: Rc<dyn Fn(String)> = {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        Rc::new(move |slug: String| {
            let ticket_res = ctx_ref.borrow_mut().begin_revoke_share(&slug);
            invoke_refresh_ui(&refresh_weak);
            let Ok(ticket) = ticket_res else {
                return;
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = ShareHttpClient::new().execute_revoke(&ticket).await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            let on_changed_done = on_changed.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_revoke_share(ticket, res);
                    }
                    invoke_refresh_ui(&refresh_done);
                    on_changed_done();
                }
            });
        })
    };

    let refresh_ui: RefreshUiCallback = {
        let ctx_ref = ctx.clone();
        let sync_flag = sync_flag.clone();
        let item_label = item_label.clone();
        let vault_notice = vault_notice.clone();
        let status_banner = status_banner.clone();
        let create_group = create_group.clone();
        let slug_row = slug_row.clone();
        let password_row = password_row.clone();
        let expiry_dropdown = expiry_dropdown.clone();
        let allow_download_row = allow_download_row.clone();
        let create_btn = create_btn.clone();
        let refresh_btn = refresh_btn.clone();
        let shares_list = shares_list.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);

        Rc::new(move || {
            let snap = ctx_ref.borrow().snapshot_shares();
            sync_flag.set(true);
            item_label.set_text(&format!("Item: {}", snap.item_title));
            vault_notice.set_visible(snap.is_vault_blocked);

            let can_manage = snap.item_id.is_some() && !snap.is_vault_blocked;
            create_group.set_sensitive(can_manage && !snap.is_submitting);
            create_btn.set_sensitive(can_manage && !snap.is_submitting);
            create_btn.set_label(if snap.is_submitting {
                "Creating..."
            } else {
                "Create Share Link"
            });
            refresh_btn.set_sensitive(can_manage && !snap.is_loading);
            refresh_btn.set_label(if snap.is_loading {
                "Loading..."
            } else {
                "Refresh"
            });

            if slug_row.text().as_str() != snap.custom_slug {
                slug_row.set_text(&snap.custom_slug);
            }
            if password_row.text().as_str() != snap.password {
                password_row.set_text(&snap.password);
            }
            if let Some(idx) = ShareExpiryPreset::all()
                .iter()
                .position(|p| *p == snap.expiry_preset)
                && expiry_dropdown.selected() != idx as u32
            {
                expiry_dropdown.set_selected(idx as u32);
            }
            if allow_download_row.is_active() != snap.allow_download {
                allow_download_row.set_active(snap.allow_download);
            }
            sync_flag.set(false);

            if let Some(err) = snap.error_message.as_deref() {
                status_banner.add_css_class("typica-status-error");
                status_banner.set_text(err);
                status_banner.set_visible(true);
            } else if let Some(msg) = snap.status_message.as_deref() {
                status_banner.remove_css_class("typica-status-error");
                status_banner.set_text(msg);
                status_banner.set_visible(true);
            } else if !snap.is_signed_in && !snap.is_vault_blocked {
                status_banner.remove_css_class("typica-status-error");
                status_banner
                    .set_text("Sign in or configure a bearer token to manage public shares.");
                status_banner.set_visible(true);
            } else {
                status_banner.remove_css_class("typica-status-error");
                status_banner.set_text("");
                status_banner.set_visible(false);
            }

            clear_list_box(&shares_list);
            if snap.is_vault_blocked {
                let row = gtk4::ListBoxRow::new();
                let lbl = gtk4::Label::new(Some(
                    "Sharing is disabled for Privacy Vault (e2ee_v1) items.",
                ));
                lbl.set_halign(gtk4::Align::Start);
                lbl.add_css_class("dim-label");
                row.set_child(Some(&lbl));
                shares_list.append(&row);
                return;
            }
            if snap.shares.is_empty() {
                let msg = if snap.is_loading {
                    "Loading public share links..."
                } else {
                    "No public share links for this item yet."
                };
                let row = gtk4::ListBoxRow::new();
                let lbl = gtk4::Label::new(Some(msg));
                lbl.set_halign(gtk4::Align::Start);
                lbl.add_css_class("dim-label");
                row.set_child(Some(&lbl));
                shares_list.append(&row);
                return;
            }

            for entry in snap.shares {
                let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row_box.set_margin_top(6);
                row_box.set_margin_bottom(6);
                row_box.set_margin_start(8);
                row_box.set_margin_end(8);

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                text_col.set_hexpand(true);

                let title_lbl = gtk4::Label::new(Some(&format!(
                    "/s/{} [{}]",
                    entry.record.slug, entry.status_label
                )));
                title_lbl.set_halign(gtk4::Align::Start);
                if !entry.is_active {
                    title_lbl.add_css_class("dim-label");
                }

                let sub_lbl = gtk4::Label::new(Some(&format_share_row_subtitle(&entry)));
                sub_lbl.set_halign(gtk4::Align::Start);
                sub_lbl.set_wrap(true);
                sub_lbl.set_selectable(true);
                sub_lbl.add_css_class("dim-label");

                text_col.append(&title_lbl);
                text_col.append(&sub_lbl);
                row_box.append(&text_col);

                let copy_btn = gtk4::Button::with_label("Copy URL");
                {
                    let ctx_copy = ctx_ref.clone();
                    let record = entry.record.clone();
                    let refresh_weak_btn = refresh_weak.clone();
                    copy_btn.connect_clicked(move |btn| {
                        if let Ok(url) = ctx_copy.borrow_mut().copy_share_link(&record) {
                            btn.clipboard().set_text(&url);
                        }
                        invoke_refresh_ui(&refresh_weak_btn);
                    });
                }
                row_box.append(&copy_btn);

                let is_revoking = snap.revoking_slugs.contains(&entry.record.slug);
                let revoke_btn =
                    gtk4::Button::with_label(if is_revoking { "Revoking..." } else { "Revoke" });
                revoke_btn.set_visible(entry.is_active);
                revoke_btn.set_sensitive(entry.is_active && !is_revoking);
                {
                    let slug = entry.record.slug.clone();
                    let trig_weak = Rc::downgrade(&trigger_revoke);
                    revoke_btn.connect_clicked(move |_| {
                        if let Some(trig) = trig_weak.upgrade() {
                            trig(slug.clone());
                        }
                    });
                }
                row_box.append(&revoke_btn);

                let list_row = gtk4::ListBoxRow::new();
                list_row.set_child(Some(&row_box));
                shares_list.append(&list_row);
            }
        })
    };
    *refresh_ui_cell.borrow_mut() = Some(refresh_ui);

    let trigger_load: Rc<dyn Fn()> = {
        let ctx_ref = ctx.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        Rc::new(move || {
            let snap = ctx_ref.borrow().snapshot_shares();
            let Some(item_id) = snap.item_id else {
                invoke_refresh_ui(&refresh_weak);
                return;
            };
            if snap.is_vault_blocked {
                invoke_refresh_ui(&refresh_weak);
                return;
            }
            let ticket_res = ctx_ref.borrow_mut().begin_load_shares(&item_id);
            invoke_refresh_ui(&refresh_weak);
            let Ok(ticket) = ticket_res else {
                return;
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = ShareHttpClient::new().execute_load(&ticket).await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_load_shares(ticket, res);
                    }
                    invoke_refresh_ui(&refresh_done);
                }
            });
        })
    };

    let sync_inputs_to_state = {
        let sync_flag = sync_flag.clone();
        let ctx_ref = ctx.clone();
        let slug_weak = glib::object::ObjectExt::downgrade(&slug_row);
        let password_weak = glib::object::ObjectExt::downgrade(&password_row);
        let expiry_weak = glib::object::ObjectExt::downgrade(&expiry_dropdown);
        let allow_download_weak = glib::object::ObjectExt::downgrade(&allow_download_row);
        Rc::new(move || {
            if sync_flag.get() {
                return;
            }
            let (
                Some(slug_row),
                Some(password_row),
                Some(expiry_dropdown),
                Some(allow_download_row),
            ) = (
                slug_weak.upgrade(),
                password_weak.upgrade(),
                expiry_weak.upgrade(),
                allow_download_weak.upgrade(),
            )
            else {
                return;
            };
            let presets = ShareExpiryPreset::all();
            let expiry = presets
                .get(expiry_dropdown.selected() as usize)
                .copied()
                .unwrap_or(ShareExpiryPreset::Never);
            ctx_ref.borrow_mut().update_share_inputs(
                slug_row.text().to_string(),
                password_row.text().to_string(),
                expiry,
                allow_download_row.is_active(),
            );
        })
    };

    {
        let f = sync_inputs_to_state.clone();
        slug_row.connect_changed(move |_| f());
    }
    {
        let f = sync_inputs_to_state.clone();
        password_row.connect_changed(move |_| f());
    }
    {
        let f = sync_inputs_to_state.clone();
        expiry_dropdown.connect_selected_notify(move |_| f());
    }
    {
        let f = sync_inputs_to_state.clone();
        allow_download_row.connect_active_notify(move |_| f());
    }

    {
        let load = trigger_load.clone();
        refresh_btn.connect_clicked(move |_| load());
    }

    {
        let ctx_ref = ctx.clone();
        let sync_inputs = sync_inputs_to_state;
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let on_changed = on_state_changed.clone();
        create_btn.connect_clicked(move |_| {
            sync_inputs();
            let snap = ctx_ref.borrow().snapshot_shares();
            let Some(item_id) = snap.item_id else {
                invoke_refresh_ui(&refresh_weak);
                return;
            };
            let trimmed_slug = snap.custom_slug.trim();
            let request = CreatePublicShareRequest {
                item_id: item_id.clone(),
                slug: (!trimmed_slug.is_empty()).then(|| trimmed_slug.to_string()),
                password: (!snap.password.is_empty()).then(|| snap.password.clone()),
                expires_in_seconds: snap.expiry_preset.seconds(),
                expires_at: None,
                allow_download: snap.allow_download,
            };
            let ticket_res = ctx_ref.borrow_mut().begin_create_share(&item_id, request);
            invoke_refresh_ui(&refresh_weak);
            let Ok(ticket) = ticket_res else {
                return;
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = ShareHttpClient::new().execute_create(&ticket).await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            let on_changed_done = on_changed.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_create_share(ticket, res);
                    }
                    invoke_refresh_ui(&refresh_done);
                    on_changed_done();
                }
            });
        });
    }

    {
        let dlg_weak = glib::object::ObjectExt::downgrade(&dialog);
        let ctx_ref = ctx.clone();
        close_btn.connect_clicked(move |_| {
            if let Ok(mut guard) = ctx_ref.try_borrow_mut() {
                guard.close_share_sheet();
            }
            if let Some(dlg) = dlg_weak.upgrade() {
                dlg.close();
            }
        });
    }

    {
        let ctx_ref = ctx.clone();
        let refresh_cell = refresh_ui_cell.clone();
        let shares_list_weak = glib::object::ObjectExt::downgrade(&shares_list);
        dialog.connect_closed(move |_| {
            if let Ok(mut guard) = ctx_ref.try_borrow_mut() {
                guard.close_share_sheet();
            }
            if let Some(list) = shares_list_weak.upgrade() {
                clear_list_box(&list);
            }
            *refresh_cell.borrow_mut() = None;
        });
    }

    invoke_refresh_ui(&Rc::downgrade(&refresh_ui_cell));
    dialog.present(Some(parent));
    trigger_load();
}

pub fn build_share_row_snapshots<F>(
    records: &[PublicShareRecord],
    mut resolve_url: F,
) -> Vec<ShareRowSnapshot>
where
    F: FnMut(&PublicShareRecord) -> String,
{
    let now = current_share_epoch_ms();
    records
        .iter()
        .map(|record| ShareRowSnapshot {
            resolved_url: resolve_url(record),
            status_label: record.status_label(now).to_string(),
            is_active: record.is_active_at(now),
            record: record.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_row_snapshots_label_active_revoked_and_expired() {
        let records = vec![
            PublicShareRecord {
                slug: "live-1".to_string(),
                item_id: "item-1".to_string(),
                has_password: true,
                expires_at: None,
                allow_download: false,
                created_at: 1_700_000_000_000,
                revoked_at: None,
                share_url: "/s/live-1".to_string(),
            },
            PublicShareRecord {
                slug: "rev-1".to_string(),
                item_id: "item-1".to_string(),
                has_password: false,
                expires_at: None,
                allow_download: true,
                created_at: 1_700_000_000_000,
                revoked_at: Some(1_700_000_100_000),
                share_url: "/s/rev-1".to_string(),
            },
            PublicShareRecord {
                slug: "exp-1".to_string(),
                item_id: "item-1".to_string(),
                has_password: false,
                expires_at: Some(1_700_000_050_000),
                allow_download: true,
                created_at: 1_700_000_000_000,
                revoked_at: None,
                share_url: "/s/exp-1".to_string(),
            },
        ];
        let rows =
            build_share_row_snapshots(&records, |r| format!("https://example.com/s/{}", r.slug));
        assert_eq!(rows[0].status_label, "Active");
        assert!(rows[0].is_active);
        assert!(format_share_row_subtitle(&rows[0]).contains("Password protected"));
        assert!(format_share_row_subtitle(&rows[0]).contains("View only"));
        assert_eq!(rows[1].status_label, "Revoked");
        assert!(!rows[1].is_active);
        assert_eq!(rows[2].status_label, "Expired");
        assert!(!rows[2].is_active);
    }
}

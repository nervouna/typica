use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use typica_linux_core::{EndpointValidator, LinuxWorkspaceState};

pub trait SecurityUiContext {
    fn snapshot_status(&self) -> SecurityStatusSnapshot;
    fn configure_pat(&mut self, endpoint: &str, token: &str) -> Result<(), String>;
    fn login_password(&mut self, endpoint: &str, user: &str, pass: &str) -> Result<String, String>;
    fn logout(&mut self) -> Result<(), String>;
    fn set_pin(&mut self, pin: &str, confirm: &str) -> Result<(), String>;
    fn lock_app(&mut self) -> Result<(), String>;
    fn setup_vault(&mut self, pass: &str, confirm: &str) -> Result<String, String>;
    fn unlock_vault(&mut self, pass: &str) -> Result<bool, String>;
    fn unlock_vault_keyring(&mut self) -> Result<bool, String>;
    fn store_vault_keyring(&mut self, pass: &str) -> Result<(), String>;
    fn lock_vault(&mut self) -> Result<(), String>;
    fn recover_vault(&mut self, recovery: &str, new_pass: &str) -> Result<String, String>;
}

#[derive(Debug, Clone)]
pub struct SecurityStatusSnapshot {
    pub endpoint_url: String,
    pub signed_in_user: Option<String>,
    pub is_signed_in: bool,
    pub pin_configured: bool,
    pub pin_failed_attempts: u32,
    pub pin_lockout_seconds: u64,
    pub vault_configured: bool,
    pub vault_unlocked: bool,
}

impl SecurityStatusSnapshot {
    pub fn from_workspace(ws: &LinuxWorkspaceState) -> Self {
        Self {
            endpoint_url: ws.auth_endpoint_url().unwrap_or("").to_string(),
            signed_in_user: ws.signed_in_username().map(str::to_string),
            is_signed_in: ws.is_signed_in(),
            pin_configured: ws.pin_configured(),
            pin_failed_attempts: ws.pin_failed_attempts(),
            pin_lockout_seconds: ws.pin_lockout_remaining_seconds(),
            vault_configured: ws.vault_configured(),
            vault_unlocked: ws.is_vault_unlocked(),
        }
    }
}

pub fn format_endpoint_validation_hint(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Enter https://your-worker.example.com (http:// allowed only for localhost/127.0.0.1/::1)"
            .to_string();
    }
    match EndpointValidator::normalize(trimmed) {
        Ok(normalized) => format!("Valid endpoint: {normalized}"),
        Err(err) => format!("Invalid endpoint: {err}"),
    }
}

pub fn present_auth_security_dialog<C: SecurityUiContext + 'static>(
    parent: &impl IsA<gtk4::Widget>,
    ctx: Rc<RefCell<C>>,
    on_state_changed: Rc<dyn Fn()>,
) {
    let dialog = adw::Dialog::builder()
        .title("Auth, Local PIN & Privacy Vault")
        .content_width(600)
        .content_height(680)
        .build();

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    let close_btn = gtk4::Button::with_label("Done");
    header.pack_end(&close_btn);
    toolbar_view.add_top_bar(&header);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    body.set_margin_top(12);
    body.set_margin_bottom(12);
    body.set_margin_start(16);
    body.set_margin_end(16);

    let banner = gtk4::Label::new(Some("Security status ready."));
    banner.set_halign(gtk4::Align::Start);
    banner.set_wrap(true);
    banner.add_css_class("typica-status-banner");
    body.append(&banner);

    let initial = ctx.borrow().snapshot_status();
    let sync_status = if initial.is_signed_in {
        format!(
            "Signed in ({})",
            initial.signed_in_user.as_deref().unwrap_or("owner")
        )
    } else {
        "Offline".to_string()
    };
    let pin_status = if initial.pin_lockout_seconds > 0 {
        format!(
            "PIN locked ({}s cooldown, {} failed)",
            initial.pin_lockout_seconds, initial.pin_failed_attempts
        )
    } else if initial.pin_configured {
        format!(
            "PIN enabled ({} failed attempts)",
            initial.pin_failed_attempts
        )
    } else {
        "PIN not configured".to_string()
    };
    let vault_status = if !initial.vault_configured {
        "Vault not configured"
    } else if initial.vault_unlocked {
        "Vault unlocked"
    } else {
        "Vault locked"
    };
    banner.set_text(&format!("{sync_status} · {pin_status} · {vault_status}"));

    let auth_group = adw::PreferencesGroup::new();
    auth_group.set_title("Cloudflare Sync & Auth (HTTPS Required for Remote)");
    let endpoint_row = adw::EntryRow::new();
    endpoint_row.set_title("Endpoint URL");
    endpoint_row.set_text(&initial.endpoint_url);
    let endpoint_hint = gtk4::Label::new(Some(&format_endpoint_validation_hint(
        &initial.endpoint_url,
    )));
    endpoint_hint.set_halign(gtk4::Align::Start);
    endpoint_hint.set_wrap(true);
    endpoint_hint.add_css_class("dim-label");

    let username_row = adw::EntryRow::new();
    username_row.set_title("Username");
    let password_row = adw::PasswordEntryRow::new();
    password_row.set_title("Password");
    let pat_row = adw::PasswordEntryRow::new();
    pat_row.set_title("Scoped PAT / Bearer Token");

    let auth_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let login_btn = gtk4::Button::with_label("Sign In (Password)");
    let pat_btn = gtk4::Button::with_label("Save PAT (Keyring)");
    let logout_btn = gtk4::Button::with_label("Sign Out");
    auth_btn_row.append(&login_btn);
    auth_btn_row.append(&pat_btn);
    auth_btn_row.append(&logout_btn);

    auth_group.add(&endpoint_row);
    auth_group.add(&username_row);
    auth_group.add(&password_row);
    auth_group.add(&pat_row);
    body.append(&auth_group);
    body.append(&endpoint_hint);
    body.append(&auth_btn_row);

    let pin_group = adw::PreferencesGroup::new();
    pin_group.set_title("Local PIN Lock Gate (Rate-Limited)");
    let pin_row = adw::PasswordEntryRow::new();
    pin_row.set_title("New PIN (4+ chars)");
    let pin_confirm_row = adw::PasswordEntryRow::new();
    pin_confirm_row.set_title("Confirm PIN");
    pin_group.add(&pin_row);
    pin_group.add(&pin_confirm_row);

    let pin_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let set_pin_btn = gtk4::Button::with_label("Save Local PIN");
    let lock_app_btn = gtk4::Button::with_label("Lock Workspace Now");
    pin_btn_row.append(&set_pin_btn);
    pin_btn_row.append(&lock_app_btn);
    body.append(&pin_group);
    body.append(&pin_btn_row);

    let vault_group = adw::PreferencesGroup::new();
    vault_group.set_title("E2EE Privacy Vault (XChaCha20-Poly1305 + Argon2id)");
    let vault_pass_row = adw::PasswordEntryRow::new();
    vault_pass_row.set_title("Vault Passphrase (8+ chars)");
    let vault_confirm_row = adw::PasswordEntryRow::new();
    vault_confirm_row.set_title("Confirm Passphrase (for setup)");
    let vault_recovery_row = adw::EntryRow::new();
    vault_recovery_row.set_title("24-Word or Base32 Recovery Key");
    vault_group.add(&vault_pass_row);
    vault_group.add(&vault_confirm_row);
    vault_group.add(&vault_recovery_row);

    let vault_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let setup_vault_btn = gtk4::Button::with_label("Setup Vault");
    let unlock_vault_btn = gtk4::Button::with_label("Unlock");
    let keyring_unlock_btn = gtk4::Button::with_label("Unlock via Keyring");
    let save_keyring_btn = gtk4::Button::with_label("Save to Keyring");
    let lock_vault_btn = gtk4::Button::with_label("Lock Vault");
    let recover_vault_btn = gtk4::Button::with_label("Recover & Rotate Passphrase");
    vault_btn_row.append(&setup_vault_btn);
    vault_btn_row.append(&unlock_vault_btn);
    vault_btn_row.append(&keyring_unlock_btn);
    vault_btn_row.append(&save_keyring_btn);
    vault_btn_row.append(&lock_vault_btn);

    let recovery_output_view = gtk4::TextView::new();
    recovery_output_view.set_editable(false);
    recovery_output_view.set_wrap_mode(gtk4::WrapMode::WordChar);
    recovery_output_view.set_height_request(110);
    recovery_output_view.add_css_class("typica-mono-editor");
    let recovery_output_buf = recovery_output_view.buffer();
    recovery_output_buf.set_text(
        "Recovery key output appears here when you initialize or recover the Privacy Vault.",
    );

    body.append(&vault_group);
    body.append(&vault_btn_row);
    body.append(&recover_vault_btn);
    body.append(&recovery_output_view);

    let scroller = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&body)
        .build();
    toolbar_view.set_content(Some(&scroller));
    dialog.set_child(Some(&toolbar_view));

    {
        let hint = endpoint_hint.clone();
        endpoint_row.connect_changed(move |row| {
            hint.set_text(&format_endpoint_validation_hint(&row.text()));
        });
    }

    {
        let ctx_ref = ctx.clone();
        let cb = on_state_changed.clone();
        let banner_ref = banner.clone();
        let ep_ref = endpoint_row.clone();
        let u_ref = username_row.clone();
        let p_ref = password_row.clone();
        login_btn.connect_clicked(move |_| {
            let res =
                ctx_ref
                    .borrow_mut()
                    .login_password(&ep_ref.text(), &u_ref.text(), &p_ref.text());
            match res {
                Ok(user) => {
                    banner_ref.set_text(&format!("Signed in as {user}"));
                    cb();
                }
                Err(err) => banner_ref.set_text(&format!("Sign in failed: {err}")),
            }
        });
    }

    {
        let ctx_ref = ctx.clone();
        let cb = on_state_changed.clone();
        let banner_ref = banner.clone();
        let ep_ref = endpoint_row.clone();
        let pat_ref = pat_row.clone();
        pat_btn.connect_clicked(move |_| {
            let res = ctx_ref
                .borrow_mut()
                .configure_pat(&ep_ref.text(), &pat_ref.text());
            match res {
                Ok(()) => {
                    banner_ref.set_text("PAT stored in Secret Service keyring & sync configured.");
                    cb();
                }
                Err(err) => banner_ref.set_text(&format!("PAT config failed: {err}")),
            }
        });
    }

    {
        let ctx_ref = ctx.clone();
        let cb = on_state_changed.clone();
        let banner_ref = banner.clone();
        logout_btn.connect_clicked(move |_| {
            let res = ctx_ref.borrow_mut().logout();
            match res {
                Ok(()) => {
                    banner_ref.set_text("Signed out and cleared bearer token from keyring.");
                    cb();
                }
                Err(err) => banner_ref.set_text(&format!("Logout failed: {err}")),
            }
        });
    }

    {
        let ctx_ref = ctx.clone();
        let cb = on_state_changed.clone();
        let banner_ref = banner.clone();
        let p1 = pin_row.clone();
        let p2 = pin_confirm_row.clone();
        set_pin_btn.connect_clicked(move |_| {
            let res = ctx_ref.borrow_mut().set_pin(&p1.text(), &p2.text());
            match res {
                Ok(()) => {
                    p1.set_text("");
                    p2.set_text("");
                    banner_ref.set_text("Local PIN configured and rate-limit state reset.");
                    cb();
                }
                Err(err) => banner_ref.set_text(&format!("PIN setup failed: {err}")),
            }
        });
    }

    {
        let ctx_ref = ctx.clone();
        let cb = on_state_changed.clone();
        let banner_ref = banner.clone();
        let dlg = dialog.clone();
        lock_app_btn.connect_clicked(move |_| {
            let res = ctx_ref.borrow_mut().lock_app();
            match res {
                Ok(()) => {
                    dlg.close();
                    cb();
                }
                Err(err) => banner_ref.set_text(&format!("Cannot lock workspace: {err}")),
            }
        });
    }

    {
        let ctx_ref = ctx.clone();
        let cb = on_state_changed.clone();
        let banner_ref = banner.clone();
        let p1 = vault_pass_row.clone();
        let p2 = vault_confirm_row.clone();
        let rec_buf = recovery_output_buf.clone();
        setup_vault_btn.connect_clicked(move |_| {
            let res = ctx_ref.borrow_mut().setup_vault(&p1.text(), &p2.text());
            match res {
                Ok(recovery_info) => {
                    rec_buf.set_text(&recovery_info);
                    banner_ref.set_text("Privacy Vault created. Save your recovery key!");
                    cb();
                }
                Err(err) => banner_ref.set_text(&format!("Vault setup failed: {err}")),
            }
        });
    }

    {
        let ctx_ref = ctx.clone();
        let cb = on_state_changed.clone();
        let banner_ref = banner.clone();
        let pass_ref = vault_pass_row.clone();
        unlock_vault_btn.connect_clicked(move |_| {
            let res = ctx_ref.borrow_mut().unlock_vault(&pass_ref.text());
            match res {
                Ok(true) => {
                    banner_ref.set_text("Privacy Vault unlocked.");
                    cb();
                }
                Ok(false) => banner_ref.set_text("Incorrect Privacy Vault passphrase."),
                Err(err) => banner_ref.set_text(&format!("Unlock failed: {err}")),
            }
        });
    }

    {
        let ctx_ref = ctx.clone();
        let cb = on_state_changed.clone();
        let banner_ref = banner.clone();
        keyring_unlock_btn.connect_clicked(move |_| {
            let res = ctx_ref.borrow_mut().unlock_vault_keyring();
            match res {
                Ok(true) => {
                    banner_ref.set_text("Privacy Vault unlocked via Secret Service keyring.");
                    cb();
                }
                Ok(false) => banner_ref.set_text("No cached vault passphrase in keyring."),
                Err(err) => banner_ref.set_text(&format!("Keyring unlock failed: {err}")),
            }
        });
    }

    {
        let ctx_ref = ctx.clone();
        let banner_ref = banner.clone();
        let pass_ref = vault_pass_row.clone();
        save_keyring_btn.connect_clicked(move |_| {
            let res = ctx_ref.borrow_mut().store_vault_keyring(&pass_ref.text());
            match res {
                Ok(()) => banner_ref.set_text("Saved vault passphrase to Secret Service keyring."),
                Err(err) => banner_ref.set_text(&format!("Keyring save failed: {err}")),
            }
        });
    }

    {
        let ctx_ref = ctx.clone();
        let cb = on_state_changed.clone();
        let banner_ref = banner.clone();
        lock_vault_btn.connect_clicked(move |_| {
            let res = ctx_ref.borrow_mut().lock_vault();
            match res {
                Ok(()) => {
                    banner_ref.set_text("Privacy Vault locked & memory redacted.");
                    cb();
                }
                Err(err) => banner_ref.set_text(&format!("Lock vault failed: {err}")),
            }
        });
    }

    {
        let ctx_ref = ctx.clone();
        let cb = on_state_changed.clone();
        let banner_ref = banner.clone();
        let rec_in = vault_recovery_row.clone();
        let pass_ref = vault_pass_row.clone();
        let rec_buf = recovery_output_buf;
        recover_vault_btn.connect_clicked(move |_| {
            let res = ctx_ref
                .borrow_mut()
                .recover_vault(&rec_in.text(), &pass_ref.text());
            match res {
                Ok(new_recovery) => {
                    rec_buf.set_text(&new_recovery);
                    banner_ref.set_text("Vault recovered & passphrase rotated!");
                    cb();
                }
                Err(err) => banner_ref.set_text(&format!("Recovery failed: {err}")),
            }
        });
    }

    {
        let dlg = dialog.clone();
        close_btn.connect_clicked(move |_| {
            dlg.close();
        });
    }

    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_validation_hint_distinguishes_https_loopback_and_insecure_remote() {
        assert!(format_endpoint_validation_hint("https://notes.example.com").starts_with("Valid"));
        assert!(format_endpoint_validation_hint("http://127.0.0.1:8787").starts_with("Valid"));
        assert!(format_endpoint_validation_hint("http://notes.example.com").starts_with("Invalid"));
    }
}

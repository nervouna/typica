use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::{Rc, Weak};

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use typica_linux_core::{
    AuthHttpClient, AuthTokenRecord, AuthTokenScope, AuthTokenType, CreateAuthTokenRequest,
    CreatedAuthTokenResponse, EndpointValidator, LinuxCoreError, LinuxWorkspaceState,
    RevealedAuthToken, RevokeAuthTokenResponse, TokenCreateTicket, TokenExpiryPreset,
    TokenLoadTicket, TokenRevokeTicket, current_token_epoch_ms, parse_folder_scope_csv,
};

#[derive(Debug, Clone)]
pub struct TokenRowSnapshot {
    pub record: AuthTokenRecord,
    pub status_label: String,
    pub is_active: bool,
}

#[derive(Debug, Clone)]
pub struct TokenDialogSnapshot {
    pub is_signed_in: bool,
    pub is_loading: bool,
    pub is_creating: bool,
    pub revoking_ids: BTreeSet<String>,
    pub draft_name: String,
    pub draft_token_type: AuthTokenType,
    pub draft_scopes: BTreeSet<AuthTokenScope>,
    pub draft_folder_scope_text: String,
    pub draft_expiry_preset: TokenExpiryPreset,
    pub status_message: Option<String>,
    pub error_message: Option<String>,
    pub revealed_token: Option<RevealedAuthToken>,
    pub tokens: Vec<TokenRowSnapshot>,
}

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
    fn snapshot_tokens(&self) -> TokenDialogSnapshot;
    fn tokio_handle(&self) -> tokio::runtime::Handle;
    fn update_token_inputs(
        &mut self,
        name: String,
        token_type: AuthTokenType,
        scopes: BTreeSet<AuthTokenScope>,
        folder_scope_text: String,
        expiry_preset: TokenExpiryPreset,
    );
    fn begin_load_tokens(&mut self) -> Result<TokenLoadTicket, LinuxCoreError>;
    fn finish_load_tokens(
        &mut self,
        ticket: TokenLoadTicket,
        result: Result<Vec<AuthTokenRecord>, LinuxCoreError>,
    ) -> bool;
    fn begin_create_token(
        &mut self,
        request: CreateAuthTokenRequest,
    ) -> Result<TokenCreateTicket, LinuxCoreError>;
    fn finish_create_token(
        &mut self,
        ticket: TokenCreateTicket,
        result: Result<CreatedAuthTokenResponse, LinuxCoreError>,
    ) -> Option<CreatedAuthTokenResponse>;
    fn begin_revoke_token(&mut self, token_id: &str) -> Result<TokenRevokeTicket, LinuxCoreError>;
    fn finish_revoke_token(
        &mut self,
        ticket: TokenRevokeTicket,
        result: Result<RevokeAuthTokenResponse, LinuxCoreError>,
    ) -> bool;
    fn copy_revealed_token(&mut self) -> Option<String>;
    fn clear_revealed_token(&mut self);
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
            is_signed_in: ws.is_signed_in() || ws.is_sync_configured(),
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

pub fn format_token_row_subtitle(row: &TokenRowSnapshot) -> String {
    let scopes = if row.record.scopes.is_empty() {
        "none".to_string()
    } else {
        row.record.scopes.join(", ")
    };
    let folders = match row.record.folder_scope.as_deref() {
        Some(list) if !list.is_empty() => format!("Folders: {}", list.join(", ")),
        _ => "Folders: all".to_string(),
    };
    let expiry = match row.record.expires_at {
        Some(ts) => format!("Expires at {ts} ms"),
        None => "Never expires".to_string(),
    };
    format!(
        "ID: {} · Scopes: {scopes} · {folders} · {expiry}",
        row.record.id
    )
}

pub fn build_token_row_snapshots(records: &[AuthTokenRecord]) -> Vec<TokenRowSnapshot> {
    let now = current_token_epoch_ms();
    records
        .iter()
        .map(|record| TokenRowSnapshot {
            status_label: record.status_label(now).to_string(),
            is_active: record.is_active_at(now),
            record: record.clone(),
        })
        .collect()
}

fn format_security_banner(status: &SecurityStatusSnapshot) -> String {
    let sync_status = if status.is_signed_in {
        format!(
            "Signed in ({})",
            status.signed_in_user.as_deref().unwrap_or("owner")
        )
    } else {
        "Offline".to_string()
    };
    let pin_status = if status.pin_lockout_seconds > 0 {
        format!(
            "PIN locked ({}s cooldown, {} failed)",
            status.pin_lockout_seconds, status.pin_failed_attempts
        )
    } else if status.pin_configured {
        format!(
            "PIN enabled ({} failed attempts)",
            status.pin_failed_attempts
        )
    } else {
        "PIN not configured".to_string()
    };
    let vault_status = if !status.vault_configured {
        "Vault not configured"
    } else if status.vault_unlocked {
        "Vault unlocked"
    } else {
        "Vault locked"
    };
    format!("{sync_status} · {pin_status} · {vault_status}")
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

pub fn present_auth_security_dialog<C: SecurityUiContext + 'static>(
    parent: &impl IsA<gtk4::Widget>,
    ctx: Rc<RefCell<C>>,
    on_state_changed: Rc<dyn Fn()>,
) {
    let dialog = adw::Dialog::builder()
        .title("Auth, Tokens, PIN & Privacy Vault")
        .content_width(640)
        .content_height(740)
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
    banner.set_text(&format_security_banner(&initial));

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

    let tokens_group = adw::PreferencesGroup::new();
    tokens_group.set_title("Tokens & Scoped API Keys (/v1/auth/tokens)");
    let token_name_row = adw::EntryRow::new();
    token_name_row.set_title("Token Name (e.g. Claude Desktop MCP)");

    let creatable_types = AuthTokenType::creatable();
    let type_labels: Vec<&str> = creatable_types.iter().map(|t| t.display_title()).collect();
    let token_type_dropdown = gtk4::DropDown::from_strings(&type_labels);
    let token_type_row = adw::ActionRow::new();
    token_type_row.set_title("Token Type");
    token_type_row.add_suffix(&token_type_dropdown);

    tokens_group.add(&token_name_row);
    tokens_group.add(&token_type_row);

    let mut scope_rows: Vec<(AuthTokenScope, adw::SwitchRow)> = Vec::new();
    let defaults = AuthTokenScope::default_scoped();
    for &scope in AuthTokenScope::all() {
        let row = adw::SwitchRow::new();
        row.set_title(scope.display_title());
        row.set_active(defaults.contains(&scope));
        tokens_group.add(&row);
        scope_rows.push((scope, row));
    }

    let folder_scope_row = adw::EntryRow::new();
    folder_scope_row.set_title("Folder Scope IDs (optional, comma-separated)");

    let expiry_presets = TokenExpiryPreset::all();
    let expiry_labels: Vec<&str> = expiry_presets.iter().map(|p| p.display_title()).collect();
    let token_expiry_dropdown = gtk4::DropDown::from_strings(&expiry_labels);
    let token_expiry_row = adw::ActionRow::new();
    token_expiry_row.set_title("Expiration");
    token_expiry_row.add_suffix(&token_expiry_dropdown);

    tokens_group.add(&folder_scope_row);
    tokens_group.add(&token_expiry_row);
    body.append(&tokens_group);

    let token_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let create_token_btn = gtk4::Button::with_label("Create Token");
    create_token_btn.add_css_class("suggested-action");
    let refresh_tokens_btn = gtk4::Button::with_label("Refresh Tokens");
    token_btn_row.append(&create_token_btn);
    token_btn_row.append(&refresh_tokens_btn);
    body.append(&token_btn_row);

    let token_status_banner = gtk4::Label::new(None);
    token_status_banner.set_halign(gtk4::Align::Start);
    token_status_banner.set_wrap(true);
    token_status_banner.add_css_class("typica-status-banner");
    token_status_banner.set_visible(false);
    body.append(&token_status_banner);

    let reveal_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    reveal_box.add_css_class("typica-viewer-card");
    reveal_box.set_margin_top(4);
    reveal_box.set_margin_bottom(4);
    reveal_box.set_visible(false);

    let reveal_heading = gtk4::Label::new(Some("New Token (shown once — copy now):"));
    reveal_heading.set_halign(gtk4::Align::Start);
    reveal_heading.add_css_class("heading");
    let reveal_value_label = gtk4::Label::new(None);
    reveal_value_label.set_halign(gtk4::Align::Start);
    reveal_value_label.set_wrap(true);
    reveal_value_label.set_selectable(true);
    reveal_value_label.add_css_class("typica-mono-editor");

    let reveal_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let copy_token_btn = gtk4::Button::with_label("Copy Token");
    copy_token_btn.add_css_class("suggested-action");
    let dismiss_token_btn = gtk4::Button::with_label("Dismiss");
    reveal_btn_row.append(&copy_token_btn);
    reveal_btn_row.append(&dismiss_token_btn);

    reveal_box.append(&reveal_heading);
    reveal_box.append(&reveal_value_label);
    reveal_box.append(&reveal_btn_row);
    body.append(&reveal_box);

    let tokens_heading = gtk4::Label::new(Some("Issued API / MCP / Session Tokens"));
    tokens_heading.set_halign(gtk4::Align::Start);
    tokens_heading.add_css_class("heading");
    body.append(&tokens_heading);

    let tokens_list = gtk4::ListBox::new();
    tokens_list.set_selection_mode(gtk4::SelectionMode::None);
    tokens_list.add_css_class("typica-viewer-card");
    body.append(&tokens_list);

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

    let sync_flag = Rc::new(Cell::new(false));
    let refresh_ui_cell: Rc<RefreshUiSlot> = Rc::new(RefCell::new(None));

    let trigger_revoke_token: Rc<dyn Fn(String)> = {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        Rc::new(move |token_id: String| {
            let ticket_res = ctx_ref.borrow_mut().begin_revoke_token(&token_id);
            invoke_refresh_ui(&refresh_weak);
            let Ok(ticket) = ticket_res else {
                return;
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = AuthHttpClient::new().execute_revoke_token(&ticket).await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            let on_changed_done = on_changed.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_revoke_token(ticket, res);
                    }
                    invoke_refresh_ui(&refresh_done);
                    on_changed_done();
                }
            });
        })
    };

    let trigger_load_tokens: Rc<dyn Fn()> = {
        let ctx_ref = ctx.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        Rc::new(move || {
            let snap = ctx_ref.borrow().snapshot_tokens();
            if !snap.is_signed_in {
                invoke_refresh_ui(&refresh_weak);
                return;
            }
            let ticket_res = ctx_ref.borrow_mut().begin_load_tokens();
            invoke_refresh_ui(&refresh_weak);
            let Ok(ticket) = ticket_res else {
                return;
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = AuthHttpClient::new().execute_load_tokens(&ticket).await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_load_tokens(ticket, res);
                    }
                    invoke_refresh_ui(&refresh_done);
                }
            });
        })
    };

    let refresh_ui: RefreshUiCallback = {
        let ctx_ref = ctx.clone();
        let sync_flag = sync_flag.clone();
        let tokens_group = tokens_group.clone();
        let token_name_row = token_name_row.clone();
        let token_type_dropdown = token_type_dropdown.clone();
        let scope_rows_ref = scope_rows.clone();
        let folder_scope_row = folder_scope_row.clone();
        let token_expiry_dropdown = token_expiry_dropdown.clone();
        let create_token_btn = create_token_btn.clone();
        let refresh_tokens_btn = refresh_tokens_btn.clone();
        let token_status_banner = token_status_banner.clone();
        let reveal_box = reveal_box.clone();
        let reveal_heading = reveal_heading.clone();
        let reveal_value_label = reveal_value_label.clone();
        let tokens_list = tokens_list.clone();
        let trigger_revoke = trigger_revoke_token.clone();

        Rc::new(move || {
            let snap = ctx_ref.borrow().snapshot_tokens();
            sync_flag.set(true);

            let can_manage = snap.is_signed_in;
            tokens_group.set_sensitive(can_manage && !snap.is_creating);
            create_token_btn.set_sensitive(can_manage && !snap.is_creating);
            create_token_btn.set_label(if snap.is_creating {
                "Creating..."
            } else {
                "Create Token"
            });
            refresh_tokens_btn.set_sensitive(can_manage && !snap.is_loading);
            refresh_tokens_btn.set_label(if snap.is_loading {
                "Loading..."
            } else {
                "Refresh Tokens"
            });

            if token_name_row.text().as_str() != snap.draft_name {
                token_name_row.set_text(&snap.draft_name);
            }
            if let Some(idx) = AuthTokenType::creatable()
                .iter()
                .position(|t| *t == snap.draft_token_type)
                && token_type_dropdown.selected() != idx as u32
            {
                token_type_dropdown.set_selected(idx as u32);
            }
            for (scope, row) in &scope_rows_ref {
                let active = snap.draft_scopes.contains(scope);
                if row.is_active() != active {
                    row.set_active(active);
                }
            }
            if folder_scope_row.text().as_str() != snap.draft_folder_scope_text {
                folder_scope_row.set_text(&snap.draft_folder_scope_text);
            }
            if let Some(idx) = TokenExpiryPreset::all()
                .iter()
                .position(|p| *p == snap.draft_expiry_preset)
                && token_expiry_dropdown.selected() != idx as u32
            {
                token_expiry_dropdown.set_selected(idx as u32);
            }
            sync_flag.set(false);

            if let Some(err) = snap.error_message.as_deref() {
                token_status_banner.add_css_class("typica-status-error");
                token_status_banner.set_text(err);
                token_status_banner.set_visible(true);
            } else if let Some(msg) = snap.status_message.as_deref() {
                token_status_banner.remove_css_class("typica-status-error");
                token_status_banner.set_text(msg);
                token_status_banner.set_visible(true);
            } else if !snap.is_signed_in {
                token_status_banner.remove_css_class("typica-status-error");
                token_status_banner
                    .set_text("Sign in with owner credentials to create or manage scoped tokens.");
                token_status_banner.set_visible(true);
            } else {
                token_status_banner.remove_css_class("typica-status-error");
                token_status_banner.set_text("");
                token_status_banner.set_visible(false);
            }

            if let Some(ref revealed) = snap.revealed_token {
                reveal_heading.set_text(&format!(
                    "New {} Token '{}' (shown once — copy now):",
                    revealed.token_type, revealed.name
                ));
                reveal_value_label.set_text(revealed.token());
                reveal_box.set_visible(true);
            } else {
                reveal_value_label.set_text("");
                reveal_box.set_visible(false);
            }

            clear_list_box(&tokens_list);
            if snap.tokens.is_empty() {
                let msg = if snap.is_loading {
                    "Loading tokens..."
                } else if !snap.is_signed_in {
                    "Sign in to load tokens from server."
                } else {
                    "No tokens issued yet."
                };
                let row = gtk4::ListBoxRow::new();
                let lbl = gtk4::Label::new(Some(msg));
                lbl.set_halign(gtk4::Align::Start);
                lbl.add_css_class("dim-label");
                row.set_child(Some(&lbl));
                tokens_list.append(&row);
                return;
            }

            for entry in snap.tokens {
                let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row_box.set_margin_top(6);
                row_box.set_margin_bottom(6);
                row_box.set_margin_start(8);
                row_box.set_margin_end(8);

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                text_col.set_hexpand(true);

                let title_lbl = gtk4::Label::new(Some(&format!(
                    "{} ({}) [{}]",
                    entry.record.name, entry.record.token_type, entry.status_label
                )));
                title_lbl.set_halign(gtk4::Align::Start);
                if !entry.is_active {
                    title_lbl.add_css_class("dim-label");
                }

                let sub_lbl = gtk4::Label::new(Some(&format_token_row_subtitle(&entry)));
                sub_lbl.set_halign(gtk4::Align::Start);
                sub_lbl.set_wrap(true);
                sub_lbl.set_selectable(true);
                sub_lbl.add_css_class("dim-label");

                text_col.append(&title_lbl);
                text_col.append(&sub_lbl);
                row_box.append(&text_col);

                let is_revoking = snap.revoking_ids.contains(&entry.record.id);
                let revoke_btn =
                    gtk4::Button::with_label(if is_revoking { "Revoking..." } else { "Revoke" });
                revoke_btn.set_visible(entry.is_active);
                revoke_btn.set_sensitive(entry.is_active && !is_revoking);
                {
                    let token_id = entry.record.id.clone();
                    let trig_weak = Rc::downgrade(&trigger_revoke);
                    revoke_btn.connect_clicked(move |_| {
                        if let Some(trig) = trig_weak.upgrade() {
                            trig(token_id.clone());
                        }
                    });
                }
                row_box.append(&revoke_btn);

                let list_row = gtk4::ListBoxRow::new();
                list_row.set_child(Some(&row_box));
                tokens_list.append(&list_row);
            }
        })
    };
    *refresh_ui_cell.borrow_mut() = Some(refresh_ui);

    let sync_token_inputs_to_state = {
        let sync_flag = sync_flag.clone();
        let ctx_ref = ctx.clone();
        let name_weak = glib::object::ObjectExt::downgrade(&token_name_row);
        let type_weak = glib::object::ObjectExt::downgrade(&token_type_dropdown);
        let folder_weak = glib::object::ObjectExt::downgrade(&folder_scope_row);
        let expiry_weak = glib::object::ObjectExt::downgrade(&token_expiry_dropdown);
        let scope_weaks: Vec<(AuthTokenScope, glib::WeakRef<adw::SwitchRow>)> = scope_rows
            .iter()
            .map(|(s, r)| (*s, glib::object::ObjectExt::downgrade(r)))
            .collect();
        Rc::new(move || {
            if sync_flag.get() {
                return;
            }
            let (Some(name_row), Some(type_dd), Some(folder_row), Some(expiry_dd)) = (
                name_weak.upgrade(),
                type_weak.upgrade(),
                folder_weak.upgrade(),
                expiry_weak.upgrade(),
            ) else {
                return;
            };
            let token_type = AuthTokenType::creatable()
                .get(type_dd.selected() as usize)
                .copied()
                .unwrap_or(AuthTokenType::Pat);
            let expiry = TokenExpiryPreset::all()
                .get(expiry_dd.selected() as usize)
                .copied()
                .unwrap_or(TokenExpiryPreset::Never);
            let mut scopes = BTreeSet::new();
            for (scope, weak_row) in &scope_weaks {
                if let Some(row) = weak_row.upgrade()
                    && row.is_active()
                {
                    scopes.insert(*scope);
                }
            }
            ctx_ref.borrow_mut().update_token_inputs(
                name_row.text().to_string(),
                token_type,
                scopes,
                folder_row.text().to_string(),
                expiry,
            );
        })
    };

    {
        let f = sync_token_inputs_to_state.clone();
        token_name_row.connect_changed(move |_| f());
    }
    {
        let f = sync_token_inputs_to_state.clone();
        token_type_dropdown.connect_selected_notify(move |_| f());
    }
    for (_, row) in &scope_rows {
        let f = sync_token_inputs_to_state.clone();
        row.connect_active_notify(move |_| f());
    }
    {
        let f = sync_token_inputs_to_state.clone();
        folder_scope_row.connect_changed(move |_| f());
    }
    {
        let f = sync_token_inputs_to_state.clone();
        token_expiry_dropdown.connect_selected_notify(move |_| f());
    }

    {
        let load = trigger_load_tokens.clone();
        refresh_tokens_btn.connect_clicked(move |_| load());
    }

    {
        let ctx_ref = ctx.clone();
        let sync_inputs = sync_token_inputs_to_state;
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let on_changed = on_state_changed.clone();
        let token_status_banner = token_status_banner.clone();
        create_token_btn.connect_clicked(move |_| {
            sync_inputs();
            let snap = ctx_ref.borrow().snapshot_tokens();
            let scopes: Vec<AuthTokenScope> = AuthTokenScope::all()
                .iter()
                .copied()
                .filter(|s| snap.draft_scopes.contains(s))
                .collect();
            let req = CreateAuthTokenRequest {
                name: snap.draft_name,
                token_type: snap.draft_token_type,
                scopes,
                folder_scope: parse_folder_scope_csv(&snap.draft_folder_scope_text),
                expires_in_seconds: snap.draft_expiry_preset.seconds(),
                expires_at: None,
            };
            let ticket_res = ctx_ref.borrow_mut().begin_create_token(req);
            invoke_refresh_ui(&refresh_weak);
            let ticket = match ticket_res {
                Ok(t) => t,
                Err(err) => {
                    token_status_banner.add_css_class("typica-status-error");
                    token_status_banner.set_text(&err.to_string());
                    token_status_banner.set_visible(true);
                    return;
                }
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = AuthHttpClient::new().execute_create_token(&ticket).await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            let on_changed_done = on_changed.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_create_token(ticket, res);
                    }
                    invoke_refresh_ui(&refresh_done);
                    on_changed_done();
                }
            });
        });
    }

    {
        let ctx_ref = ctx.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        copy_token_btn.connect_clicked(move |btn| {
            if let Some(tok) = ctx_ref.borrow_mut().copy_revealed_token() {
                btn.clipboard().set_text(&tok);
            }
            invoke_refresh_ui(&refresh_weak);
        });
    }

    {
        let ctx_ref = ctx.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        dismiss_token_btn.connect_clicked(move |_| {
            ctx_ref.borrow_mut().clear_revealed_token();
            invoke_refresh_ui(&refresh_weak);
        });
    }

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
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let load_tokens = trigger_load_tokens.clone();
        login_btn.connect_clicked(move |_| {
            let res =
                ctx_ref
                    .borrow_mut()
                    .login_password(&ep_ref.text(), &u_ref.text(), &p_ref.text());
            match res {
                Ok(user) => {
                    p_ref.set_text("");
                    banner_ref.set_text(&format!("Signed in as {user}"));
                    invoke_refresh_ui(&refresh_weak);
                    load_tokens();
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
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let load_tokens = trigger_load_tokens.clone();
        pat_btn.connect_clicked(move |_| {
            let res = ctx_ref
                .borrow_mut()
                .configure_pat(&ep_ref.text(), &pat_ref.text());
            match res {
                Ok(()) => {
                    pat_ref.set_text("");
                    banner_ref.set_text("PAT stored in Secret Service keyring & sync configured.");
                    invoke_refresh_ui(&refresh_weak);
                    load_tokens();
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
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        logout_btn.connect_clicked(move |_| {
            let res = ctx_ref.borrow_mut().logout();
            match res {
                Ok(()) => {
                    banner_ref.set_text("Signed out and cleared bearer token from keyring.");
                    invoke_refresh_ui(&refresh_weak);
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
        let dlg_weak = glib::object::ObjectExt::downgrade(&dialog);
        let ctx_ref = ctx.clone();
        close_btn.connect_clicked(move |_| {
            if let Ok(mut guard) = ctx_ref.try_borrow_mut() {
                guard.clear_revealed_token();
            }
            if let Some(dlg) = dlg_weak.upgrade() {
                dlg.close();
            }
        });
    }

    {
        let ctx_ref = ctx.clone();
        let refresh_cell = refresh_ui_cell.clone();
        let tokens_list_weak = glib::object::ObjectExt::downgrade(&tokens_list);
        let reveal_val_weak = glib::object::ObjectExt::downgrade(&reveal_value_label);
        dialog.connect_closed(move |_| {
            if let Ok(mut guard) = ctx_ref.try_borrow_mut() {
                guard.clear_revealed_token();
            }
            if let Some(lbl) = reveal_val_weak.upgrade() {
                lbl.set_text("");
            }
            if let Some(list) = tokens_list_weak.upgrade() {
                clear_list_box(&list);
            }
            *refresh_cell.borrow_mut() = None;
        });
    }

    invoke_refresh_ui(&Rc::downgrade(&refresh_ui_cell));
    dialog.present(Some(parent));
    trigger_load_tokens();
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

    #[test]
    fn token_row_snapshots_label_active_revoked_and_expired_with_scopes_and_folders() {
        let records = vec![
            AuthTokenRecord {
                id: "tok_live".to_string(),
                name: "MCP Reader".to_string(),
                token_type: "mcp".to_string(),
                scopes: vec!["items:read".to_string(), "search".to_string()],
                folder_scope: Some(vec!["fld_inbox".to_string()]),
                expires_at: None,
                last_used_at: None,
                revoked_at: None,
                created_at: 1_700_000_000_000,
            },
            AuthTokenRecord {
                id: "tok_rev".to_string(),
                name: "Old PAT".to_string(),
                token_type: "pat".to_string(),
                scopes: vec!["items:read".to_string()],
                folder_scope: None,
                expires_at: None,
                last_used_at: None,
                revoked_at: Some(1_700_000_100_000),
                created_at: 1_700_000_000_000,
            },
            AuthTokenRecord {
                id: "tok_exp".to_string(),
                name: "Temp Key".to_string(),
                token_type: "pat".to_string(),
                scopes: vec!["ai:read".to_string()],
                folder_scope: None,
                expires_at: Some(1_700_000_050_000),
                last_used_at: None,
                revoked_at: None,
                created_at: 1_700_000_000_000,
            },
        ];
        let rows = build_token_row_snapshots(&records);
        assert_eq!(rows[0].status_label, "Active");
        assert!(rows[0].is_active);
        let sub = format_token_row_subtitle(&rows[0]);
        assert!(sub.contains("Scopes: items:read, search"));
        assert!(sub.contains("Folders: fld_inbox"));
        assert!(sub.contains("Never expires"));
        assert_eq!(rows[1].status_label, "Revoked");
        assert!(!rows[1].is_active);
        assert_eq!(rows[2].status_label, "Expired");
        assert!(!rows[2].is_active);
    }
}

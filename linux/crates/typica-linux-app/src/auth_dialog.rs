use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::{Rc, Weak};

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use typica_linux_core::{
    AuthHttpClient, AuthTokenRecord, AuthTokenScope, AuthTokenType, ChangePasswordRequest,
    ChangePasswordResponse, CreateAuthTokenRequest, CreatedAuthTokenResponse, EndpointValidator,
    LinuxCoreError, LinuxSyncRunner, LinuxVaultRotationRunner, LinuxWorkspaceState,
    PasskeyLoadTicket, PasskeyRecord, PasskeyRevokeTicket, PasswordChangeTicket, RevealedAuthToken,
    RevokeAuthTokenResponse, RevokePasskeyResponse, SyncReport, SyncRunOutcome, TokenCreateTicket,
    TokenExpiryPreset, TokenLoadTicket, TokenRevokeTicket, VaultRotationExecution,
    VaultRotationOutcome, current_token_epoch_ms, parse_folder_scope_csv,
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

#[derive(Debug, Clone)]
pub struct PasskeyRowSnapshot {
    pub record: PasskeyRecord,
    pub subtitle: String,
}

#[derive(Debug, Clone)]
pub struct PasskeyDialogSnapshot {
    pub is_signed_in: bool,
    pub is_loading: bool,
    pub revoking_ids: BTreeSet<String>,
    pub status_message: Option<String>,
    pub error_message: Option<String>,
    pub passkeys: Vec<PasskeyRowSnapshot>,
}

#[derive(Debug, Clone)]
pub struct PasswordRotationSnapshot {
    pub is_signed_in: bool,
    pub is_rotating: bool,
    pub revoke_other_sessions: bool,
    pub status_message: Option<String>,
    pub error_message: Option<String>,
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
    fn unlock_vault_recovery(&mut self, recovery: &str) -> Result<bool, String>;
    fn begin_recover_vault(
        &mut self,
        recovery: &str,
        new_pass: &str,
    ) -> Result<LinuxVaultRotationRunner, LinuxCoreError>;
    fn finish_recover_vault(
        &mut self,
        execution: VaultRotationExecution,
    ) -> Result<VaultRotationOutcome, LinuxCoreError>;
    fn take_pending_vault_rotation_outcome(&mut self) -> Option<VaultRotationOutcome>;
    fn begin_sync_now(&mut self) -> Result<LinuxSyncRunner, LinuxCoreError>;
    fn finish_sync_now(
        &mut self,
        outcome: Result<SyncRunOutcome, LinuxCoreError>,
    ) -> Result<SyncReport, LinuxCoreError>;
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
    fn snapshot_passkeys(&self) -> PasskeyDialogSnapshot;
    fn begin_load_passkeys(&mut self) -> Result<PasskeyLoadTicket, LinuxCoreError>;
    fn finish_load_passkeys(
        &mut self,
        ticket: PasskeyLoadTicket,
        result: Result<Vec<PasskeyRecord>, LinuxCoreError>,
    ) -> bool;
    fn begin_revoke_passkey(
        &mut self,
        credential_id: &str,
    ) -> Result<PasskeyRevokeTicket, LinuxCoreError>;
    fn finish_revoke_passkey(
        &mut self,
        ticket: PasskeyRevokeTicket,
        result: Result<RevokePasskeyResponse, LinuxCoreError>,
    ) -> bool;
    fn snapshot_password_rotation(&self) -> PasswordRotationSnapshot;
    fn set_revoke_other_sessions(&mut self, revoke_other_sessions: bool);
    fn begin_change_password(
        &mut self,
        request: ChangePasswordRequest,
    ) -> Result<PasswordChangeTicket, LinuxCoreError>;
    fn finish_change_password(
        &mut self,
        ticket: PasswordChangeTicket,
        result: Result<ChangePasswordResponse, LinuxCoreError>,
    ) -> Option<ChangePasswordResponse>;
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
    pub vault_rotating: bool,
    pub app_locked: bool,
    pub sync_in_flight: bool,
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
            vault_rotating: ws.is_vault_rotation_in_progress(),
            app_locked: ws.is_app_locked(),
            sync_in_flight: false,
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

pub fn format_passkey_row_subtitle(record: &PasskeyRecord) -> String {
    let transports = if record.transports.is_empty() {
        "none".to_string()
    } else {
        record.transports.join(", ")
    };
    let last_used = match record.last_used_at {
        Some(ts) => format!("{ts} ms"),
        None => "Never".to_string(),
    };
    format!(
        "ID: {} · Transports: {transports} · Created: {} ms · Last used: {last_used}",
        record.credential_id, record.created_at
    )
}

pub fn build_passkey_row_snapshots(records: &[PasskeyRecord]) -> Vec<PasskeyRowSnapshot> {
    records
        .iter()
        .map(|record| PasskeyRowSnapshot {
            subtitle: format_passkey_row_subtitle(record),
            record: record.clone(),
        })
        .collect()
}

pub fn validate_password_rotation_inputs(
    current_password: &str,
    new_password: &str,
    confirm_password: &str,
    revoke_other_sessions: bool,
) -> Result<ChangePasswordRequest, String> {
    if new_password != confirm_password {
        return Err("New password and confirmation do not match.".to_string());
    }
    let req = ChangePasswordRequest::new(current_password, new_password, revoke_other_sessions);
    req.validate().map_err(|e| e.to_string())?;
    Ok(req)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthSessionKey {
    pub is_signed_in: bool,
    pub endpoint_url: String,
    pub signed_in_user: Option<String>,
}

impl AuthSessionKey {
    pub fn from_status(status: &SecurityStatusSnapshot) -> Self {
        if !status.is_signed_in || status.app_locked {
            return Self {
                is_signed_in: false,
                endpoint_url: String::new(),
                signed_in_user: None,
            };
        }
        let normalized_endpoint = EndpointValidator::normalize(status.endpoint_url.trim())
            .unwrap_or_else(|_| status.endpoint_url.trim().to_string());
        Self {
            is_signed_in: true,
            endpoint_url: normalized_endpoint,
            signed_in_user: status.signed_in_user.clone(),
        }
    }
}

pub fn should_clear_password_rotation_inputs(
    previous: Option<&AuthSessionKey>,
    status: &SecurityStatusSnapshot,
    pw_snap: &PasswordRotationSnapshot,
) -> (bool, AuthSessionKey) {
    let current = AuthSessionKey::from_status(status);
    let clear = status.app_locked
        || !status.is_signed_in
        || !pw_snap.is_signed_in
        || previous.is_some_and(|prev| prev != &current);
    (clear, current)
}

fn clear_password_rotation_entries(
    current_password_row: &adw::PasswordEntryRow,
    new_password_row: &adw::PasswordEntryRow,
    confirm_password_row: &adw::PasswordEntryRow,
) {
    current_password_row.set_text("");
    new_password_row.set_text("");
    confirm_password_row.set_text("");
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
    } else if status.vault_rotating {
        "Vault rotating..."
    } else if status.vault_unlocked {
        "Vault unlocked"
    } else {
        "Vault locked"
    };
    format!("{sync_status} · {pin_status} · {vault_status}")
}

pub fn format_recovery_unlock_banner(unlocked: bool) -> &'static str {
    if unlocked {
        "Privacy Vault unlocked with recovery key."
    } else {
        "Incorrect Privacy Vault recovery key."
    }
}

pub fn format_rotation_status_banner(outcome: &VaultRotationOutcome) -> String {
    if outcome.incomplete_remote_rotation {
        format!(
            "Vault passphrase rotated; {} rekeyed item(s) pending Sync push. Save your new recovery key and run Sync.",
            outcome.pending_outbox
        )
    } else if outcome.synced_remote {
        format!(
            "Vault recovered, rotated & synced ({} item(s), {} revision(s)). Save your new recovery key!",
            outcome.rekeyed_items, outcome.rekeyed_revisions_count
        )
    } else {
        "Vault recovered & passphrase rotated locally. Save your new recovery key!".to_string()
    }
}

pub fn format_incomplete_rotation_guidance(outcome: &VaultRotationOutcome) -> Option<String> {
    if !outcome.incomplete_remote_rotation {
        return None;
    }
    let detail = outcome
        .push_error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!(" ({s})"))
        .unwrap_or_default();
    Some(format!(
        "Incomplete remote rotation: local and server vault credentials rotated, but {} rekeyed item(s) remain in the outbox{detail}. Save your new recovery key above and click \"Sync Rekeyed Items Now\" to finish pushing rekeyed items.",
        outcome.pending_outbox
    ))
}

pub fn format_rotation_recovery_output(outcome: &VaultRotationOutcome) -> String {
    let summary = if outcome.incomplete_remote_rotation {
        format!(
            "Status: Credentials rotated; {} rekeyed item(s) pending Sync push.",
            outcome.pending_outbox
        )
    } else if outcome.synced_remote {
        format!(
            "Status: Rotated and synced {} item(s), {} revision(s).",
            outcome.rekeyed_items, outcome.rekeyed_revisions_count
        )
    } else {
        format!(
            "Status: Rotated local vault credentials ({} item(s)).",
            outcome.rekeyed_items
        )
    };
    format!(
        "{summary}\n\nNew 24-Word Recovery Key:\n{}\n\nNew Base32 Recovery Key:\n{}",
        outcome.recovery_words.join(" "),
        outcome.recovery_base32_grouped
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRotationBannerState {
    pub recovery_output: String,
    pub status_banner: String,
    pub incomplete_guidance: Option<String>,
}

pub fn consume_pending_rotation_presentation<C: SecurityUiContext>(
    ctx: &mut C,
) -> Option<PendingRotationBannerState> {
    if ctx.snapshot_status().app_locked {
        return None;
    }
    let outcome = ctx.take_pending_vault_rotation_outcome()?;
    Some(PendingRotationBannerState {
        recovery_output: format_rotation_recovery_output(&outcome),
        status_banner: format_rotation_status_banner(&outcome),
        incomplete_guidance: format_incomplete_rotation_guidance(&outcome),
    })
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

    let passkeys_heading = gtk4::Label::new(Some("Enrolled Passkeys (/v1/auth/passkeys)"));
    passkeys_heading.set_halign(gtk4::Align::Start);
    passkeys_heading.add_css_class("heading");
    body.append(&passkeys_heading);

    let passkey_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let refresh_passkeys_btn = gtk4::Button::with_label("Refresh Passkeys");
    passkey_btn_row.append(&refresh_passkeys_btn);
    body.append(&passkey_btn_row);

    let passkey_status_banner = gtk4::Label::new(None);
    passkey_status_banner.set_halign(gtk4::Align::Start);
    passkey_status_banner.set_wrap(true);
    passkey_status_banner.add_css_class("typica-status-banner");
    passkey_status_banner.set_visible(false);
    body.append(&passkey_status_banner);

    let passkeys_list = gtk4::ListBox::new();
    passkeys_list.set_selection_mode(gtk4::SelectionMode::None);
    passkeys_list.add_css_class("typica-viewer-card");
    body.append(&passkeys_list);

    let password_group = adw::PreferencesGroup::new();
    password_group.set_title("Rotate Owner Password (/v1/auth/password)");
    let current_password_row = adw::PasswordEntryRow::new();
    current_password_row.set_title("Current Password");
    let new_password_row = adw::PasswordEntryRow::new();
    new_password_row.set_title("New Password (8+ chars)");
    let confirm_password_row = adw::PasswordEntryRow::new();
    confirm_password_row.set_title("Confirm New Password");
    let revoke_sessions_row = adw::SwitchRow::new();
    revoke_sessions_row.set_title("Revoke Other Active Sessions");
    revoke_sessions_row.set_active(true);
    password_group.add(&current_password_row);
    password_group.add(&new_password_row);
    password_group.add(&confirm_password_row);
    password_group.add(&revoke_sessions_row);
    body.append(&password_group);

    let password_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let rotate_password_btn = gtk4::Button::with_label("Rotate Owner Password");
    rotate_password_btn.add_css_class("suggested-action");
    password_btn_row.append(&rotate_password_btn);
    body.append(&password_btn_row);

    let password_status_banner = gtk4::Label::new(None);
    password_status_banner.set_halign(gtk4::Align::Start);
    password_status_banner.set_wrap(true);
    password_status_banner.add_css_class("typica-status-banner");
    password_status_banner.set_visible(false);
    body.append(&password_status_banner);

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
    let vault_recovery_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let unlock_recovery_btn = gtk4::Button::with_label("Unlock with Recovery Key");
    let recover_vault_btn = gtk4::Button::with_label("Recover & Rotate Passphrase");
    vault_btn_row.append(&setup_vault_btn);
    vault_btn_row.append(&unlock_vault_btn);
    vault_btn_row.append(&keyring_unlock_btn);
    vault_btn_row.append(&save_keyring_btn);
    vault_btn_row.append(&lock_vault_btn);
    vault_recovery_btn_row.append(&unlock_recovery_btn);
    vault_recovery_btn_row.append(&recover_vault_btn);

    let incomplete_rotation_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    incomplete_rotation_box.add_css_class("typica-viewer-card");
    incomplete_rotation_box.set_visible(false);
    let incomplete_rotation_heading = gtk4::Label::new(Some("Incomplete Remote Rotation"));
    incomplete_rotation_heading.set_halign(gtk4::Align::Start);
    incomplete_rotation_heading.add_css_class("heading");
    let incomplete_rotation_label = gtk4::Label::new(None);
    incomplete_rotation_label.set_halign(gtk4::Align::Start);
    incomplete_rotation_label.set_wrap(true);
    incomplete_rotation_label.add_css_class("typica-status-error");
    let incomplete_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let retry_sync_btn = gtk4::Button::with_label("Sync Rekeyed Items Now");
    retry_sync_btn.add_css_class("suggested-action");
    let dismiss_incomplete_btn = gtk4::Button::with_label("Dismiss");
    incomplete_btn_row.append(&retry_sync_btn);
    incomplete_btn_row.append(&dismiss_incomplete_btn);
    incomplete_rotation_box.append(&incomplete_rotation_heading);
    incomplete_rotation_box.append(&incomplete_rotation_label);
    incomplete_rotation_box.append(&incomplete_btn_row);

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
    body.append(&vault_recovery_btn_row);
    body.append(&incomplete_rotation_box);
    body.append(&recovery_output_view);

    let scroller = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&body)
        .build();
    toolbar_view.set_content(Some(&scroller));
    dialog.set_child(Some(&toolbar_view));

    let sync_flag = Rc::new(Cell::new(false));
    let incomplete_rotation_msg: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let last_auth_session: Rc<RefCell<Option<AuthSessionKey>>> = Rc::new(RefCell::new(None));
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

    let trigger_revoke_passkey: Rc<dyn Fn(String)> = {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        Rc::new(move |credential_id: String| {
            let ticket_res = ctx_ref.borrow_mut().begin_revoke_passkey(&credential_id);
            invoke_refresh_ui(&refresh_weak);
            let Ok(ticket) = ticket_res else {
                return;
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = AuthHttpClient::new().execute_revoke_passkey(&ticket).await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            let on_changed_done = on_changed.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_revoke_passkey(ticket, res);
                    }
                    invoke_refresh_ui(&refresh_done);
                    on_changed_done();
                }
            });
        })
    };

    let trigger_load_passkeys: Rc<dyn Fn()> = {
        let ctx_ref = ctx.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        Rc::new(move || {
            let snap = ctx_ref.borrow().snapshot_passkeys();
            if !snap.is_signed_in {
                invoke_refresh_ui(&refresh_weak);
                return;
            }
            let ticket_res = ctx_ref.borrow_mut().begin_load_passkeys();
            invoke_refresh_ui(&refresh_weak);
            let Ok(ticket) = ticket_res else {
                return;
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = AuthHttpClient::new().execute_load_passkeys(&ticket).await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_load_passkeys(ticket, res);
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
        let refresh_passkeys_btn = refresh_passkeys_btn.clone();
        let passkey_status_banner = passkey_status_banner.clone();
        let passkeys_list = passkeys_list.clone();
        let trigger_revoke_pk = trigger_revoke_passkey.clone();
        let password_group = password_group.clone();
        let current_password_row = current_password_row.clone();
        let new_password_row = new_password_row.clone();
        let confirm_password_row = confirm_password_row.clone();
        let revoke_sessions_row = revoke_sessions_row.clone();
        let rotate_password_btn = rotate_password_btn.clone();
        let password_status_banner = password_status_banner.clone();
        let login_btn_ref = login_btn.clone();
        let pat_btn_ref = pat_btn.clone();
        let logout_btn_ref = logout_btn.clone();
        let setup_vault_btn_ref = setup_vault_btn.clone();
        let unlock_vault_btn_ref = unlock_vault_btn.clone();
        let keyring_unlock_btn_ref = keyring_unlock_btn.clone();
        let save_keyring_btn_ref = save_keyring_btn.clone();
        let unlock_recovery_btn_ref = unlock_recovery_btn.clone();
        let recover_vault_btn_ref = recover_vault_btn.clone();
        let incomplete_msg_ref = incomplete_rotation_msg.clone();
        let incomplete_box_ref = incomplete_rotation_box.clone();
        let incomplete_label_ref = incomplete_rotation_label.clone();
        let retry_sync_btn_ref = retry_sync_btn.clone();
        let banner_ref = banner.clone();
        let rec_buf_ref = recovery_output_buf.clone();
        let last_auth_session_ref = last_auth_session;

        Rc::new(move || {
            let status = ctx_ref.borrow().snapshot_status();
            let snap = ctx_ref.borrow().snapshot_tokens();
            let passkey_snap = ctx_ref.borrow().snapshot_passkeys();
            let pw_snap = ctx_ref.borrow().snapshot_password_rotation();
            sync_flag.set(true);

            let (clear_pw_inputs, next_auth_session) = {
                let prev = last_auth_session_ref.borrow();
                should_clear_password_rotation_inputs(prev.as_ref(), &status, &pw_snap)
            };
            *last_auth_session_ref.borrow_mut() = Some(next_auth_session);

            if status.app_locked {
                rec_buf_ref.set_text("");
                *incomplete_msg_ref.borrow_mut() = None;
            } else if let Some(presented) = {
                let mut guard = ctx_ref.borrow_mut();
                consume_pending_rotation_presentation(&mut *guard)
            } {
                rec_buf_ref.set_text(&presented.recovery_output);
                *incomplete_msg_ref.borrow_mut() = presented.incomplete_guidance;
                banner_ref.set_text(&presented.status_banner);
            }
            if clear_pw_inputs {
                clear_password_rotation_entries(
                    &current_password_row,
                    &new_password_row,
                    &confirm_password_row,
                );
            }

            let rotating = status.vault_rotating;
            login_btn_ref.set_sensitive(!rotating && !status.app_locked);
            pat_btn_ref.set_sensitive(!rotating && !status.app_locked);
            logout_btn_ref.set_sensitive(!rotating && !status.app_locked);
            setup_vault_btn_ref.set_sensitive(!rotating && !status.app_locked);
            unlock_vault_btn_ref.set_sensitive(!rotating && !status.app_locked);
            keyring_unlock_btn_ref.set_sensitive(!rotating && !status.app_locked);
            save_keyring_btn_ref.set_sensitive(!rotating && !status.app_locked);
            unlock_recovery_btn_ref.set_sensitive(
                status.vault_configured
                    && !status.vault_unlocked
                    && !rotating
                    && !status.app_locked,
            );
            recover_vault_btn_ref.set_sensitive(!rotating && !status.app_locked);
            recover_vault_btn_ref.set_label(if rotating {
                "Rotating..."
            } else {
                "Recover & Rotate Passphrase"
            });

            if let Some(ref msg) = *incomplete_msg_ref.borrow()
                && !status.app_locked
            {
                incomplete_label_ref.set_text(msg);
                incomplete_box_ref.set_visible(true);
            } else {
                incomplete_label_ref.set_text("");
                incomplete_box_ref.set_visible(false);
            }
            retry_sync_btn_ref.set_sensitive(
                status.is_signed_in && !status.sync_in_flight && !rotating && !status.app_locked,
            );
            retry_sync_btn_ref.set_label(if status.sync_in_flight {
                "Syncing..."
            } else {
                "Sync Rekeyed Items Now"
            });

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
            if revoke_sessions_row.is_active() != pw_snap.revoke_other_sessions {
                revoke_sessions_row.set_active(pw_snap.revoke_other_sessions);
            }
            sync_flag.set(false);

            refresh_passkeys_btn.set_sensitive(
                passkey_snap.is_signed_in && !passkey_snap.is_loading && !status.app_locked,
            );
            refresh_passkeys_btn.set_label(if passkey_snap.is_loading {
                "Loading..."
            } else {
                "Refresh Passkeys"
            });

            if let Some(err) = passkey_snap.error_message.as_deref() {
                passkey_status_banner.add_css_class("typica-status-error");
                passkey_status_banner.set_text(err);
                passkey_status_banner.set_visible(true);
            } else if let Some(msg) = passkey_snap.status_message.as_deref() {
                passkey_status_banner.remove_css_class("typica-status-error");
                passkey_status_banner.set_text(msg);
                passkey_status_banner.set_visible(true);
            } else if !passkey_snap.is_signed_in {
                passkey_status_banner.remove_css_class("typica-status-error");
                passkey_status_banner
                    .set_text("Sign in with owner credentials to view or revoke passkeys.");
                passkey_status_banner.set_visible(true);
            } else {
                passkey_status_banner.remove_css_class("typica-status-error");
                passkey_status_banner.set_text("");
                passkey_status_banner.set_visible(false);
            }

            clear_list_box(&passkeys_list);
            if passkey_snap.passkeys.is_empty() {
                let msg = if passkey_snap.is_loading {
                    "Loading passkeys..."
                } else if !passkey_snap.is_signed_in {
                    "Sign in to load passkeys from server."
                } else {
                    "No passkeys enrolled yet."
                };
                let row = gtk4::ListBoxRow::new();
                let lbl = gtk4::Label::new(Some(msg));
                lbl.set_halign(gtk4::Align::Start);
                lbl.add_css_class("dim-label");
                row.set_child(Some(&lbl));
                passkeys_list.append(&row);
            } else {
                for entry in passkey_snap.passkeys {
                    let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    row_box.set_margin_top(6);
                    row_box.set_margin_bottom(6);
                    row_box.set_margin_start(8);
                    row_box.set_margin_end(8);

                    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                    text_col.set_hexpand(true);

                    let title_text = if entry.record.device_name.trim().is_empty() {
                        "Enrolled Passkey"
                    } else {
                        entry.record.device_name.as_str()
                    };
                    let title_lbl = gtk4::Label::new(Some(title_text));
                    title_lbl.set_halign(gtk4::Align::Start);

                    let sub_lbl = gtk4::Label::new(Some(&entry.subtitle));
                    sub_lbl.set_halign(gtk4::Align::Start);
                    sub_lbl.set_wrap(true);
                    sub_lbl.set_selectable(true);
                    sub_lbl.add_css_class("dim-label");

                    text_col.append(&title_lbl);
                    text_col.append(&sub_lbl);
                    row_box.append(&text_col);

                    let is_revoking = passkey_snap
                        .revoking_ids
                        .contains(&entry.record.credential_id);
                    let revoke_btn = gtk4::Button::with_label(if is_revoking {
                        "Revoking..."
                    } else {
                        "Revoke"
                    });
                    revoke_btn.add_css_class("destructive-action");
                    revoke_btn.set_sensitive(!is_revoking && !status.app_locked && !rotating);
                    {
                        let cred_id = entry.record.credential_id.clone();
                        let trig_weak = Rc::downgrade(&trigger_revoke_pk);
                        revoke_btn.connect_clicked(move |_| {
                            if let Some(trig) = trig_weak.upgrade() {
                                trig(cred_id.clone());
                            }
                        });
                    }
                    row_box.append(&revoke_btn);

                    let list_row = gtk4::ListBoxRow::new();
                    list_row.set_child(Some(&row_box));
                    passkeys_list.append(&list_row);
                }
            }

            let can_rotate_pw =
                pw_snap.is_signed_in && !pw_snap.is_rotating && !status.app_locked && !rotating;
            password_group.set_sensitive(can_rotate_pw);
            rotate_password_btn.set_sensitive(can_rotate_pw);
            rotate_password_btn.set_label(if pw_snap.is_rotating {
                "Rotating..."
            } else {
                "Rotate Owner Password"
            });

            if let Some(err) = pw_snap.error_message.as_deref() {
                password_status_banner.add_css_class("typica-status-error");
                password_status_banner.set_text(err);
                password_status_banner.set_visible(true);
            } else if let Some(msg) = pw_snap.status_message.as_deref() {
                password_status_banner.remove_css_class("typica-status-error");
                password_status_banner.set_text(msg);
                password_status_banner.set_visible(true);
            } else if !pw_snap.is_signed_in {
                password_status_banner.remove_css_class("typica-status-error");
                password_status_banner
                    .set_text("Sign in with an owner session to rotate your owner password.");
                password_status_banner.set_visible(true);
            } else {
                password_status_banner.remove_css_class("typica-status-error");
                password_status_banner.set_text("");
                password_status_banner.set_visible(false);
            }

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
        let load_pk = trigger_load_passkeys.clone();
        refresh_passkeys_btn.connect_clicked(move |_| load_pk());
    }

    {
        let sync_flag = sync_flag.clone();
        let ctx_ref = ctx.clone();
        revoke_sessions_row.connect_active_notify(move |row| {
            if sync_flag.get() {
                return;
            }
            ctx_ref
                .borrow_mut()
                .set_revoke_other_sessions(row.is_active());
        });
    }

    {
        let ctx_ref = ctx.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let on_changed = on_state_changed.clone();
        let cur_row = current_password_row.clone();
        let new_row = new_password_row.clone();
        let confirm_row = confirm_password_row.clone();
        let revoke_row = revoke_sessions_row.clone();
        let pw_banner = password_status_banner.clone();
        rotate_password_btn.connect_clicked(move |_| {
            let current = cur_row.text().to_string();
            let next = new_row.text().to_string();
            let confirm = confirm_row.text().to_string();
            let revoke_others = revoke_row.is_active();
            let req =
                match validate_password_rotation_inputs(&current, &next, &confirm, revoke_others) {
                    Ok(r) => r,
                    Err(msg) => {
                        pw_banner.add_css_class("typica-status-error");
                        pw_banner.set_text(&msg);
                        pw_banner.set_visible(true);
                        return;
                    }
                };
            let ticket_res = ctx_ref.borrow_mut().begin_change_password(req);
            invoke_refresh_ui(&refresh_weak);
            let Ok(ticket) = ticket_res else {
                return;
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = AuthHttpClient::new().execute_change_password(&ticket).await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            let on_changed_done = on_changed.clone();
            let cur_done = cur_row.clone();
            let new_done = new_row.clone();
            let confirm_done = confirm_row.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    let rotated = if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_change_password(ticket, res).is_some()
                    } else {
                        false
                    };
                    let app_locked = ctx_done.borrow().snapshot_status().app_locked;
                    if rotated || app_locked {
                        clear_password_rotation_entries(&cur_done, &new_done, &confirm_done);
                    }
                    invoke_refresh_ui(&refresh_done);
                    on_changed_done();
                }
            });
        });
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
        let cur_pw_ref = current_password_row.clone();
        let new_pw_ref = new_password_row.clone();
        let confirm_pw_ref = confirm_password_row.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let load_tokens = trigger_load_tokens.clone();
        let load_passkeys = trigger_load_passkeys.clone();
        login_btn.connect_clicked(move |_| {
            let res =
                ctx_ref
                    .borrow_mut()
                    .login_password(&ep_ref.text(), &u_ref.text(), &p_ref.text());
            match res {
                Ok(user) => {
                    p_ref.set_text("");
                    clear_password_rotation_entries(&cur_pw_ref, &new_pw_ref, &confirm_pw_ref);
                    banner_ref.set_text(&format!("Signed in as {user}"));
                    invoke_refresh_ui(&refresh_weak);
                    load_tokens();
                    load_passkeys();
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
        let cur_pw_ref = current_password_row.clone();
        let new_pw_ref = new_password_row.clone();
        let confirm_pw_ref = confirm_password_row.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let load_tokens = trigger_load_tokens.clone();
        let load_passkeys = trigger_load_passkeys.clone();
        pat_btn.connect_clicked(move |_| {
            let res = ctx_ref
                .borrow_mut()
                .configure_pat(&ep_ref.text(), &pat_ref.text());
            match res {
                Ok(()) => {
                    pat_ref.set_text("");
                    clear_password_rotation_entries(&cur_pw_ref, &new_pw_ref, &confirm_pw_ref);
                    banner_ref.set_text("PAT stored in Secret Service keyring & sync configured.");
                    invoke_refresh_ui(&refresh_weak);
                    load_tokens();
                    load_passkeys();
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
        let cur_pw_ref = current_password_row.clone();
        let new_pw_ref = new_password_row.clone();
        let confirm_pw_ref = confirm_password_row.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        logout_btn.connect_clicked(move |_| {
            let res = ctx_ref.borrow_mut().logout();
            match res {
                Ok(()) => {
                    clear_password_rotation_entries(&cur_pw_ref, &new_pw_ref, &confirm_pw_ref);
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
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        setup_vault_btn.connect_clicked(move |_| {
            let res = ctx_ref.borrow_mut().setup_vault(&p1.text(), &p2.text());
            match res {
                Ok(recovery_info) => {
                    rec_buf.set_text(&recovery_info);
                    banner_ref.set_text("Privacy Vault created. Save your recovery key!");
                    invoke_refresh_ui(&refresh_weak);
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
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        unlock_vault_btn.connect_clicked(move |_| {
            let res = ctx_ref.borrow_mut().unlock_vault(&pass_ref.text());
            match res {
                Ok(true) => {
                    banner_ref.set_text("Privacy Vault unlocked.");
                    invoke_refresh_ui(&refresh_weak);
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
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        keyring_unlock_btn.connect_clicked(move |_| {
            let res = ctx_ref.borrow_mut().unlock_vault_keyring();
            match res {
                Ok(true) => {
                    banner_ref.set_text("Privacy Vault unlocked via Secret Service keyring.");
                    invoke_refresh_ui(&refresh_weak);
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
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        lock_vault_btn.connect_clicked(move |_| {
            let res = ctx_ref.borrow_mut().lock_vault();
            match res {
                Ok(()) => {
                    banner_ref.set_text("Privacy Vault locked & memory redacted.");
                    invoke_refresh_ui(&refresh_weak);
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
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        unlock_recovery_btn.connect_clicked(move |_| {
            let res = ctx_ref.borrow_mut().unlock_vault_recovery(&rec_in.text());
            match res {
                Ok(unlocked) => {
                    if unlocked {
                        rec_in.set_text("");
                    }
                    banner_ref.set_text(format_recovery_unlock_banner(unlocked));
                    invoke_refresh_ui(&refresh_weak);
                    if unlocked {
                        cb();
                    }
                }
                Err(err) => banner_ref.set_text(&format!("Recovery key unlock failed: {err}")),
            }
        });
    }

    {
        let ctx_ref = ctx.clone();
        let cb = on_state_changed.clone();
        let banner_ref = banner.clone();
        let rec_in = vault_recovery_row.clone();
        let pass_ref = vault_pass_row.clone();
        let rec_buf = recovery_output_buf.clone();
        let incomplete_ref = incomplete_rotation_msg.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        recover_vault_btn.connect_clicked(move |_| {
            let runner_res = ctx_ref
                .borrow_mut()
                .begin_recover_vault(&rec_in.text(), &pass_ref.text());
            invoke_refresh_ui(&refresh_weak);
            let runner = match runner_res {
                Ok(r) => {
                    banner_ref.set_text("Rotating Privacy Vault passphrase...");
                    r
                }
                Err(err) => {
                    banner_ref.set_text(&format!("Recovery failed: {err}"));
                    return;
                }
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let exec = runner.run().await;
                let _ = tx.send(exec);
            });
            let ctx_done = ctx_ref.clone();
            let cb_done = cb.clone();
            let banner_done = banner_ref.clone();
            let rec_in_done = rec_in.clone();
            let pass_done = pass_ref.clone();
            let rec_buf_done = rec_buf.clone();
            let incomplete_done = incomplete_ref.clone();
            let refresh_done = refresh_weak.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok(exec) = rx.await {
                    let res = ctx_done.borrow_mut().finish_recover_vault(exec);
                    let status_after = ctx_done.borrow().snapshot_status();
                    let dialog_open = refresh_done
                        .upgrade()
                        .is_some_and(|cell| cell.borrow().is_some());
                    if status_after.app_locked {
                        rec_in_done.set_text("");
                        pass_done.set_text("");
                        rec_buf_done.set_text("");
                        *incomplete_done.borrow_mut() = None;
                        invoke_refresh_ui(&refresh_done);
                        cb_done();
                        return;
                    }
                    if !dialog_open {
                        cb_done();
                        return;
                    }
                    match res {
                        Ok(_outcome) => {
                            rec_in_done.set_text("");
                            pass_done.set_text("");
                        }
                        Err(err) => {
                            banner_done.set_text(&format!("Recovery failed: {err}"));
                        }
                    }
                    invoke_refresh_ui(&refresh_done);
                    cb_done();
                }
            });
        });
    }

    {
        let ctx_ref = ctx.clone();
        let cb = on_state_changed.clone();
        let banner_ref = banner.clone();
        let incomplete_ref = incomplete_rotation_msg.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        retry_sync_btn.connect_clicked(move |_| {
            let runner_res = ctx_ref.borrow_mut().begin_sync_now();
            invoke_refresh_ui(&refresh_weak);
            let runner = match runner_res {
                Ok(r) => {
                    banner_ref.set_text("Syncing pending rekeyed vault items...");
                    r
                }
                Err(err) => {
                    *incomplete_ref.borrow_mut() = Some(format!(
                        "Sync retry failed: {err}. Verify connectivity and retry Sync."
                    ));
                    banner_ref.set_text(&format!("Sync retry failed: {err}"));
                    invoke_refresh_ui(&refresh_weak);
                    return;
                }
            };
            let handle = ctx_ref.borrow().tokio_handle();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let outcome = runner.run().await;
                let _ = tx.send(outcome);
            });
            let ctx_done = ctx_ref.clone();
            let cb_done = cb.clone();
            let banner_done = banner_ref.clone();
            let incomplete_done = incomplete_ref.clone();
            let refresh_done = refresh_weak.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok(sync_outcome) = rx.await {
                    let res = ctx_done.borrow_mut().finish_sync_now(sync_outcome);
                    let status_after = ctx_done.borrow().snapshot_status();
                    if status_after.app_locked {
                        *incomplete_done.borrow_mut() = None;
                        invoke_refresh_ui(&refresh_done);
                        cb_done();
                        return;
                    }
                    match res {
                        Ok(report) => {
                            if report.outbox_pending == 0 && report.pushed_rejected == 0 {
                                *incomplete_done.borrow_mut() = None;
                                banner_done.set_text("Synced pending rekeyed vault items.");
                            } else {
                                *incomplete_done.borrow_mut() = Some(format!(
                                    "Sync completed with {} pending outbox item(s) and {} rejected push(es). Retry Sync to finish remote vault rotation.",
                                    report.outbox_pending, report.pushed_rejected
                                ));
                                banner_done.set_text(
                                    "Sync finished with remaining outbox items; retry Sync to complete rotation.",
                                );
                            }
                        }
                        Err(err) => {
                            *incomplete_done.borrow_mut() = Some(format!(
                                "Sync retry failed: {err}. Verify connectivity and retry Sync."
                            ));
                            banner_done.set_text(&format!("Sync retry failed: {err}"));
                        }
                    }
                    invoke_refresh_ui(&refresh_done);
                    cb_done();
                }
            });
        });
    }

    {
        let incomplete_ref = incomplete_rotation_msg.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        dismiss_incomplete_btn.connect_clicked(move |_| {
            *incomplete_ref.borrow_mut() = None;
            invoke_refresh_ui(&refresh_weak);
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
        let passkeys_list_weak = glib::object::ObjectExt::downgrade(&passkeys_list);
        let cur_pw_weak = glib::object::ObjectExt::downgrade(&current_password_row);
        let new_pw_weak = glib::object::ObjectExt::downgrade(&new_password_row);
        let confirm_pw_weak = glib::object::ObjectExt::downgrade(&confirm_password_row);
        let reveal_val_weak = glib::object::ObjectExt::downgrade(&reveal_value_label);
        let rec_buf_weak = glib::object::ObjectExt::downgrade(&recovery_output_buf);
        let incomplete_ref = incomplete_rotation_msg;
        dialog.connect_closed(move |_| {
            if let Ok(mut guard) = ctx_ref.try_borrow_mut() {
                guard.clear_revealed_token();
            }
            if let Some(lbl) = reveal_val_weak.upgrade() {
                lbl.set_text("");
            }
            if let Some(buf) = rec_buf_weak.upgrade() {
                buf.set_text("");
            }
            if let Some(row) = cur_pw_weak.upgrade() {
                row.set_text("");
            }
            if let Some(row) = new_pw_weak.upgrade() {
                row.set_text("");
            }
            if let Some(row) = confirm_pw_weak.upgrade() {
                row.set_text("");
            }
            if let Some(list) = tokens_list_weak.upgrade() {
                clear_list_box(&list);
            }
            if let Some(list) = passkeys_list_weak.upgrade() {
                clear_list_box(&list);
            }
            *incomplete_ref.borrow_mut() = None;
            *refresh_cell.borrow_mut() = None;
        });
    }

    invoke_refresh_ui(&Rc::downgrade(&refresh_ui_cell));
    dialog.present(Some(parent));
    trigger_load_tokens();
    trigger_load_passkeys();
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

    #[test]
    fn vault_recovery_and_incomplete_rotation_formatters_work_cleanly() {
        let status = SecurityStatusSnapshot {
            endpoint_url: "https://notes.example.com".to_string(),
            signed_in_user: Some("owner".to_string()),
            is_signed_in: true,
            pin_configured: true,
            pin_failed_attempts: 0,
            pin_lockout_seconds: 0,
            vault_configured: true,
            vault_unlocked: false,
            vault_rotating: true,
            app_locked: false,
            sync_in_flight: false,
        };
        assert!(format_security_banner(&status).contains("Vault rotating..."));
        assert_eq!(
            format_recovery_unlock_banner(true),
            "Privacy Vault unlocked with recovery key."
        );
        assert_eq!(
            format_recovery_unlock_banner(false),
            "Incorrect Privacy Vault recovery key."
        );

        let complete_remote = VaultRotationOutcome {
            vault_kdf_salt: "salt".to_string(),
            vault_key_check: "check".to_string(),
            wrapped_vmk_by_recovery: "wrapped".to_string(),
            recovery_words: vec!["word1".to_string(), "word2".to_string()],
            recovery_base32_grouped: "ABCD-EFGH".to_string(),
            rekeyed_items: 3,
            rekeyed_revisions_count: 5,
            synced_remote: true,
            pushed_acked: 3,
            pending_outbox: 0,
            incomplete_remote_rotation: false,
            push_error: None,
        };
        assert!(format_incomplete_rotation_guidance(&complete_remote).is_none());
        let ok_banner = format_rotation_status_banner(&complete_remote);
        assert!(ok_banner.contains("3 item(s)"));
        assert!(ok_banner.contains("5 revision(s)"));
        let ok_out = format_rotation_recovery_output(&complete_remote);
        assert!(ok_out.contains("word1 word2"));
        assert!(ok_out.contains("ABCD-EFGH"));

        let incomplete_remote = VaultRotationOutcome {
            synced_remote: false,
            pushed_acked: 1,
            pending_outbox: 2,
            incomplete_remote_rotation: true,
            push_error: Some("503 unavailable".to_string()),
            ..complete_remote.clone()
        };
        let guidance =
            format_incomplete_rotation_guidance(&incomplete_remote).expect("incomplete guidance");
        assert!(guidance.contains("2 rekeyed item(s)"));
        assert!(guidance.contains("503 unavailable"));
        assert!(guidance.contains("Sync Rekeyed Items Now"));
        let partial_banner = format_rotation_status_banner(&incomplete_remote);
        assert!(partial_banner.contains("2 rekeyed item(s) pending Sync push"));
        let partial_out = format_rotation_recovery_output(&incomplete_remote);
        assert!(partial_out.contains("word1 word2"));
        assert!(partial_out.contains("ABCD-EFGH"));

        let local_only = VaultRotationOutcome {
            synced_remote: false,
            pushed_acked: 0,
            pending_outbox: 1,
            incomplete_remote_rotation: false,
            push_error: None,
            ..complete_remote
        };
        assert!(format_incomplete_rotation_guidance(&local_only).is_none());
        assert!(format_rotation_status_banner(&local_only).contains("rotated locally"));
    }

    struct MockSecurityUiContext {
        app_locked: bool,
        pending_outcome: Option<VaultRotationOutcome>,
    }

    impl SecurityUiContext for MockSecurityUiContext {
        fn snapshot_status(&self) -> SecurityStatusSnapshot {
            SecurityStatusSnapshot {
                endpoint_url: "https://notes.example.com".to_string(),
                signed_in_user: Some("owner".to_string()),
                is_signed_in: true,
                pin_configured: true,
                pin_failed_attempts: 0,
                pin_lockout_seconds: 0,
                vault_configured: true,
                vault_unlocked: false,
                vault_rotating: false,
                app_locked: self.app_locked,
                sync_in_flight: false,
            }
        }

        fn configure_pat(&mut self, _endpoint: &str, _token: &str) -> Result<(), String> {
            unreachable!()
        }

        fn login_password(
            &mut self,
            _endpoint: &str,
            _user: &str,
            _pass: &str,
        ) -> Result<String, String> {
            unreachable!()
        }

        fn logout(&mut self) -> Result<(), String> {
            unreachable!()
        }

        fn set_pin(&mut self, _pin: &str, _confirm: &str) -> Result<(), String> {
            unreachable!()
        }

        fn lock_app(&mut self) -> Result<(), String> {
            self.app_locked = true;
            Ok(())
        }

        fn setup_vault(&mut self, _pass: &str, _confirm: &str) -> Result<String, String> {
            unreachable!()
        }

        fn unlock_vault(&mut self, _pass: &str) -> Result<bool, String> {
            unreachable!()
        }

        fn unlock_vault_keyring(&mut self) -> Result<bool, String> {
            unreachable!()
        }

        fn store_vault_keyring(&mut self, _pass: &str) -> Result<(), String> {
            unreachable!()
        }

        fn lock_vault(&mut self) -> Result<(), String> {
            unreachable!()
        }

        fn unlock_vault_recovery(&mut self, _recovery: &str) -> Result<bool, String> {
            unreachable!()
        }

        fn begin_recover_vault(
            &mut self,
            _recovery: &str,
            _new_pass: &str,
        ) -> Result<LinuxVaultRotationRunner, LinuxCoreError> {
            unreachable!()
        }

        fn finish_recover_vault(
            &mut self,
            _execution: VaultRotationExecution,
        ) -> Result<VaultRotationOutcome, LinuxCoreError> {
            unreachable!()
        }

        fn take_pending_vault_rotation_outcome(&mut self) -> Option<VaultRotationOutcome> {
            if self.app_locked {
                None
            } else {
                self.pending_outcome.take()
            }
        }

        fn begin_sync_now(&mut self) -> Result<LinuxSyncRunner, LinuxCoreError> {
            unreachable!()
        }

        fn finish_sync_now(
            &mut self,
            _outcome: Result<SyncRunOutcome, LinuxCoreError>,
        ) -> Result<SyncReport, LinuxCoreError> {
            unreachable!()
        }

        fn snapshot_tokens(&self) -> TokenDialogSnapshot {
            unreachable!()
        }

        fn tokio_handle(&self) -> tokio::runtime::Handle {
            unreachable!()
        }

        fn update_token_inputs(
            &mut self,
            _name: String,
            _token_type: AuthTokenType,
            _scopes: BTreeSet<AuthTokenScope>,
            _folder_scope_text: String,
            _expiry_preset: TokenExpiryPreset,
        ) {
            unreachable!()
        }

        fn begin_load_tokens(&mut self) -> Result<TokenLoadTicket, LinuxCoreError> {
            unreachable!()
        }

        fn finish_load_tokens(
            &mut self,
            _ticket: TokenLoadTicket,
            _result: Result<Vec<AuthTokenRecord>, LinuxCoreError>,
        ) -> bool {
            unreachable!()
        }

        fn begin_create_token(
            &mut self,
            _request: CreateAuthTokenRequest,
        ) -> Result<TokenCreateTicket, LinuxCoreError> {
            unreachable!()
        }

        fn finish_create_token(
            &mut self,
            _ticket: TokenCreateTicket,
            _result: Result<CreatedAuthTokenResponse, LinuxCoreError>,
        ) -> Option<CreatedAuthTokenResponse> {
            unreachable!()
        }

        fn begin_revoke_token(
            &mut self,
            _token_id: &str,
        ) -> Result<TokenRevokeTicket, LinuxCoreError> {
            unreachable!()
        }

        fn finish_revoke_token(
            &mut self,
            _ticket: TokenRevokeTicket,
            _result: Result<RevokeAuthTokenResponse, LinuxCoreError>,
        ) -> bool {
            unreachable!()
        }

        fn copy_revealed_token(&mut self) -> Option<String> {
            unreachable!()
        }

        fn clear_revealed_token(&mut self) {}

        fn snapshot_passkeys(&self) -> PasskeyDialogSnapshot {
            unreachable!()
        }

        fn begin_load_passkeys(&mut self) -> Result<PasskeyLoadTicket, LinuxCoreError> {
            unreachable!()
        }

        fn finish_load_passkeys(
            &mut self,
            _ticket: PasskeyLoadTicket,
            _result: Result<Vec<PasskeyRecord>, LinuxCoreError>,
        ) -> bool {
            unreachable!()
        }

        fn begin_revoke_passkey(
            &mut self,
            _credential_id: &str,
        ) -> Result<PasskeyRevokeTicket, LinuxCoreError> {
            unreachable!()
        }

        fn finish_revoke_passkey(
            &mut self,
            _ticket: PasskeyRevokeTicket,
            _result: Result<RevokePasskeyResponse, LinuxCoreError>,
        ) -> bool {
            unreachable!()
        }

        fn snapshot_password_rotation(&self) -> PasswordRotationSnapshot {
            unreachable!()
        }

        fn set_revoke_other_sessions(&mut self, _revoke_other_sessions: bool) {
            unreachable!()
        }

        fn begin_change_password(
            &mut self,
            _request: ChangePasswordRequest,
        ) -> Result<PasswordChangeTicket, LinuxCoreError> {
            unreachable!()
        }

        fn finish_change_password(
            &mut self,
            _ticket: PasswordChangeTicket,
            _result: Result<ChangePasswordResponse, LinuxCoreError>,
        ) -> Option<ChangePasswordResponse> {
            unreachable!()
        }
    }

    #[test]
    fn passkey_row_snapshots_format_transports_and_last_used() {
        let records = vec![
            PasskeyRecord {
                credential_id: "cred_1".to_string(),
                device_name: "Touch ID".to_string(),
                transports: vec!["internal".to_string(), "hybrid".to_string()],
                created_at: 1_700_000_000_000,
                last_used_at: Some(1_700_000_123_000),
            },
            PasskeyRecord {
                credential_id: "cred_2".to_string(),
                device_name: "Security Key".to_string(),
                transports: vec![],
                created_at: 1_700_000_000_000,
                last_used_at: None,
            },
        ];
        let rows = build_passkey_row_snapshots(&records);
        assert_eq!(rows.len(), 2);
        assert!(rows[0].subtitle.contains("ID: cred_1"));
        assert!(rows[0].subtitle.contains("Transports: internal, hybrid"));
        assert!(rows[0].subtitle.contains("Last used: 1700000123000 ms"));
        assert!(rows[1].subtitle.contains("Transports: none"));
        assert!(rows[1].subtitle.contains("Last used: Never"));
    }

    #[test]
    fn password_rotation_input_validation_enforces_match_and_bounds() {
        assert!(
            validate_password_rotation_inputs("cur", "new-password-1", "mismatch", true).is_err()
        );
        assert!(
            validate_password_rotation_inputs("", "new-password-1", "new-password-1", true)
                .is_err()
        );
        assert!(validate_password_rotation_inputs("cur", "short", "short", true).is_err());
        let ok =
            validate_password_rotation_inputs("cur-pw", "new-password-1", "new-password-1", false)
                .expect("valid rotation input");
        assert_eq!(ok.current_password, "cur-pw");
        assert_eq!(ok.new_password, "new-password-1");
        assert!(!ok.revoke_other_sessions);
    }

    #[test]
    fn pending_rotation_outcome_is_hidden_while_locked_and_surfaced_after_unlock() {
        let outcome = VaultRotationOutcome {
            vault_kdf_salt: "salt".to_string(),
            vault_key_check: "check".to_string(),
            wrapped_vmk_by_recovery: "wrapped".to_string(),
            recovery_words: vec!["alpha".to_string(), "omega".to_string()],
            recovery_base32_grouped: "WXYZ-1234".to_string(),
            rekeyed_items: 4,
            rekeyed_revisions_count: 6,
            synced_remote: false,
            pushed_acked: 2,
            pending_outbox: 2,
            incomplete_remote_rotation: true,
            push_error: Some("503 unavailable".to_string()),
        };

        let mut ctx = MockSecurityUiContext {
            app_locked: true,
            pending_outcome: Some(outcome),
        };

        assert!(consume_pending_rotation_presentation(&mut ctx).is_none());
        assert!(ctx.pending_outcome.is_some());

        ctx.app_locked = false;
        let presented = consume_pending_rotation_presentation(&mut ctx)
            .expect("pending rotation surfaced after unlock");
        assert!(presented.recovery_output.contains("alpha omega"));
        assert!(presented.recovery_output.contains("WXYZ-1234"));
        assert!(
            presented
                .status_banner
                .contains("2 rekeyed item(s) pending Sync push")
        );
        let guidance = presented
            .incomplete_guidance
            .expect("incomplete guidance preserved");
        assert!(guidance.contains("2 rekeyed item(s)"));
        assert!(guidance.contains("503 unavailable"));

        assert!(ctx.pending_outcome.is_none());
        assert!(consume_pending_rotation_presentation(&mut ctx).is_none());
    }

    #[test]
    fn password_rotation_inputs_clear_on_endpoint_change_logout_and_lock() {
        let make_status = |endpoint_url: &str,
                           signed_in_user: Option<&str>,
                           is_signed_in: bool,
                           app_locked: bool| SecurityStatusSnapshot {
            endpoint_url: endpoint_url.to_string(),
            signed_in_user: signed_in_user.map(str::to_string),
            is_signed_in,
            pin_configured: false,
            pin_failed_attempts: 0,
            pin_lockout_seconds: 0,
            vault_configured: false,
            vault_unlocked: false,
            vault_rotating: false,
            app_locked,
            sync_in_flight: false,
        };
        let make_pw_snap = |is_signed_in: bool| PasswordRotationSnapshot {
            is_signed_in,
            is_rotating: false,
            revoke_other_sessions: true,
            status_message: None,
            error_message: None,
        };

        let status_a = make_status("https://a.example.com", Some("owner"), true, false);
        let pw_signed_in = make_pw_snap(true);
        let (clear_init, key_a) =
            should_clear_password_rotation_inputs(None, &status_a, &pw_signed_in);
        assert!(!clear_init);
        assert_eq!(key_a.endpoint_url, "https://a.example.com");

        let status_a_slash = make_status("https://a.example.com/", Some("owner"), true, false);
        let (clear_same, key_a_same) =
            should_clear_password_rotation_inputs(Some(&key_a), &status_a_slash, &pw_signed_in);
        assert!(!clear_same);
        assert_eq!(key_a_same, key_a);

        let status_b = make_status("https://b.example.com", Some("owner"), true, false);
        let (clear_b, key_b) =
            should_clear_password_rotation_inputs(Some(&key_a), &status_b, &pw_signed_in);
        assert!(clear_b);
        assert_eq!(key_b.endpoint_url, "https://b.example.com");

        let status_b_pat = make_status("https://b.example.com", Some("PAT Owner"), true, false);
        let (clear_pat_same_host, key_b_pat) =
            should_clear_password_rotation_inputs(Some(&key_b), &status_b_pat, &pw_signed_in);
        assert!(clear_pat_same_host);

        let status_logged_out = make_status("https://b.example.com", None, false, false);
        let (clear_logout, key_logged_out) = should_clear_password_rotation_inputs(
            Some(&key_b_pat),
            &status_logged_out,
            &make_pw_snap(false),
        );
        assert!(clear_logout);
        assert!(!key_logged_out.is_signed_in);
        assert!(key_logged_out.endpoint_url.is_empty());

        let status_locked = make_status("https://b.example.com", Some("owner"), true, true);
        let (clear_locked, key_locked) =
            should_clear_password_rotation_inputs(Some(&key_b), &status_locked, &pw_signed_in);
        assert!(clear_locked);
        assert!(!key_locked.is_signed_in);
    }
}

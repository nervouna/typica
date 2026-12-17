use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gdk;
use gtk4::glib;
use gtk4::glib::translate::IntoGlib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use typica_keymap::{CommandId, CommandInvocation, KeymapMode, VimMode};
use typica_linux_core::{
    AuthTokenRecord, AuthTokenScope, AuthTokenType, CreateAuthTokenRequest,
    CreatePublicShareRequest, CreatedAuthTokenResponse, ImeAction, ImeCoordinator,
    KEYRING_APPLICATION_ID, KeyController, KeyModifiers, LayoutMode, LinuxCoreError,
    LinuxItemCreate, LinuxWorkspaceState, PublicShareRecord, RevokeAuthTokenResponse,
    RevokePublicShareResponse, SaveDraftOutcome, SecretKeyring, ShareCreateTicket,
    ShareExpiryPreset, ShareLoadTicket, ShareRevokeTicket, ThemeStudioDraft, TokenCreateTicket,
    TokenExpiryPreset, TokenLoadTicket, TokenRevokeTicket,
};
use typica_model::ItemKind;

use crate::auth_dialog::{
    SecurityStatusSnapshot, SecurityUiContext, TokenDialogSnapshot, build_token_row_snapshots,
    present_auth_security_dialog,
};
use crate::editor::MarkdownLiveDecorator;
use crate::libsecret_keyring::LibsecretKeyring;
use crate::palette::present_command_palette;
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

struct AppContext {
    workspace: LinuxWorkspaceState,
    key_controller: KeyController,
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
    status_label: gtk4::Label,
    title_entry: gtk4::Entry,
    editor_view: gtk4::TextView,
    editor_buffer: gtk4::TextBuffer,
    im_context: gtk4::IMMulticontext,
    mode_badge: gtk4::Label,
    security_badge: gtk4::Label,
    inspector_box: gtk4::Box,
    inspector_meta_label: gtk4::Label,
    share_btn: gtk4::Button,
    watch_btn: gtk4::Button,
    watch_in_flight: bool,
    sync_in_flight: bool,
    sync_programmatic_edit: Rc<Cell<bool>>,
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
        SecurityStatusSnapshot::from_workspace(&self.workspace)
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
        clear_list_box(&self.item_list);
        {
            let _edit_guard = ProgrammaticEditGuard::new(self.sync_programmatic_edit.clone());
            self.title_entry.set_text("");
            self.editor_buffer.set_text("");
            self.title_entry.set_sensitive(false);
            self.editor_view.set_editable(false);
            self.share_btn.set_sensitive(false);
            self.watch_btn.set_sensitive(false);
        }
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
        self.workspace.lock_vault().map_err(|e| e.to_string())
    }

    fn recover_vault(&mut self, recovery: &str, new_pass: &str) -> Result<String, String> {
        let out = self
            .workspace
            .recover_vault_with_recovery_key(recovery, new_pass)
            .map_err(|e| e.to_string())?;
        Ok(format!(
            "New 24-Word Recovery Key:\n{}\n\nNew Base32 Recovery Key:\n{}",
            out.recovery_words.join(" "),
            out.recovery_base32_grouped
        ))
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
            self.root_stack.set_visible_child_name("lock_gate");
        } else {
            self.root_stack.set_visible_child_name("workspace");
        }
    }

    fn update_security_badge(&self) {
        let vault_txt = if !self.workspace.vault_configured() {
            "Vault: Off"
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
            ("studio", "Open Theme Studio..."),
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

    fn refresh_item_list(&self, search_query: Option<&str>) {
        clear_list_box(&self.item_list);
        let selected_id = self.workspace.layout().draft.selected_item_id.as_deref();

        if let Some(q) = search_query.map(str::trim).filter(|s| !s.is_empty())
            && let Ok(hits) = self.workspace.search(q, None, None, 100, 0)
        {
            for hit in hits {
                let row = gtk4::ListBoxRow::new();
                row.set_widget_name(&hit.item_id);
                let title_lbl = gtk4::Label::new(Some(&hit.title));
                title_lbl.set_halign(gtk4::Align::Start);
                title_lbl.add_css_class("typica-item-row");
                if selected_id == Some(hit.item_id.as_str()) {
                    title_lbl.add_css_class("typica-item-row-selected");
                }
                row.set_child(Some(&title_lbl));
                self.item_list.append(&row);
                if selected_id == Some(hit.item_id.as_str()) {
                    self.item_list.select_row(Some(&row));
                }
            }
            return;
        }

        for item in self.workspace.items() {
            let row = gtk4::ListBoxRow::new();
            row.set_widget_name(&item.id);
            let title_text = if item.pinned {
                format!("* {} [{}]", item.title, item.kind)
            } else if item.title.is_empty() {
                format!("Untitled [{}]", item.kind)
            } else {
                format!("{} [{}]", item.title, item.kind)
            };
            let lbl = gtk4::Label::new(Some(&title_text));
            lbl.set_halign(gtk4::Align::Start);
            lbl.add_css_class("typica-item-row");
            if selected_id == Some(item.id.as_str()) {
                lbl.add_css_class("typica-item-row-selected");
            }
            row.set_child(Some(&lbl));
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
            active_theme,
            title_entry,
            editor_buffer,
            editor_view,
            sync_flag,
            decorator,
            viewer_pane,
            window_width,
            share_btn,
            watch_btn,
            watch_in_flight,
        ) = {
            let guard = ctx.borrow();
            guard.refresh_inspector();
            guard.update_security_badge();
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
            let width = if guard.window.width() > 0 {
                guard.window.width()
            } else {
                guard.window.default_width()
            };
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
                guard.workspace.active_theme().clone(),
                guard.title_entry.clone(),
                guard.editor_buffer.clone(),
                guard.editor_view.clone(),
                guard.sync_programmatic_edit.clone(),
                guard.decorator.clone(),
                guard.viewer_pane.clone(),
                width,
                guard.share_btn.clone(),
                guard.watch_btn.clone(),
                guard.watch_in_flight,
            )
        };
        let _edit_guard = ProgrammaticEditGuard::new(sync_flag);
        title_entry.set_text(&title);
        editor_buffer.set_text(&content);
        title_entry.set_sensitive(has_item && !locked);
        editor_view.set_editable(has_item && !locked);
        share_btn.set_sensitive(has_item);
        watch_btn.set_sensitive(!app_locked && !watch_in_flight);
        if app_locked {
            viewer_pane.load_item(None, "", None);
            return;
        }
        let kind = detail.as_ref().map(|d| d.item.kind);
        {
            let mut dec = decorator.borrow_mut();
            dec.invalidate();
            dec.apply_typography_to_view(&editor_view, &active_theme, window_width);
            if matches!(kind, None | Some(ItemKind::Markdown)) {
                dec.decorate_if_safe(&editor_buffer, &active_theme, true);
            } else {
                let s = editor_buffer.start_iter();
                let e = editor_buffer.end_iter();
                editor_buffer.remove_all_tags(&s, &e);
            }
        }
        viewer_pane.load_item(detail.as_ref(), &content, cached_blob.as_deref());
    }

    fn refresh_inspector(&self) {
        self.inspector_box
            .set_visible(self.workspace.layout().is_inspector_open);
        let Some(item_id) = self.workspace.layout().draft.selected_item_id.as_deref() else {
            self.inspector_meta_label.set_text("No item selected");
            return;
        };
        if let Ok(Some(detail)) = self.workspace.get_item_snapshot(item_id) {
            let tags: Vec<&str> = detail.tags.iter().map(|t| t.name.as_str()).collect();
            let summary = format!(
                "ID: {}\nKind: {}\nRevision: {}\nTags: {}\nBacklinks: {}\nOutgoing: {}",
                detail.item.id,
                detail.item.kind,
                detail.item.revision,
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
        self.decorator.borrow().apply_typography_to_view(
            &self.editor_view,
            self.workspace.active_theme(),
            width,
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
        let (editor_view, editor_buffer, decorator, width, is_md) = {
            let mut guard = ctx.borrow_mut();
            guard.css.apply(&resolved);
            guard.workspace.preview_theme(resolved.clone());
            let w = if guard.window.width() > 0 {
                guard.window.width()
            } else {
                guard.window.default_width()
            };
            let is_md = guard.is_selected_item_markdown();
            (
                guard.editor_view.clone(),
                guard.editor_buffer.clone(),
                guard.decorator.clone(),
                w,
                is_md,
            )
        };
        let mut dec = decorator.borrow_mut();
        dec.apply_typography_to_view(&editor_view, &resolved, width);
        if is_md {
            dec.decorate_if_safe(&editor_buffer, &resolved, true);
        }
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

    fn open_security_dialog(ctx: &Rc<RefCell<Self>>) {
        let parent = ctx.borrow().window.clone();
        let ctx_refresh = ctx.clone();
        present_auth_security_dialog(
            &parent,
            ctx.clone(),
            Rc::new(move || {
                {
                    let guard = ctx_refresh.borrow();
                    guard.refresh_sidebar();
                    guard.refresh_item_list(None);
                    guard.update_security_badge();
                    guard.sync_lock_gate_view();
                }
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
                {
                    let guard = ctx_refresh.borrow();
                    guard.refresh_item_list(None);
                    guard.refresh_inspector();
                }
                Self::sync_editor_from_draft(&ctx_refresh);
            }),
        );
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
                        guard.refresh_sidebar();
                        guard.refresh_item_list(None);
                    }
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
                        guard.refresh_sidebar();
                        guard.refresh_item_list(None);
                    }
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
        match inv.command {
            CommandId::NavCommandPalette | CommandId::NavQuickOpen => {
                let parent = ctx.borrow().window.clone();
                let ctx_weak = Rc::downgrade(ctx);
                present_command_palette(&parent, move |selected| {
                    if let Some(ctx_rc) = ctx_weak.upgrade() {
                        Self::dispatch_command(&ctx_rc, selected);
                    }
                });
                true
            }
            CommandId::AppSettings => {
                Self::open_theme_studio(ctx);
                true
            }
            CommandId::NavToggleSidebar => {
                let mut guard = ctx.borrow_mut();
                guard.workspace.layout_mut().toggle_sidebar();
                let width = if guard.window.width() > 0 {
                    guard.window.width()
                } else {
                    guard.window.default_width()
                };
                guard.apply_adaptive_layout(width);
                true
            }
            CommandId::NavToggleInspector => {
                let mut guard = ctx.borrow_mut();
                guard.workspace.layout_mut().toggle_inspector();
                guard.refresh_inspector();
                true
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
                    }
                });
                true
            }
            CommandId::ItemSave | CommandId::EmacsSaveBuffer => {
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
                true
            }
            CommandId::ItemShare => {
                Self::open_share_dialog(ctx);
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
                        Ok(()) => guard.clear_status(),
                        Err(err) => guard.set_error_status(&format!("Lock vault failed: {err}")),
                    }
                    guard.refresh_item_list(None);
                }
                Self::sync_editor_from_draft(ctx);
                true
            }
            CommandId::VimExCommand => {
                match inv.text_arg.as_deref().map(str::trim) {
                    Some("w" | "write") => Self::dispatch_command(ctx, CommandId::ItemSave),
                    Some("lock") => Self::dispatch_command(ctx, CommandId::AppLockVault),
                    Some("share") => Self::open_share_dialog(ctx),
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

        match inv.command {
            CommandId::VimEnterNormal => {
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::VimEnterInsert
            | CommandId::VimEnterVisual
            | CommandId::VimEnterVisualLine
            | CommandId::VimEnterCommand => true,
            CommandId::VimEnterInsertAfter => {
                if !iter.ends_line() {
                    iter.forward_char();
                }
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::VimEnterInsertLineStart => {
                iter.set_line_offset(0);
                while !iter.ends_line() && iter.char().is_whitespace() {
                    if !iter.forward_char() {
                        break;
                    }
                }
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::VimEnterInsertLineEnd => {
                if !iter.ends_line() {
                    iter.forward_to_line_end();
                }
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::VimOpenLineBelow => {
                if editable {
                    if !iter.ends_line() {
                        iter.forward_to_line_end();
                    }
                    buf.begin_user_action();
                    buf.insert(&mut iter, "\n");
                    buf.end_user_action();
                    buf.place_cursor(&iter);
                    view.scroll_mark_onscreen(&insert_mark);
                }
                true
            }
            CommandId::VimOpenLineAbove => {
                if editable {
                    iter.set_line_offset(0);
                    buf.begin_user_action();
                    buf.insert(&mut iter, "\n");
                    buf.end_user_action();
                    iter.backward_line();
                    buf.place_cursor(&iter);
                    view.scroll_mark_onscreen(&insert_mark);
                }
                true
            }
            CommandId::VimMoveLeft => {
                let next_col = (iter.line_offset() - count).max(0);
                iter.set_line_offset(next_col);
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::EmacsMoveBackwardChar | CommandId::EditorMoveLeft => {
                iter.backward_chars(count);
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::VimMoveRight => {
                for _ in 0..count {
                    if iter.ends_line() {
                        break;
                    }
                    iter.forward_char();
                }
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
            CommandId::VimMoveDown | CommandId::EmacsMoveNextLine | CommandId::EditorMoveDown => {
                let col = iter.line_offset();
                if iter.forward_lines(count) {
                    move_iter_to_clamped_col(&mut iter, col);
                }
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::VimMoveUp | CommandId::EmacsMovePrevLine | CommandId::EditorMoveUp => {
                let col = iter.line_offset();
                if iter.backward_lines(count) {
                    move_iter_to_clamped_col(&mut iter, col);
                }
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::VimMoveLineStart
            | CommandId::EmacsMoveLineStart
            | CommandId::EditorMoveLineStart => {
                iter.set_line_offset(0);
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::VimMoveFirstNonBlank => {
                iter.set_line_offset(0);
                while !iter.ends_line() && iter.char().is_whitespace() {
                    if !iter.forward_char() {
                        break;
                    }
                }
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::VimMoveLineEnd
            | CommandId::EmacsMoveLineEnd
            | CommandId::EditorMoveLineEnd => {
                if !iter.ends_line() {
                    iter.forward_to_line_end();
                }
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::VimMoveDocStart
            | CommandId::EmacsMoveDocStart
            | CommandId::EditorMoveDocStart => {
                iter = buf.start_iter();
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::VimMoveDocEnd | CommandId::EmacsMoveDocEnd | CommandId::EditorMoveDocEnd => {
                iter = buf.end_iter();
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::VimMoveWordForward
            | CommandId::VimMoveBigWordForward
            | CommandId::VimMoveWordEnd
            | CommandId::VimMoveBigWordEnd
            | CommandId::EmacsMoveForwardWord
            | CommandId::EditorMoveWordForward => {
                iter.forward_word_ends(count);
                buf.place_cursor(&iter);
                view.scroll_mark_onscreen(&insert_mark);
                true
            }
            CommandId::VimMoveWordBackward
            | CommandId::VimMoveBigWordBackward
            | CommandId::EmacsMoveBackwardWord
            | CommandId::EditorMoveWordBackward => {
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
            CommandId::VimDeleteChar
            | CommandId::EmacsDeleteForwardChar
            | CommandId::EditorDeleteForward => {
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
            CommandId::VimDeleteCharBackward | CommandId::EditorDeleteBackward => {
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
            CommandId::VimDeleteLine => {
                if editable {
                    let line = iter.line();
                    let mut start = buf.iter_at_line(line).unwrap_or_else(|| buf.start_iter());
                    let mut end = start;
                    if !end.forward_lines(count) {
                        end = buf.end_iter();
                        if start.line() > 0 {
                            start.backward_char();
                        }
                    }
                    buf.begin_user_action();
                    buf.delete(&mut start, &mut end);
                    buf.end_user_action();
                    view.scroll_mark_onscreen(&insert_mark);
                }
                true
            }
            CommandId::VimChangeLine => {
                if editable {
                    let mut start = iter;
                    start.set_line_offset(0);
                    let mut end = start;
                    if !end.ends_line() {
                        end.forward_to_line_end();
                    }
                    buf.begin_user_action();
                    buf.delete(&mut start, &mut end);
                    buf.end_user_action();
                    view.scroll_mark_onscreen(&insert_mark);
                }
                true
            }
            CommandId::VimDeleteToLineEnd
            | CommandId::VimChangeToLineEnd
            | CommandId::EmacsKillLine => {
                if editable {
                    let mut end = iter;
                    if end.ends_line() {
                        if matches!(inv.command, CommandId::EmacsKillLine) && !end.is_end() {
                            end.forward_char();
                        }
                    } else {
                        end.forward_to_line_end();
                    }
                    if iter.offset() < end.offset() {
                        buf.begin_user_action();
                        buf.delete(&mut iter, &mut end);
                        buf.end_user_action();
                        view.scroll_mark_onscreen(&insert_mark);
                    }
                }
                true
            }
            CommandId::VimYankLine => {
                let line = iter.line();
                let start = buf.iter_at_line(line).unwrap_or_else(|| buf.start_iter());
                let mut end = start;
                if !end.forward_lines(count) {
                    end = buf.end_iter();
                }
                let text = buf.text(&start, &end, false);
                view.clipboard().set_text(text.as_str());
                true
            }
            CommandId::VimPutBefore => {
                if editable {
                    buf.paste_clipboard(&view.clipboard(), None, editable);
                    view.scroll_mark_onscreen(&insert_mark);
                }
                true
            }
            CommandId::VimPutAfter => {
                if editable {
                    if !iter.ends_line() {
                        iter.forward_char();
                        buf.place_cursor(&iter);
                    }
                    buf.paste_clipboard(&view.clipboard(), None, editable);
                    view.scroll_mark_onscreen(&insert_mark);
                }
                true
            }
            CommandId::VimJoinLines => {
                if editable {
                    let mut end = iter;
                    if !end.ends_line() {
                        end.forward_to_line_end();
                    }
                    if !end.is_end() {
                        let mut after_nl = end;
                        after_nl.forward_char();
                        while !after_nl.ends_line() && after_nl.char().is_whitespace() {
                            if !after_nl.forward_char() {
                                break;
                            }
                        }
                        buf.begin_user_action();
                        buf.delete(&mut end, &mut after_nl);
                        buf.insert(&mut end, " ");
                        buf.end_user_action();
                        view.scroll_mark_onscreen(&insert_mark);
                    }
                }
                true
            }
            CommandId::VimReplaceChar => {
                if editable
                    && let Some(ch) = inv.char_arg
                    && !iter.ends_line()
                {
                    let mut end = iter;
                    end.forward_char();
                    let mut utf8 = [0u8; 4];
                    let text = ch.encode_utf8(&mut utf8);
                    buf.begin_user_action();
                    buf.delete(&mut iter, &mut end);
                    buf.insert(&mut iter, text);
                    iter.backward_char();
                    buf.place_cursor(&iter);
                    buf.end_user_action();
                    view.scroll_mark_onscreen(&insert_mark);
                }
                true
            }
            CommandId::VimUndo | CommandId::EmacsUndo | CommandId::EditorUndo => {
                if editable && buf.can_undo() {
                    buf.undo();
                    view.scroll_mark_onscreen(&insert_mark);
                }
                true
            }
            CommandId::VimRedo | CommandId::EditorRedo => {
                if editable && buf.can_redo() {
                    buf.redo();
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
            CommandId::EmacsKeyboardQuit => {
                buf.place_cursor(&iter);
                ctx.borrow().clear_status();
                true
            }
            _ => false,
        }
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

        let key_controller =
            KeyController::new(snapshot.keymap_mode, ImeCoordinator::system_default());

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
        sidebar_toolbar.add_top_bar(&sidebar_header);
        sidebar_toolbar.set_content(Some(&sidebar_scroller));
        let sidebar_page = adw::NavigationPage::new(&sidebar_toolbar, "Workspace");

        let search_entry = gtk4::SearchEntry::new();
        search_entry.set_placeholder_text(Some("Search notes..."));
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
        let security_btn = gtk4::Button::with_label("Security");
        let watch_btn = gtk4::Button::with_label("Watch");
        let share_btn = gtk4::Button::with_label("Share");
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
        detail_header.pack_end(&share_btn);
        detail_header.pack_end(&watch_btn);
        detail_header.pack_end(&security_btn);
        detail_header.pack_end(&theme_btn);

        let status_label = gtk4::Label::new(None);
        status_label.set_halign(gtk4::Align::Start);
        status_label.set_wrap(true);
        status_label.add_css_class("typica-status-banner");
        status_label.set_visible(false);

        let title_entry = gtk4::Entry::new();
        title_entry.set_placeholder_text(Some("Item title"));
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

        let sync_programmatic_edit = Rc::new(Cell::new(false));
        let decorator = Rc::new(RefCell::new(MarkdownLiveDecorator::new()));
        let draft_content_sink: Rc<RefCell<Option<Rc<RefCell<AppContext>>>>> =
            Rc::new(RefCell::new(None));
        let sink_for_viewer = draft_content_sink.clone();
        let viewer_pane = MultiFormatViewerPane::new(&editor_scroller, move |updated_content| {
            if let Some(ctx_rc) = sink_for_viewer.borrow().as_ref() {
                ctx_rc
                    .borrow_mut()
                    .workspace
                    .layout_mut()
                    .draft
                    .content_draft = updated_content;
            }
        });

        let editor_column = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        editor_column.add_css_class("typica-editor-surface");
        editor_column.set_margin_top(8);
        editor_column.set_margin_bottom(8);
        editor_column.set_margin_start(12);
        editor_column.set_margin_end(12);
        editor_column.append(&status_label);
        editor_column.append(&title_entry);
        editor_column.append(viewer_pane.widget());

        let inspector_meta_label = gtk4::Label::new(Some("No item selected"));
        inspector_meta_label.set_halign(gtk4::Align::Start);
        inspector_meta_label.set_valign(gtk4::Align::Start);
        inspector_meta_label.set_wrap(true);
        let inspector_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        inspector_box.add_css_class("typica-inspector");
        inspector_box.set_width_request(240);
        inspector_box.set_margin_top(12);
        inspector_box.set_margin_bottom(12);
        inspector_box.set_margin_start(12);
        inspector_box.set_margin_end(12);
        inspector_box.set_visible(false);
        inspector_box.append(&inspector_meta_label);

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
            status_label,
            title_entry: title_entry.clone(),
            editor_view: editor_view.clone(),
            editor_buffer: editor_buffer.clone(),
            im_context: im_context.clone(),
            mode_badge,
            security_badge,
            inspector_box,
            inspector_meta_label,
            share_btn: share_btn.clone(),
            watch_btn: watch_btn.clone(),
            watch_in_flight: false,
            sync_in_flight: false,
            sync_programmatic_edit: sync_programmatic_edit.clone(),
        }));
        *draft_content_sink.borrow_mut() = Some(ctx.clone());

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
                let unlocked = {
                    let mut guard = ctx_ref.borrow_mut();
                    match guard.workspace.unlock_app_with_pin(&pin) {
                        Ok(true) => {
                            pin_ref.set_text("");
                            guard.refresh_sidebar();
                            guard.refresh_item_list(None);
                            guard.update_security_badge();
                            guard.sync_lock_gate_view();
                            true
                        }
                        Ok(false) => {
                            guard.sync_lock_gate_view();
                            false
                        }
                        Err(err) => {
                            status_ref.set_text(&err.to_string());
                            false
                        }
                    }
                };
                if unlocked {
                    AppContext::sync_editor_from_draft(&ctx_ref);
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
                if name == "studio" {
                    AppContext::open_theme_studio(&ctx_ref);
                    return;
                }
                if name == "security" {
                    AppContext::open_security_dialog(&ctx_ref);
                    return;
                }
                let mut theme_to_apply = None;
                {
                    let mut guard = ctx_ref.borrow_mut();
                    if name == "all" {
                        let _ = guard.workspace.select_folder(None);
                    } else if name == "pinned" {
                        let _ = guard.workspace.set_pinned_only(true);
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
                            guard.key_controller.set_mode(mode);
                            guard.update_mode_badge();
                        }
                    }
                    guard.refresh_item_list(None);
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
                let should_sync_editor = {
                    let mut guard = ctx_ref.borrow_mut();
                    if guard.workspace.layout().draft.selected_item_id.as_deref()
                        == Some(id.as_str())
                    {
                        false
                    } else {
                        match guard.workspace.select_item(Some(&id)) {
                            Ok(_) => {
                                guard.clear_status();
                                guard.refresh_item_list(None);
                                true
                            }
                            Err(err) => {
                                guard.set_error_status(&format!(
                                    "Could not switch item; unsaved draft preserved: {err}"
                                ));
                                guard.refresh_item_list(None);
                                false
                            }
                        }
                    }
                };
                if should_sync_editor {
                    AppContext::sync_editor_from_draft(&ctx_ref);
                }
            });
        }

        {
            let ctx_ref = ctx.clone();
            search_entry.connect_search_changed(move |entry| {
                let q = entry.text().to_string();
                ctx_ref.borrow().refresh_item_list(Some(&q));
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
            let dec_ref = decorator.clone();
            editor_buffer.connect_changed(move |buf| {
                if sync_flag.get() {
                    return;
                }
                let start = buf.start_iter();
                let end = buf.end_iter();
                let text = buf.text(&start, &end, false).to_string();
                let (theme, is_md) = {
                    let mut guard = ctx_ref.borrow_mut();
                    guard.workspace.layout_mut().draft.content_draft = text;
                    let is_md = guard.is_selected_item_markdown();
                    (guard.workspace.active_theme().clone(), is_md)
                };
                if is_md {
                    dec_ref.borrow_mut().decorate_if_safe(buf, &theme, false);
                }
            });
        }

        {
            let ctx_ref = ctx.clone();
            let sync_flag = sync_programmatic_edit.clone();
            let dec_ref = decorator.clone();
            editor_buffer.connect_mark_set(move |buf, _iter, mark| {
                if sync_flag.get() {
                    return;
                }
                if mark.name().as_deref() == Some("insert") {
                    let (theme, is_md) = {
                        let guard = ctx_ref.borrow();
                        let is_md = guard.is_selected_item_markdown();
                        (guard.workspace.active_theme().clone(), is_md)
                    };
                    if is_md {
                        dec_ref.borrow_mut().decorate_if_safe(buf, &theme, false);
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
                let (outcome, editor_buffer, im_context, theme, has_preedit, is_md) = {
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
                    )
                };
                AppContext::apply_ime_actions(&editor_buffer, &im_context, &outcome.ime_actions);
                let mut dec = dec_ref.borrow_mut();
                dec.set_preedit_active(has_preedit);
                if is_md && !dec.is_preedit_active() && dec.has_pending_redecorate() {
                    dec.decorate_if_safe(&editor_buffer, &theme, true);
                }
            });
        }

        {
            let ctx_ref = ctx.clone();
            let dec_ref = decorator.clone();
            im_context.connect_commit(move |_, text| {
                let (outcome, editor_buffer, im_context, theme, has_preedit, is_md) = {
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
                    )
                };
                AppContext::apply_ime_actions(&editor_buffer, &im_context, &outcome.ime_actions);
                let mut dec = dec_ref.borrow_mut();
                dec.set_preedit_active(has_preedit);
                if is_md && !dec.is_preedit_active() {
                    let force = dec.has_pending_redecorate();
                    dec.decorate_if_safe(&editor_buffer, &theme, force);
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

        let window_key_ctrl = gtk4::EventControllerKey::new();
        {
            let ctx_ref = ctx.clone();
            window_key_ctrl.connect_key_pressed(move |_ctrl, key, _keycode, state| {
                if ctx_ref.borrow().workspace.is_app_locked() {
                    return glib::Propagation::Proceed;
                }
                let mods = modifiers_from_gdk(state);
                if !mods.ctrl && !mods.alt && !mods.meta {
                    return glib::Propagation::Proceed;
                }
                let keyval = key.into_glib();
                if let Some(ev) = typica_linux_core::translate_gdk_keyval(keyval, mods)
                    && ev.modifiers.ctrl
                    && ev.code == typica_keymap::KeyCode::Char('k')
                {
                    AppContext::dispatch_command(&ctx_ref, CommandId::NavCommandPalette);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }
        window.add_controller(window_key_ctrl);

        {
            let ctx_ref = ctx.clone();
            palette_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::NavCommandPalette);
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
            share_btn.connect_clicked(move |_| {
                AppContext::dispatch_command(&ctx_ref, CommandId::ItemShare);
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

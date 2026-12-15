use std::cell::{Cell, RefCell};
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
    ImeAction, ImeCoordinator, KEYRING_APPLICATION_ID, KeyController, KeyModifiers, LayoutMode,
    LinuxItemCreate, LinuxWorkspaceState, SaveDraftOutcome, SecretKeyring,
};
use typica_model::ItemKind;

use crate::libsecret_keyring::LibsecretKeyring;
use crate::palette::present_command_palette;
use crate::quick_capture::present_quick_capture;
use crate::theme::ThemeCssController;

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
    inspector_box: gtk4::Box,
    inspector_meta_label: gtk4::Label,
    sync_programmatic_edit: Rc<Cell<bool>>,
}

impl AppContext {
    fn refresh_sidebar(&self) {
        clear_list_box(&self.sidebar_list);

        let sections = [
            ("all", "All Items"),
            ("pinned", "Pinned"),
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
                format!("* {}", item.title)
            } else if item.title.is_empty() {
                "Untitled".to_string()
            } else {
                item.title.clone()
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

    fn clear_status(&self) {
        self.status_label.remove_css_class("typica-status-error");
        self.status_label.set_text("");
        self.status_label.set_visible(false);
    }

    fn sync_editor_from_draft(ctx: &Rc<RefCell<Self>>) {
        let (title, content, has_item, locked, title_entry, editor_buffer, editor_view, sync_flag) = {
            let guard = ctx.borrow();
            guard.refresh_inspector();
            (
                guard.workspace.layout().draft.title_draft.clone(),
                guard.workspace.layout().draft.content_draft.clone(),
                guard.workspace.layout().draft.selected_item_id.is_some(),
                guard.workspace.layout().draft.locked,
                guard.title_entry.clone(),
                guard.editor_buffer.clone(),
                guard.editor_view.clone(),
                guard.sync_programmatic_edit.clone(),
            )
        };
        let _edit_guard = ProgrammaticEditGuard::new(sync_flag);
        title_entry.set_text(&title);
        editor_buffer.set_text(&content);
        title_entry.set_sensitive(has_item && !locked);
        editor_view.set_editable(has_item && !locked);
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
    }

    fn update_mode_badge(&self) {
        self.mode_badge.set_text(vim_badge_text(
            self.key_controller.mode(),
            self.key_controller.vim_mode(),
        ));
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
                present_quick_capture(&parent, move |title, content| {
                    if let Some(ctx_rc) = ctx_weak.upgrade() {
                        let should_sync_editor = {
                            let mut guard = ctx_rc.borrow_mut();
                            let folder_id = guard.workspace.filter().folder_id.clone();
                            match guard.workspace.create_item(LinuxItemCreate {
                                title,
                                kind: ItemKind::Markdown,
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
                                                "Created note, but kept current unsaved draft: {err}"
                                            ));
                                            guard.refresh_item_list(None);
                                            false
                                        }
                                    }
                                }
                                Err(err) => {
                                    guard
                                        .set_error_status(&format!("Failed to create note: {err}"));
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
            CommandId::SyncTrigger => {
                {
                    let mut guard = ctx.borrow_mut();
                    match guard.workspace.sync_now() {
                        Ok(_) => guard.clear_status(),
                        Err(err) => guard.set_error_status(&format!("Sync failed: {err}")),
                    }
                    guard.refresh_sidebar();
                    guard.refresh_item_list(None);
                }
                Self::sync_editor_from_draft(ctx);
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
            .default_width(1240)
            .default_height(820)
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
        let save_btn = gtk4::Button::with_label("Save");
        let inspector_btn = gtk4::Button::with_label("Inspector");
        let mode_badge = gtk4::Label::new(Some("DEFAULT"));
        mode_badge.add_css_class("typica-vim-badge");

        let detail_header = adw::HeaderBar::new();
        detail_header.pack_start(&palette_btn);
        detail_header.pack_start(&mode_badge);
        detail_header.pack_end(&inspector_btn);
        detail_header.pack_end(&save_btn);

        let status_label = gtk4::Label::new(None);
        status_label.set_halign(gtk4::Align::Start);
        status_label.set_wrap(true);
        status_label.add_css_class("typica-status-banner");
        status_label.set_visible(false);

        let title_entry = gtk4::Entry::new();
        title_entry.set_placeholder_text(Some("Note title"));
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
        let editor_column = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        editor_column.add_css_class("typica-editor-surface");
        editor_column.set_margin_top(8);
        editor_column.set_margin_bottom(8);
        editor_column.set_margin_start(12);
        editor_column.set_margin_end(12);
        editor_column.append(&status_label);
        editor_column.append(&title_entry);
        editor_column.append(&editor_scroller);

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

        window.set_content(Some(&outer_split));

        let im_context = gtk4::IMMulticontext::new();
        let sync_programmatic_edit = Rc::new(Cell::new(false));

        let ctx = Rc::new(RefCell::new(AppContext {
            workspace,
            key_controller,
            css,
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
            inspector_box,
            inspector_meta_label,
            sync_programmatic_edit: sync_programmatic_edit.clone(),
        }));

        {
            let mut guard = ctx.borrow_mut();
            guard.refresh_sidebar();
            guard.refresh_item_list(None);
            guard.update_mode_badge();
            guard.apply_adaptive_layout(1240);
        }
        AppContext::sync_editor_from_draft(&ctx);

        {
            let ctx_ref = ctx.clone();
            sidebar_list.connect_row_activated(move |_list, row| {
                let name = row.widget_name().to_string();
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
                        guard.css.apply(&resolved);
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
            editor_buffer.connect_changed(move |buf| {
                if sync_flag.get() {
                    return;
                }
                let start = buf.start_iter();
                let end = buf.end_iter();
                ctx_ref
                    .borrow_mut()
                    .workspace
                    .layout_mut()
                    .draft
                    .content_draft = buf.text(&start, &end, false).to_string();
            });
        }

        {
            let ctx_ref = ctx.clone();
            im_context.connect_preedit_start(move |_| {
                ctx_ref
                    .borrow_mut()
                    .key_controller
                    .ime_mut()
                    .on_preedit_start();
            });
        }

        {
            let ctx_ref = ctx.clone();
            im_context.connect_preedit_changed(move |im| {
                let (text, _attrs, cursor_pos) = im.preedit_string();
                ctx_ref
                    .borrow_mut()
                    .key_controller
                    .ime_mut()
                    .on_preedit_changed(text.as_str(), cursor_pos.max(0) as usize);
            });
        }

        {
            let ctx_ref = ctx.clone();
            im_context.connect_preedit_end(move |_| {
                let (outcome, editor_buffer, im_context) = {
                    let mut guard = ctx_ref.borrow_mut();
                    let outcome = guard.key_controller.on_ime_preedit_end();
                    guard.update_mode_badge();
                    (
                        outcome,
                        guard.editor_buffer.clone(),
                        guard.im_context.clone(),
                    )
                };
                AppContext::apply_ime_actions(&editor_buffer, &im_context, &outcome.ime_actions);
            });
        }

        {
            let ctx_ref = ctx.clone();
            im_context.connect_commit(move |_, text| {
                let (outcome, editor_buffer, im_context) = {
                    let mut guard = ctx_ref.borrow_mut();
                    let outcome = guard.key_controller.on_ime_commit(text);
                    guard.update_mode_badge();
                    (
                        outcome,
                        guard.editor_buffer.clone(),
                        guard.im_context.clone(),
                    )
                };
                AppContext::apply_ime_actions(&editor_buffer, &im_context, &outcome.ime_actions);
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

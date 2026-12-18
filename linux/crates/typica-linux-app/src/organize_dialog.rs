use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use typica_linux_core::LinuxFolderPatch;
use typica_model::{AiIndexPolicy, Folder, Tag};

pub trait OrganizeUiContext {
    fn snapshot_folders(&self) -> Vec<Folder>;
    fn snapshot_tags(&self) -> Vec<Tag>;
    fn is_app_locked(&self) -> bool;
    fn create_folder_with_policy(
        &mut self,
        name: &str,
        parent_id: Option<String>,
        is_vault: bool,
        ai_index_policy: AiIndexPolicy,
    ) -> Result<Folder, String>;
    fn update_folder(&mut self, id: &str, patch: LinuxFolderPatch) -> Result<Folder, String>;
    fn delete_folder(&mut self, id: &str, permanent: bool) -> Result<(), String>;
    fn create_tag(&mut self, name: &str, color: Option<&str>) -> Result<Tag, String>;
    fn delete_tag(&mut self, id: &str, permanent: bool) -> Result<(), String>;
    fn select_tag_filter(&mut self, name: &str) -> Result<(), String>;
}

pub(crate) fn ai_policy_index(policy: AiIndexPolicy) -> u32 {
    match policy {
        AiIndexPolicy::Inherit => 0,
        AiIndexPolicy::Enabled => 1,
        AiIndexPolicy::Disabled => 2,
    }
}

pub(crate) fn ai_policy_from_index(idx: u32) -> AiIndexPolicy {
    match idx {
        1 => AiIndexPolicy::Enabled,
        2 => AiIndexPolicy::Disabled,
        _ => AiIndexPolicy::Inherit,
    }
}

pub(crate) fn parse_comma_separated_tags(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

pub(crate) fn format_folder_row_label(folder: &Folder, all_folders: &[Folder]) -> String {
    let parent_name = folder
        .parent_id
        .as_deref()
        .and_then(|pid| all_folders.iter().find(|f| f.id == pid))
        .map(|p| format!("{} / ", p.name))
        .unwrap_or_default();
    let vault_tag = if folder.is_vault { " [Vault]" } else { "" };
    format!(
        "{parent_name}{}{vault_tag} · AI: {}",
        folder.name,
        folder.ai_index_policy.as_str()
    )
}

pub(crate) type ParentChoice = (Option<String>, String);

pub(crate) fn build_parent_folder_choices(
    all_folders: &[Folder],
    exclude_folder_id: Option<&str>,
) -> Vec<ParentChoice> {
    let mut excluded = HashSet::new();
    if let Some(root_id) = exclude_folder_id {
        let mut queue = vec![root_id.to_string()];
        while let Some(cur) = queue.pop() {
            if !excluded.insert(cur.clone()) {
                continue;
            }
            for f in all_folders {
                if f.parent_id.as_deref() == Some(cur.as_str()) {
                    queue.push(f.id.clone());
                }
            }
        }
    }
    let mut choices = vec![(None, "(Top-level)".to_string())];
    for folder in all_folders {
        if excluded.contains(&folder.id) {
            continue;
        }
        let suffix = if folder.is_vault { " [Vault]" } else { "" };
        choices.push((Some(folder.id.clone()), format!("{}{suffix}", folder.name)));
    }
    choices
}

pub(crate) fn format_tag_row_label(tag: &Tag) -> String {
    match tag
        .color
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        Some(color) => format!("#{} ({color})", tag.name),
        None => format!("#{}", tag.name),
    }
}

fn clear_list_box(list: &gtk4::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

type RefreshUiCallback = Rc<dyn Fn()>;
type RefreshUiSlot = RefCell<Option<RefreshUiCallback>>;
type ParentChoiceList = Rc<RefCell<Vec<ParentChoice>>>;
type BannerStateSlot = Rc<RefCell<Option<(String, bool)>>>;

fn invoke_refresh_ui(weak: &Weak<RefreshUiSlot>) {
    let Some(cell) = weak.upgrade() else {
        return;
    };
    let func = cell.borrow().as_ref().map(Rc::clone);
    if let Some(f) = func {
        f();
    }
}

pub fn present_folder_manager_dialog<C: OrganizeUiContext + 'static>(
    parent: &impl IsA<gtk4::Widget>,
    ctx: Rc<RefCell<C>>,
    on_state_changed: Rc<dyn Fn()>,
) {
    let dialog = adw::Dialog::builder()
        .title("Manage Folders")
        .content_width(620)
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

    let banner = gtk4::Label::new(None);
    banner.set_halign(gtk4::Align::Start);
    banner.set_wrap(true);
    banner.add_css_class("typica-status-banner");
    banner.set_visible(false);
    body.append(&banner);

    let create_group = adw::PreferencesGroup::new();
    create_group.set_title("Create Folder");
    let create_name_row = adw::EntryRow::new();
    create_name_row.set_title("Folder Name");
    let create_parent_dropdown = gtk4::DropDown::from_strings(&["(Top-level)"]);
    let create_parent_row = adw::ActionRow::new();
    create_parent_row.set_title("Parent Folder");
    create_parent_row.add_suffix(&create_parent_dropdown);
    let create_ai_dropdown = gtk4::DropDown::from_strings(&["Inherit", "Enabled", "Disabled"]);
    let create_ai_row = adw::ActionRow::new();
    create_ai_row.set_title("AI Index Policy");
    create_ai_row.add_suffix(&create_ai_dropdown);
    let create_vault_row = adw::SwitchRow::new();
    create_vault_row.set_title("Privacy Vault (e2ee_v1)");
    create_group.add(&create_name_row);
    create_group.add(&create_parent_row);
    create_group.add(&create_ai_row);
    create_group.add(&create_vault_row);
    body.append(&create_group);

    let create_btn = gtk4::Button::with_label("Create Folder");
    create_btn.add_css_class("suggested-action");
    create_btn.set_halign(gtk4::Align::Start);
    body.append(&create_btn);

    let list_heading = gtk4::Label::new(Some("Existing Folders"));
    list_heading.set_halign(gtk4::Align::Start);
    list_heading.add_css_class("heading");
    body.append(&list_heading);

    let folders_list = gtk4::ListBox::new();
    folders_list.set_selection_mode(gtk4::SelectionMode::None);
    folders_list.add_css_class("typica-viewer-card");
    body.append(&folders_list);

    let edit_group = adw::PreferencesGroup::new();
    edit_group.set_title("Edit Selected Folder");
    let edit_name_row = adw::EntryRow::new();
    edit_name_row.set_title("Rename Folder");
    let edit_parent_dropdown = gtk4::DropDown::from_strings(&["(Top-level)"]);
    let edit_parent_row = adw::ActionRow::new();
    edit_parent_row.set_title("Move to Parent");
    edit_parent_row.add_suffix(&edit_parent_dropdown);
    let edit_ai_dropdown = gtk4::DropDown::from_strings(&["Inherit", "Enabled", "Disabled"]);
    let edit_ai_row = adw::ActionRow::new();
    edit_ai_row.set_title("AI Index Policy");
    edit_ai_row.add_suffix(&edit_ai_dropdown);
    edit_group.add(&edit_name_row);
    edit_group.add(&edit_parent_row);
    edit_group.add(&edit_ai_row);
    body.append(&edit_group);

    let edit_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let save_folder_btn = gtk4::Button::with_label("Save Folder");
    save_folder_btn.add_css_class("suggested-action");
    let soft_delete_btn = gtk4::Button::with_label("Move to Trash");
    let purge_btn = gtk4::Button::with_label("Purge Permanently");
    purge_btn.add_css_class("destructive-action");
    edit_btn_row.append(&save_folder_btn);
    edit_btn_row.append(&soft_delete_btn);
    edit_btn_row.append(&purge_btn);
    body.append(&edit_btn_row);

    let scroller = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&body)
        .build();
    toolbar_view.set_content(Some(&scroller));
    dialog.set_child(Some(&toolbar_view));

    let selected_folder_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let create_parent_choices: ParentChoiceList = Rc::new(RefCell::new(Vec::new()));
    let edit_parent_choices: ParentChoiceList = Rc::new(RefCell::new(Vec::new()));
    let sync_flag = Rc::new(Cell::new(false));
    let banner_state: BannerStateSlot = Rc::new(RefCell::new(None));
    let refresh_ui_cell: Rc<RefreshUiSlot> = Rc::new(RefCell::new(None));

    let refresh_ui: RefreshUiCallback = {
        let ctx_ref = ctx.clone();
        let sync_flag = sync_flag.clone();
        let banner = banner.clone();
        let banner_state = banner_state.clone();
        let folders_list = folders_list.clone();
        let create_parent_dropdown = create_parent_dropdown.clone();
        let create_parent_choices = create_parent_choices.clone();
        let edit_parent_dropdown = edit_parent_dropdown.clone();
        let edit_parent_choices = edit_parent_choices.clone();
        let edit_name_row = edit_name_row.clone();
        let edit_ai_dropdown = edit_ai_dropdown.clone();
        let edit_group = edit_group.clone();
        let save_folder_btn = save_folder_btn.clone();
        let soft_delete_btn = soft_delete_btn.clone();
        let purge_btn = purge_btn.clone();
        let create_btn = create_btn.clone();
        let selected_folder_id = selected_folder_id.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);

        Rc::new(move || {
            let (locked, folders) = {
                let guard = ctx_ref.borrow();
                (guard.is_app_locked(), guard.snapshot_folders())
            };
            sync_flag.set(true);

            if let Some((msg, is_err)) = banner_state.borrow().as_ref() {
                if *is_err {
                    banner.add_css_class("typica-status-error");
                } else {
                    banner.remove_css_class("typica-status-error");
                }
                banner.set_text(msg);
                banner.set_visible(true);
            } else {
                banner.set_text("");
                banner.set_visible(false);
            }

            let c_choices = build_parent_folder_choices(&folders, None);
            let c_labels: Vec<&str> = c_choices.iter().map(|(_, l)| l.as_str()).collect();
            let c_model = gtk4::StringList::new(&c_labels);
            create_parent_dropdown.set_model(Some(&c_model));
            create_parent_dropdown.set_selected(0);
            *create_parent_choices.borrow_mut() = c_choices;
            create_btn.set_sensitive(!locked);

            clear_list_box(&folders_list);
            if folders.is_empty() {
                let row = gtk4::ListBoxRow::new();
                let lbl = gtk4::Label::new(Some("No folders yet."));
                lbl.set_halign(gtk4::Align::Start);
                lbl.add_css_class("dim-label");
                row.set_child(Some(&lbl));
                folders_list.append(&row);
            } else {
                for folder in &folders {
                    let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    row_box.set_margin_top(6);
                    row_box.set_margin_bottom(6);
                    row_box.set_margin_start(8);
                    row_box.set_margin_end(8);
                    let lbl = gtk4::Label::new(Some(&format_folder_row_label(folder, &folders)));
                    lbl.set_halign(gtk4::Align::Start);
                    lbl.set_hexpand(true);
                    lbl.set_wrap(true);
                    let edit_btn = gtk4::Button::with_label("Edit");
                    edit_btn.set_sensitive(!locked);
                    {
                        let sel_ref = selected_folder_id.clone();
                        let fid = folder.id.clone();
                        let r_weak = refresh_weak.clone();
                        let b_state = banner_state.clone();
                        edit_btn.connect_clicked(move |_| {
                            *sel_ref.borrow_mut() = Some(fid.clone());
                            *b_state.borrow_mut() = None;
                            invoke_refresh_ui(&r_weak);
                        });
                    }
                    row_box.append(&lbl);
                    row_box.append(&edit_btn);
                    let list_row = gtk4::ListBoxRow::new();
                    list_row.set_child(Some(&row_box));
                    folders_list.append(&list_row);
                }
            }

            let active_sel = selected_folder_id.borrow().clone();
            let active_folder = active_sel
                .as_deref()
                .and_then(|id| folders.iter().find(|f| f.id == id))
                .cloned();
            if active_folder.is_none() && active_sel.is_some() {
                *selected_folder_id.borrow_mut() = None;
            }

            if let Some(folder) = active_folder {
                edit_group.set_sensitive(!locked);
                save_folder_btn.set_sensitive(!locked);
                soft_delete_btn.set_sensitive(!locked);
                purge_btn.set_sensitive(!locked);
                edit_name_row.set_text(&folder.name);
                edit_ai_dropdown.set_selected(ai_policy_index(folder.ai_index_policy));
                let e_choices = build_parent_folder_choices(&folders, Some(&folder.id));
                let e_labels: Vec<&str> = e_choices.iter().map(|(_, l)| l.as_str()).collect();
                let e_model = gtk4::StringList::new(&e_labels);
                edit_parent_dropdown.set_model(Some(&e_model));
                let p_idx = e_choices
                    .iter()
                    .position(|(id, _)| *id == folder.parent_id)
                    .unwrap_or(0);
                edit_parent_dropdown.set_selected(p_idx as u32);
                *edit_parent_choices.borrow_mut() = e_choices;
            } else {
                edit_group.set_sensitive(false);
                save_folder_btn.set_sensitive(false);
                soft_delete_btn.set_sensitive(false);
                purge_btn.set_sensitive(false);
                edit_name_row.set_text("");
                edit_ai_dropdown.set_selected(0);
                let empty_model = gtk4::StringList::new(&["(Top-level)"]);
                edit_parent_dropdown.set_model(Some(&empty_model));
                edit_parent_dropdown.set_selected(0);
                edit_parent_choices.borrow_mut().clear();
            }

            sync_flag.set(false);
        })
    };
    *refresh_ui_cell.borrow_mut() = Some(refresh_ui);

    {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let name_row = create_name_row.clone();
        let parent_dd = create_parent_dropdown.clone();
        let parent_choices = create_parent_choices.clone();
        let ai_dd = create_ai_dropdown.clone();
        let vault_row = create_vault_row.clone();
        let banner_state = banner_state.clone();
        let selected_folder_id = selected_folder_id.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        create_btn.connect_clicked(move |_| {
            let name = name_row.text().trim().to_string();
            let parent_id = parent_choices
                .borrow()
                .get(parent_dd.selected() as usize)
                .and_then(|(id, _)| id.clone());
            let policy = ai_policy_from_index(ai_dd.selected());
            let is_vault = vault_row.is_active();
            let res = ctx_ref
                .borrow_mut()
                .create_folder_with_policy(&name, parent_id, is_vault, policy);
            match res {
                Ok(created) => {
                    name_row.set_text("");
                    *selected_folder_id.borrow_mut() = Some(created.id);
                    *banner_state.borrow_mut() =
                        Some((format!("Created folder '{}'.", created.name), false));
                    on_changed();
                }
                Err(err) => {
                    *banner_state.borrow_mut() = Some((err, true));
                }
            }
            invoke_refresh_ui(&refresh_weak);
        });
    }

    {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let selected_folder_id = selected_folder_id.clone();
        let edit_name_row = edit_name_row.clone();
        let edit_parent_dd = edit_parent_dropdown.clone();
        let edit_parent_choices = edit_parent_choices.clone();
        let edit_ai_dd = edit_ai_dropdown.clone();
        let banner_state = banner_state.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        save_folder_btn.connect_clicked(move |_| {
            let Some(fid) = selected_folder_id.borrow().clone() else {
                return;
            };
            let new_name = edit_name_row.text().trim().to_string();
            let chosen_parent = edit_parent_choices
                .borrow()
                .get(edit_parent_dd.selected() as usize)
                .and_then(|(id, _)| id.clone());
            let patch = LinuxFolderPatch {
                name: Some(new_name),
                parent_id: chosen_parent.clone(),
                clear_parent: chosen_parent.is_none(),
                ai_index_policy: Some(ai_policy_from_index(edit_ai_dd.selected())),
                ..Default::default()
            };
            let res = ctx_ref.borrow_mut().update_folder(&fid, patch);
            match res {
                Ok(updated) => {
                    *banner_state.borrow_mut() =
                        Some((format!("Updated folder '{}'.", updated.name), false));
                    on_changed();
                }
                Err(err) => {
                    *banner_state.borrow_mut() = Some((err, true));
                }
            }
            invoke_refresh_ui(&refresh_weak);
        });
    }

    for (btn, permanent, verb) in [
        (soft_delete_btn, false, "Moved folder to trash."),
        (purge_btn, true, "Permanently purged folder."),
    ] {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let selected_folder_id = selected_folder_id.clone();
        let banner_state = banner_state.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        btn.connect_clicked(move |_| {
            let Some(fid) = selected_folder_id.borrow().clone() else {
                return;
            };
            let res = ctx_ref.borrow_mut().delete_folder(&fid, permanent);
            match res {
                Ok(()) => {
                    *selected_folder_id.borrow_mut() = None;
                    *banner_state.borrow_mut() = Some((verb.to_string(), false));
                    on_changed();
                }
                Err(err) => {
                    *banner_state.borrow_mut() = Some((err, true));
                }
            }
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
    {
        let refresh_cell = refresh_ui_cell.clone();
        let list_weak = glib::object::ObjectExt::downgrade(&folders_list);
        dialog.connect_closed(move |_| {
            if let Some(list) = list_weak.upgrade() {
                clear_list_box(&list);
            }
            *refresh_cell.borrow_mut() = None;
        });
    }

    invoke_refresh_ui(&Rc::downgrade(&refresh_ui_cell));
    dialog.present(Some(parent));
}

pub fn present_tag_manager_dialog<C: OrganizeUiContext + 'static>(
    parent: &impl IsA<gtk4::Widget>,
    ctx: Rc<RefCell<C>>,
    on_state_changed: Rc<dyn Fn()>,
) {
    let dialog = adw::Dialog::builder()
        .title("Manage Tags")
        .content_width(560)
        .content_height(620)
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

    let banner = gtk4::Label::new(None);
    banner.set_halign(gtk4::Align::Start);
    banner.set_wrap(true);
    banner.add_css_class("typica-status-banner");
    banner.set_visible(false);
    body.append(&banner);

    let create_group = adw::PreferencesGroup::new();
    create_group.set_title("Create Tag");
    let tag_name_row = adw::EntryRow::new();
    tag_name_row.set_title("Tag Name (e.g. research/llm)");
    let tag_color_row = adw::EntryRow::new();
    tag_color_row.set_title("Color Hex (optional, e.g. #2563eb)");
    create_group.add(&tag_name_row);
    create_group.add(&tag_color_row);
    body.append(&create_group);

    let create_btn = gtk4::Button::with_label("Create Tag");
    create_btn.add_css_class("suggested-action");
    create_btn.set_halign(gtk4::Align::Start);
    body.append(&create_btn);

    let list_heading = gtk4::Label::new(Some("Workspace Tags"));
    list_heading.set_halign(gtk4::Align::Start);
    list_heading.add_css_class("heading");
    body.append(&list_heading);

    let tags_list = gtk4::ListBox::new();
    tags_list.set_selection_mode(gtk4::SelectionMode::None);
    tags_list.add_css_class("typica-viewer-card");
    body.append(&tags_list);

    let scroller = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&body)
        .build();
    toolbar_view.set_content(Some(&scroller));
    dialog.set_child(Some(&toolbar_view));

    let banner_state: BannerStateSlot = Rc::new(RefCell::new(None));
    let refresh_ui_cell: Rc<RefreshUiSlot> = Rc::new(RefCell::new(None));

    let refresh_ui: RefreshUiCallback = {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let banner = banner.clone();
        let banner_state = banner_state.clone();
        let tags_list = tags_list.clone();
        let create_btn = create_btn.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let dlg_weak = glib::object::ObjectExt::downgrade(&dialog);

        Rc::new(move || {
            let (locked, tags) = {
                let guard = ctx_ref.borrow();
                (guard.is_app_locked(), guard.snapshot_tags())
            };
            create_btn.set_sensitive(!locked);
            if let Some((msg, is_err)) = banner_state.borrow().as_ref() {
                if *is_err {
                    banner.add_css_class("typica-status-error");
                } else {
                    banner.remove_css_class("typica-status-error");
                }
                banner.set_text(msg);
                banner.set_visible(true);
            } else {
                banner.set_text("");
                banner.set_visible(false);
            }

            clear_list_box(&tags_list);
            if tags.is_empty() {
                let row = gtk4::ListBoxRow::new();
                let lbl = gtk4::Label::new(Some("No tags yet."));
                lbl.set_halign(gtk4::Align::Start);
                lbl.add_css_class("dim-label");
                row.set_child(Some(&lbl));
                tags_list.append(&row);
            } else {
                for tag in &tags {
                    let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    row_box.set_margin_top(6);
                    row_box.set_margin_bottom(6);
                    row_box.set_margin_start(8);
                    row_box.set_margin_end(8);
                    let lbl = gtk4::Label::new(Some(&format_tag_row_label(tag)));
                    lbl.set_halign(gtk4::Align::Start);
                    lbl.set_hexpand(true);
                    lbl.set_wrap(true);

                    let filter_btn = gtk4::Button::with_label("Filter");
                    filter_btn.set_sensitive(!locked);
                    {
                        let ctx_inner = ctx_ref.clone();
                        let on_ch = on_changed.clone();
                        let t_name = tag.name.clone();
                        let b_state = banner_state.clone();
                        let r_weak = refresh_weak.clone();
                        let dw = dlg_weak.clone();
                        filter_btn.connect_clicked(move |_| {
                            let res = ctx_inner.borrow_mut().select_tag_filter(&t_name);
                            match res {
                                Ok(()) => {
                                    on_ch();
                                    if let Some(d) = dw.upgrade() {
                                        d.close();
                                    }
                                }
                                Err(err) => {
                                    *b_state.borrow_mut() = Some((err, true));
                                    invoke_refresh_ui(&r_weak);
                                }
                            }
                        });
                    }

                    let trash_btn = gtk4::Button::with_label("Trash");
                    trash_btn.set_sensitive(!locked);
                    {
                        let ctx_inner = ctx_ref.clone();
                        let on_ch = on_changed.clone();
                        let tid = tag.id.clone();
                        let b_state = banner_state.clone();
                        let r_weak = refresh_weak.clone();
                        trash_btn.connect_clicked(move |_| {
                            let res = ctx_inner.borrow_mut().delete_tag(&tid, false);
                            match res {
                                Ok(()) => {
                                    *b_state.borrow_mut() =
                                        Some(("Moved tag to trash.".to_string(), false));
                                    on_ch();
                                }
                                Err(err) => {
                                    *b_state.borrow_mut() = Some((err, true));
                                }
                            }
                            invoke_refresh_ui(&r_weak);
                        });
                    }

                    let purge_btn = gtk4::Button::with_label("Purge");
                    purge_btn.add_css_class("destructive-action");
                    purge_btn.set_sensitive(!locked);
                    {
                        let ctx_inner = ctx_ref.clone();
                        let on_ch = on_changed.clone();
                        let tid = tag.id.clone();
                        let b_state = banner_state.clone();
                        let r_weak = refresh_weak.clone();
                        purge_btn.connect_clicked(move |_| {
                            let res = ctx_inner.borrow_mut().delete_tag(&tid, true);
                            match res {
                                Ok(()) => {
                                    *b_state.borrow_mut() =
                                        Some(("Permanently purged tag.".to_string(), false));
                                    on_ch();
                                }
                                Err(err) => {
                                    *b_state.borrow_mut() = Some((err, true));
                                }
                            }
                            invoke_refresh_ui(&r_weak);
                        });
                    }

                    row_box.append(&lbl);
                    row_box.append(&filter_btn);
                    row_box.append(&trash_btn);
                    row_box.append(&purge_btn);
                    let list_row = gtk4::ListBoxRow::new();
                    list_row.set_child(Some(&row_box));
                    tags_list.append(&list_row);
                }
            }
        })
    };
    *refresh_ui_cell.borrow_mut() = Some(refresh_ui);

    {
        let ctx_ref = ctx.clone();
        let on_changed = on_state_changed.clone();
        let name_row = tag_name_row.clone();
        let color_row = tag_color_row.clone();
        let banner_state = banner_state.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        create_btn.connect_clicked(move |_| {
            let name = name_row.text().trim().to_string();
            let color_txt = color_row.text().trim().to_string();
            let color_opt = (!color_txt.is_empty()).then_some(color_txt.as_str());
            let res = ctx_ref.borrow_mut().create_tag(&name, color_opt);
            match res {
                Ok(created) => {
                    name_row.set_text("");
                    color_row.set_text("");
                    *banner_state.borrow_mut() =
                        Some((format!("Created tag '#{}'.", created.name), false));
                    on_changed();
                }
                Err(err) => {
                    *banner_state.borrow_mut() = Some((err, true));
                }
            }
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
    {
        let refresh_cell = refresh_ui_cell.clone();
        let list_weak = glib::object::ObjectExt::downgrade(&tags_list);
        dialog.connect_closed(move |_| {
            if let Some(list) = list_weak.upgrade() {
                clear_list_box(&list);
            }
            *refresh_cell.borrow_mut() = None;
        });
    }

    invoke_refresh_ui(&Rc::downgrade(&refresh_ui_cell));
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_folder(id: &str, name: &str, parent_id: Option<&str>, is_vault: bool) -> Folder {
        Folder {
            id: id.to_string(),
            parent_id: parent_id.map(str::to_string),
            name: name.to_string(),
            icon: None,
            sort_order: 0,
            is_vault,
            ai_index_policy: AiIndexPolicy::Inherit,
            created_at: 0,
            updated_at: 0,
            deleted_at: None,
        }
    }

    #[test]
    fn parent_folder_choices_exclude_self_and_descendants_and_tags_dedupe() {
        let root = sample_folder("f1", "Root", None, false);
        let child = sample_folder("f2", "Child", Some("f1"), false);
        let grand = sample_folder("f3", "Grand", Some("f2"), false);
        let sibling = sample_folder("f4", "Vault", None, true);
        let folders = vec![root.clone(), child, grand, sibling];

        let choices = build_parent_folder_choices(&folders, Some("f1"));
        assert_eq!(
            choices,
            vec![
                (None, "(Top-level)".to_string()),
                (Some("f4".to_string()), "Vault [Vault]".to_string()),
            ]
        );
        assert_eq!(
            parse_comma_separated_tags(" linux , gtk4, , linux , rust "),
            vec!["linux", "gtk4", "rust"]
        );
        assert_eq!(
            format_folder_row_label(&root, &folders),
            "Root · AI: inherit"
        );
    }
}

use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use typica_keymap::CommandId;
use typica_linux_core::rank_commands;

fn clear_list_box(list: &gtk4::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

pub fn present_command_palette<F>(parent: &impl IsA<gtk4::Widget>, on_select: F)
where
    F: Fn(CommandId) + 'static,
{
    let dialog = adw::Dialog::builder()
        .title("Command Palette")
        .content_width(520)
        .content_height(420)
        .build();
    dialog.add_css_class("typica-command-palette");

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    root.set_margin_top(12);
    root.set_margin_bottom(12);
    root.set_margin_start(12);
    root.set_margin_end(12);

    let search = gtk4::SearchEntry::new();
    search.set_placeholder_text(Some("Type a command (e.g. Vim, Preview, Sync)..."));
    root.append(&search);

    let scroller = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .build();
    let list = gtk4::ListBox::new();
    list.set_selection_mode(gtk4::SelectionMode::Single);
    scroller.set_child(Some(&list));
    root.append(&scroller);

    let on_select = Rc::new(on_select);

    let populate = {
        let list = list.clone();
        move |query: &str| {
            clear_list_box(&list);
            for m in rank_commands(query).into_iter().take(40) {
                let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row_box.add_css_class("typica-item-row");
                let title = gtk4::Label::new(Some(m.descriptor.title));
                title.set_halign(gtk4::Align::Start);
                title.set_hexpand(true);
                let id_lbl = gtk4::Label::new(Some(m.descriptor.canonical_id));
                id_lbl.add_css_class("dim-label");
                row_box.append(&title);
                row_box.append(&id_lbl);

                let row = gtk4::ListBoxRow::new();
                row.set_widget_name(m.descriptor.canonical_id);
                row.set_child(Some(&row_box));
                list.append(&row);
            }
            if let Some(first) = list.row_at_index(0) {
                list.select_row(Some(&first));
            }
        }
    };

    populate("");

    {
        let populate = populate.clone();
        search.connect_search_changed(move |entry| {
            populate(&entry.text());
        });
    }

    {
        let dialog_ref = dialog.clone();
        let on_select = on_select.clone();
        list.connect_row_activated(move |_list, row| {
            if let Ok(cmd) = row.widget_name().as_str().parse::<CommandId>() {
                dialog_ref.close();
                on_select(cmd);
            }
        });
    }

    {
        let list_ref = list.clone();
        let dialog_ref = dialog.clone();
        let on_select = on_select.clone();
        search.connect_activate(move |_| {
            if let Some(row) = list_ref.selected_row().or_else(|| list_ref.row_at_index(0))
                && let Ok(cmd) = row.widget_name().as_str().parse::<CommandId>()
            {
                dialog_ref.close();
                on_select(cmd);
            }
        });
    }

    dialog.set_child(Some(&root));
    dialog.present(Some(parent));
    search.grab_focus();
}

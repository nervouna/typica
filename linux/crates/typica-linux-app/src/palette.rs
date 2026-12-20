use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use typica_keymap::CommandId;
use typica_linux_core::rank_commands;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteSelection {
    Command(CommandId),
    GraphOpen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaletteEntry {
    pub title: &'static str,
    pub canonical_id: &'static str,
    pub hint: &'static str,
    pub selection: PaletteSelection,
}

pub fn resolve_palette_selection(id: &str) -> Option<PaletteSelection> {
    if id == "graph.open" {
        Some(PaletteSelection::GraphOpen)
    } else {
        id.parse::<CommandId>().ok().map(PaletteSelection::Command)
    }
}

pub fn rank_palette_entries(query: &str) -> Vec<PaletteEntry> {
    let trimmed = query.trim().to_lowercase();
    let graph_entry = PaletteEntry {
        title: "Open Knowledge Graph",
        canonical_id: "graph.open",
        hint: "Ctrl+G",
        selection: PaletteSelection::GraphOpen,
    };
    let graph_matches = trimmed.is_empty()
        || "open knowledge graph".contains(&trimmed)
        || "graph.open".contains(&trimmed)
        || "ctrl+g".contains(&trimmed);

    let mut out: Vec<PaletteEntry> = Vec::new();
    if graph_matches && trimmed.contains("graph") {
        out.push(graph_entry);
    }

    for m in rank_commands(query) {
        out.push(PaletteEntry {
            title: m.descriptor.title,
            canonical_id: m.descriptor.canonical_id,
            hint: match m.descriptor.id {
                CommandId::NavSearch => "Ctrl+Shift+F",
                _ => "",
            },
            selection: PaletteSelection::Command(m.descriptor.id),
        });
    }

    if graph_matches && !trimmed.contains("graph") {
        out.push(graph_entry);
    }

    out.truncate(40);
    out
}

fn clear_list_box(list: &gtk4::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

pub fn present_command_palette<F>(parent: &impl IsA<gtk4::Widget>, on_select: F)
where
    F: Fn(PaletteSelection) + 'static,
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
    search.set_placeholder_text(Some("Type a command (e.g. Graph, Vim, Preview, Sync)..."));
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
            for entry in rank_palette_entries(query) {
                let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row_box.add_css_class("typica-item-row");
                let title = gtk4::Label::new(Some(entry.title));
                title.set_halign(gtk4::Align::Start);
                title.set_hexpand(true);
                let meta_text = if entry.hint.is_empty() {
                    entry.canonical_id.to_string()
                } else {
                    format!("{} · {}", entry.canonical_id, entry.hint)
                };
                let id_lbl = gtk4::Label::new(Some(&meta_text));
                id_lbl.add_css_class("dim-label");
                row_box.append(&title);
                row_box.append(&id_lbl);

                let row = gtk4::ListBoxRow::new();
                row.set_widget_name(entry.canonical_id);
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
            if let Some(selection) = resolve_palette_selection(row.widget_name().as_str()) {
                dialog_ref.close();
                on_select(selection);
            }
        });
    }

    {
        let list_ref = list.clone();
        let dialog_ref = dialog.clone();
        let on_select = on_select.clone();
        search.connect_activate(move |_| {
            if let Some(row) = list_ref.selected_row().or_else(|| list_ref.row_at_index(0))
                && let Some(selection) = resolve_palette_selection(row.widget_name().as_str())
            {
                dialog_ref.close();
                on_select(selection);
            }
        });
    }

    dialog.set_child(Some(&root));
    dialog.present(Some(parent));
    search.grab_focus();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_includes_and_resolves_graph_open() {
        let matched = rank_palette_entries("graph");
        assert!(
            matched
                .iter()
                .any(|e| e.canonical_id == "graph.open"
                    && e.selection == PaletteSelection::GraphOpen)
        );
        assert_eq!(
            resolve_palette_selection("graph.open"),
            Some(PaletteSelection::GraphOpen)
        );
        assert_eq!(
            resolve_palette_selection("nav.command_palette"),
            Some(PaletteSelection::Command(CommandId::NavCommandPalette))
        );
    }

    #[test]
    fn palette_ranks_and_resolves_formatting_indent_focus_history_and_tab_commands() {
        let cases = [
            (
                "toggle bold",
                "editor.toggle_bold",
                CommandId::EditorToggleBold,
            ),
            (
                "toggle italic",
                "editor.toggle_italic",
                CommandId::EditorToggleItalic,
            ),
            (
                "toggle inline code",
                "editor.toggle_code",
                CommandId::EditorToggleCode,
            ),
            (
                "insert link",
                "editor.insert_link",
                CommandId::EditorInsertLink,
            ),
            ("indent", "editor.indent", CommandId::EditorIndent),
            ("outdent", "editor.outdent", CommandId::EditorOutdent),
            (
                "focus sidebar",
                "nav.focus_sidebar",
                CommandId::NavFocusSidebar,
            ),
            ("focus item list", "nav.focus_list", CommandId::NavFocusList),
            (
                "focus editor",
                "nav.focus_editor",
                CommandId::NavFocusEditor,
            ),
            (
                "focus inspector",
                "nav.focus_inspector",
                CommandId::NavFocusInspector,
            ),
            ("navigate back", "nav.back", CommandId::NavBack),
            ("navigate forward", "nav.forward", CommandId::NavForward),
            ("next tab", "nav.next_tab", CommandId::NavNextTab),
            ("previous tab", "nav.prev_tab", CommandId::NavPrevTab),
            ("close tab", "nav.close_tab", CommandId::NavCloseTab),
            (
                "switch buffer",
                "emacs.switch_buffer",
                CommandId::EmacsSwitchBuffer,
            ),
            (
                "kill buffer",
                "emacs.kill_buffer",
                CommandId::EmacsKillBuffer,
            ),
            ("toggle pin", "item.pin_toggle", CommandId::ItemPinToggle),
            (
                "split below",
                "emacs.split_window_below",
                CommandId::EmacsSplitWindowBelow,
            ),
            (
                "split right",
                "emacs.split_window_right",
                CommandId::EmacsSplitWindowRight,
            ),
            (
                "delete other windows",
                "emacs.delete_other_windows",
                CommandId::EmacsDeleteOtherWindows,
            ),
            (
                "other window",
                "emacs.other_window",
                CommandId::EmacsOtherWindow,
            ),
            (
                "isearch forward",
                "emacs.isearch_forward",
                CommandId::EmacsIsearchForward,
            ),
            (
                "isearch backward",
                "emacs.isearch_backward",
                CommandId::EmacsIsearchBackward,
            ),
            (
                "vim search forward",
                "vim.search_forward",
                CommandId::VimSearchForward,
            ),
            (
                "vim search backward",
                "vim.search_backward",
                CommandId::VimSearchBackward,
            ),
            (
                "vim search next",
                "vim.search_next",
                CommandId::VimSearchNext,
            ),
            (
                "vim search previous",
                "vim.search_prev",
                CommandId::VimSearchPrev,
            ),
            (
                "emacs find file",
                "emacs.find_file",
                CommandId::EmacsFindFile,
            ),
            (
                "emacs execute command",
                "emacs.execute_extended_command",
                CommandId::EmacsExecuteExtendedCommand,
            ),
            ("workspace search", "nav.search", CommandId::NavSearch),
        ];
        for (query, canonical_id, expected_cmd) in cases {
            let ranked = rank_palette_entries(query);
            assert!(
                ranked.iter().any(|e| e.canonical_id == canonical_id
                    && e.selection == PaletteSelection::Command(expected_cmd)),
                "missing palette entry {canonical_id} for query {query}"
            );
            assert_eq!(
                resolve_palette_selection(canonical_id),
                Some(PaletteSelection::Command(expected_cmd))
            );
        }
    }
}

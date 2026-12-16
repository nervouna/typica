use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use typica_model::ItemKind;

pub fn present_quick_capture<F>(parent: &impl IsA<gtk4::Widget>, on_capture: F)
where
    F: Fn(String, ItemKind, String) + 'static,
{
    let dialog = adw::Dialog::builder()
        .title("Quick Capture")
        .content_width(500)
        .content_height(360)
        .build();
    dialog.add_css_class("typica-quick-capture");

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    let cancel_btn = gtk4::Button::with_label("Cancel");
    let save_btn = gtk4::Button::with_label("Capture");
    save_btn.add_css_class("suggested-action");
    header.pack_start(&cancel_btn);
    header.pack_end(&save_btn);
    toolbar_view.add_top_bar(&header);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    body.set_margin_top(12);
    body.set_margin_bottom(12);
    body.set_margin_start(12);
    body.set_margin_end(12);

    let title_entry = gtk4::Entry::new();
    title_entry.set_placeholder_text(Some("Title"));
    body.append(&title_entry);

    let kinds = [
        ("Markdown", ItemKind::Markdown),
        ("Plaintext", ItemKind::Plaintext),
        ("JSON", ItemKind::Json),
        ("JSONL", ItemKind::Jsonl),
        ("XML", ItemKind::Xml),
        ("HTML", ItemKind::Html),
        ("Link", ItemKind::Link),
    ];
    let kind_labels: Vec<&str> = kinds.iter().map(|(l, _)| *l).collect();
    let kind_dropdown = gtk4::DropDown::from_strings(&kind_labels);
    body.append(&kind_dropdown);

    let scroller = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .build();
    let text_view = gtk4::TextView::new();
    text_view.set_wrap_mode(gtk4::WrapMode::WordChar);
    text_view.add_css_class("typica-prose-editor");
    scroller.set_child(Some(&text_view));
    body.append(&scroller);

    toolbar_view.set_content(Some(&body));
    dialog.set_child(Some(&toolbar_view));

    {
        let dialog_ref = dialog.clone();
        cancel_btn.connect_clicked(move |_| {
            dialog_ref.close();
        });
    }

    let on_capture = Rc::new(on_capture);
    {
        let dialog_ref = dialog.clone();
        let title_ref = title_entry.clone();
        let kind_ref = kind_dropdown;
        let buffer = text_view.buffer();
        save_btn.connect_clicked(move |_| {
            let title = title_ref.text().trim().to_string();
            let resolved_title = if title.is_empty() {
                "Untitled Note".to_string()
            } else {
                title
            };
            let selected_kind = kinds
                .get(kind_ref.selected() as usize)
                .map(|(_, k)| *k)
                .unwrap_or(ItemKind::Markdown);
            let start = buffer.start_iter();
            let end = buffer.end_iter();
            let content = buffer.text(&start, &end, false).to_string();
            dialog_ref.close();
            on_capture(resolved_title, selected_kind, content);
        });
    }

    dialog.present(Some(parent));
    title_entry.grab_focus();
}

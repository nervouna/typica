use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use typica_linux_core::{ThemeStudioDraft, generate_gtk_css};
use typica_theme::{ResolvedTheme, builtin_presets};

pub fn format_studio_css_preview(draft: &ThemeStudioDraft) -> Result<String, String> {
    let resolved = draft.resolve().map_err(|e| e.to_string())?;
    Ok(generate_gtk_css(&resolved))
}

pub fn present_theme_studio<FP, FS, FR>(
    parent: &impl IsA<gtk4::Widget>,
    initial_theme: ResolvedTheme,
    custom_themes: Vec<ResolvedTheme>,
    on_preview: FP,
    on_save: FS,
    on_select_preset: FR,
) where
    FP: Fn(&ResolvedTheme) + 'static,
    FS: Fn(&ThemeStudioDraft) -> Result<ResolvedTheme, String> + 'static,
    FR: Fn(&str) -> Result<ResolvedTheme, String> + 'static,
{
    let dialog = adw::Dialog::builder()
        .title("Theme & Typography Studio")
        .content_width(640)
        .content_height(680)
        .build();

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    let close_btn = gtk4::Button::with_label("Close");
    let save_btn = gtk4::Button::with_label("Save & Sync");
    save_btn.add_css_class("suggested-action");
    header.pack_start(&close_btn);
    header.pack_end(&save_btn);
    toolbar_view.add_top_bar(&header);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    body.set_margin_top(12);
    body.set_margin_bottom(12);
    body.set_margin_start(16);
    body.set_margin_end(16);

    let status_label =
        gtk4::Label::new(Some("Adjust typography, measure, CJK spacing, or colors."));
    status_label.set_halign(gtk4::Align::Start);
    status_label.set_wrap(true);
    body.append(&status_label);

    let mut all_choices: Vec<ResolvedTheme> = builtin_presets().to_vec();
    for custom in custom_themes {
        if !all_choices.iter().any(|t| t.id == custom.id) {
            all_choices.push(custom);
        }
    }
    let choice_ids: Vec<String> = all_choices.iter().map(|t| t.id.clone()).collect();
    let choice_names: Vec<&str> = all_choices.iter().map(|t| t.name.as_str()).collect();
    let preset_dropdown = gtk4::DropDown::from_strings(&choice_names);
    if let Some(pos) = choice_ids.iter().position(|id| id == &initial_theme.id) {
        preset_dropdown.set_selected(pos as u32);
    }

    let preset_group = adw::PreferencesGroup::new();
    preset_group.set_title("Active Preset / Custom Theme");
    let preset_row = adw::ActionRow::new();
    preset_row.set_title("Theme");
    preset_row.add_suffix(&preset_dropdown);
    preset_group.add(&preset_row);

    let id_row = adw::EntryRow::new();
    id_row.set_title("Custom Theme ID");
    let name_row = adw::EntryRow::new();
    name_row.set_title("Custom Theme Name");
    preset_group.add(&id_row);
    preset_group.add(&name_row);
    body.append(&preset_group);

    let font_group = adw::PreferencesGroup::new();
    font_group.set_title("Font Stacks");
    let prose_row = adw::EntryRow::new();
    prose_row.set_title("Prose Font");
    let ui_row = adw::EntryRow::new();
    ui_row.set_title("UI Font");
    let mono_row = adw::EntryRow::new();
    mono_row.set_title("Mono Font");
    let cjk_row = adw::EntryRow::new();
    cjk_row.set_title("CJK Fallback Font");
    font_group.add(&prose_row);
    font_group.add(&ui_row);
    font_group.add(&mono_row);
    font_group.add(&cjk_row);
    body.append(&font_group);

    let metrics_group = adw::PreferencesGroup::new();
    metrics_group.set_title("Typography & Measure");
    let size_row = adw::SpinRow::with_range(10.0, 32.0, 0.5);
    size_row.set_title("Font Size (pt)");
    size_row.set_digits(1);

    let line_height_row = adw::SpinRow::with_range(1.0, 3.0, 0.05);
    line_height_row.set_title("Line Height Multiple");
    line_height_row.set_digits(2);

    let para_row = adw::SpinRow::with_range(0.0, 48.0, 1.0);
    para_row.set_title("Paragraph Spacing (px)");
    para_row.set_digits(0);

    let letter_row = adw::SpinRow::with_range(-1.0, 8.0, 0.25);
    letter_row.set_title("Letter Spacing (px)");
    letter_row.set_digits(2);

    let measure_row = adw::SpinRow::with_range(36.0, 160.0, 2.0);
    measure_row.set_title("Line Measure (chars)");
    measure_row.set_digits(0);

    let cjk_spacing_row = adw::SwitchRow::new();
    cjk_spacing_row.set_title("CJK-Latin Auto Spacing");

    metrics_group.add(&size_row);
    metrics_group.add(&line_height_row);
    metrics_group.add(&para_row);
    metrics_group.add(&letter_row);
    metrics_group.add(&measure_row);
    metrics_group.add(&cjk_spacing_row);
    body.append(&metrics_group);

    let colors_group = adw::PreferencesGroup::new();
    colors_group.set_title("Palette Hex Tokens");
    let bg_row = adw::EntryRow::new();
    bg_row.set_title("Background Primary");
    let fg_row = adw::EntryRow::new();
    fg_row.set_title("Foreground Primary");
    let accent_row = adw::EntryRow::new();
    accent_row.set_title("Accent Color");
    let heading_row = adw::EntryRow::new();
    heading_row.set_title("Syntax Heading");
    let link_row = adw::EntryRow::new();
    link_row.set_title("Syntax Link");
    let code_row = adw::EntryRow::new();
    code_row.set_title("Syntax Code");
    colors_group.add(&bg_row);
    colors_group.add(&fg_row);
    colors_group.add(&accent_row);
    colors_group.add(&heading_row);
    colors_group.add(&link_row);
    colors_group.add(&code_row);
    body.append(&colors_group);

    let css_preview_view = gtk4::TextView::new();
    css_preview_view.set_editable(false);
    css_preview_view.set_height_request(140);
    css_preview_view.add_css_class("typica-mono-editor");
    let css_preview_buf = css_preview_view.buffer();
    body.append(&gtk4::Label::new(Some("Generated GTK CSS Preview")));
    body.append(&css_preview_view);

    let scroller = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&body)
        .build();
    toolbar_view.set_content(Some(&scroller));
    dialog.set_child(Some(&toolbar_view));

    let draft_rc = Rc::new(RefCell::new(ThemeStudioDraft::from_resolved(
        &initial_theme,
    )));
    let sync_flag = Rc::new(Cell::new(false));

    let populate_from_draft = {
        let sync_flag = sync_flag.clone();
        let id_row = id_row.clone();
        let name_row = name_row.clone();
        let prose_row = prose_row.clone();
        let ui_row = ui_row.clone();
        let mono_row = mono_row.clone();
        let cjk_row = cjk_row.clone();
        let size_row = size_row.clone();
        let line_height_row = line_height_row.clone();
        let para_row = para_row.clone();
        let letter_row = letter_row.clone();
        let measure_row = measure_row.clone();
        let cjk_spacing_row = cjk_spacing_row.clone();
        let bg_row = bg_row.clone();
        let fg_row = fg_row.clone();
        let accent_row = accent_row.clone();
        let heading_row = heading_row.clone();
        let link_row = link_row.clone();
        let code_row = code_row.clone();
        let css_preview_buf = css_preview_buf.clone();
        move |draft: &ThemeStudioDraft| {
            sync_flag.set(true);
            id_row.set_text(&draft.id);
            name_row.set_text(&draft.name);
            prose_row.set_text(&draft.typography.prose_font);
            ui_row.set_text(&draft.typography.ui_font);
            mono_row.set_text(&draft.typography.mono_font);
            cjk_row.set_text(&draft.typography.cjk_fallback_font);
            size_row.set_value(draft.typography.font_size);
            line_height_row.set_value(draft.typography.line_height_multiple);
            para_row.set_value(draft.typography.paragraph_spacing);
            letter_row.set_value(draft.typography.letter_spacing);
            measure_row.set_value(draft.typography.max_line_width_chars as f64);
            cjk_spacing_row.set_active(draft.typography.cjk_latin_auto_spacing);
            bg_row.set_text(&draft.semantic.bg_primary);
            fg_row.set_text(&draft.semantic.fg_primary);
            accent_row.set_text(&draft.semantic.accent);
            heading_row.set_text(&draft.syntax.heading);
            link_row.set_text(&draft.syntax.link);
            code_row.set_text(&draft.syntax.code);
            if let Ok(css) = format_studio_css_preview(draft) {
                css_preview_buf.set_text(&css);
            }
            sync_flag.set(false);
        }
    };

    populate_from_draft(&draft_rc.borrow());

    let on_preview = Rc::new(on_preview);
    let on_save = Rc::new(on_save);
    let on_select_preset = Rc::new(on_select_preset);

    let trigger_live_preview = {
        let sync_flag = sync_flag.clone();
        let draft_rc = draft_rc.clone();
        let id_row = id_row.clone();
        let name_row = name_row.clone();
        let prose_row = prose_row.clone();
        let ui_row = ui_row.clone();
        let mono_row = mono_row.clone();
        let cjk_row = cjk_row.clone();
        let size_row = size_row.clone();
        let line_height_row = line_height_row.clone();
        let para_row = para_row.clone();
        let letter_row = letter_row.clone();
        let measure_row = measure_row.clone();
        let cjk_spacing_row = cjk_spacing_row.clone();
        let bg_row = bg_row.clone();
        let fg_row = fg_row.clone();
        let accent_row = accent_row.clone();
        let heading_row = heading_row.clone();
        let link_row = link_row.clone();
        let code_row = code_row.clone();
        let status_label = status_label.clone();
        let css_preview_buf = css_preview_buf.clone();
        let on_preview = on_preview.clone();
        move || {
            if sync_flag.get() {
                return;
            }
            let resolved_res = {
                let mut d = draft_rc.borrow_mut();
                d.id = id_row.text().to_string();
                d.name = name_row.text().to_string();
                d.typography.prose_font = prose_row.text().to_string();
                d.typography.ui_font = ui_row.text().to_string();
                d.typography.mono_font = mono_row.text().to_string();
                d.typography.cjk_fallback_font = cjk_row.text().to_string();
                d.typography.font_size = size_row.value();
                d.typography.line_height_multiple = line_height_row.value();
                d.typography.paragraph_spacing = para_row.value();
                d.typography.letter_spacing = letter_row.value();
                d.typography.max_line_width_chars =
                    measure_row.value().round().clamp(20.0, 240.0) as u32;
                d.typography.cjk_latin_auto_spacing = cjk_spacing_row.is_active();
                d.semantic.bg_primary = bg_row.text().to_string();
                d.semantic.fg_primary = fg_row.text().to_string();
                d.semantic.accent = accent_row.text().to_string();
                d.syntax.heading = heading_row.text().to_string();
                d.syntax.link = link_row.text().to_string();
                d.syntax.code = code_row.text().to_string();
                d.resolve()
            };

            match resolved_res {
                Ok(resolved) => {
                    css_preview_buf.set_text(&generate_gtk_css(&resolved));
                    status_label.set_text("Live preview active");
                    on_preview(&resolved);
                }
                Err(err) => {
                    status_label.set_text(&format!("Validation error: {err}"));
                }
            }
        }
    };

    for entry_row in [
        &id_row,
        &name_row,
        &prose_row,
        &ui_row,
        &mono_row,
        &cjk_row,
        &bg_row,
        &fg_row,
        &accent_row,
        &heading_row,
        &link_row,
        &code_row,
    ] {
        let f = trigger_live_preview.clone();
        entry_row.connect_changed(move |_| f());
    }
    for spin_row in [
        &size_row,
        &line_height_row,
        &para_row,
        &letter_row,
        &measure_row,
    ] {
        let f = trigger_live_preview.clone();
        spin_row.connect_value_notify(move |_| f());
    }
    {
        let f = trigger_live_preview.clone();
        cjk_spacing_row.connect_active_notify(move |_| f());
    }

    {
        let draft_rc = draft_rc.clone();
        let populate = populate_from_draft.clone();
        let status_label = status_label.clone();
        let on_select_preset = on_select_preset.clone();
        let sync_flag = sync_flag.clone();
        preset_dropdown.connect_selected_notify(move |dd| {
            if sync_flag.get() {
                return;
            }
            if let Some(id) = choice_ids.get(dd.selected() as usize) {
                match on_select_preset(id) {
                    Ok(resolved) => {
                        let next_draft = ThemeStudioDraft::from_resolved(&resolved);
                        *draft_rc.borrow_mut() = next_draft.clone();
                        populate(&next_draft);
                        status_label.set_text(&format!("Activated {}", resolved.name));
                    }
                    Err(err) => {
                        status_label.set_text(&format!("Failed to select theme: {err}"));
                    }
                }
            }
        });
    }

    {
        let draft_rc = draft_rc.clone();
        let status_label = status_label.clone();
        let on_save = on_save.clone();
        save_btn.connect_clicked(move |_| {
            let draft = draft_rc.borrow().clone();
            match on_save(&draft) {
                Ok(saved) => {
                    status_label.set_text(&format!("Saved & synced {} ({})", saved.name, saved.id));
                }
                Err(err) => {
                    status_label.set_text(&format!("Save failed: {err}"));
                }
            }
        });
    }

    {
        let dialog_ref = dialog.clone();
        close_btn.connect_clicked(move |_| {
            dialog_ref.close();
        });
    }

    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;
    use typica_theme::dark_preset;

    #[test]
    fn studio_draft_generates_valid_css_with_typography_overrides() {
        let mut draft = ThemeStudioDraft::from_resolved(&dark_preset());
        draft.id = "studio-dark".to_string();
        draft.name = "Studio Dark".to_string();
        draft.typography.font_size = 20.0;
        draft.typography.line_height_multiple = 1.7;
        draft.typography.cjk_latin_auto_spacing = true;
        let css = format_studio_css_preview(&draft).expect("css");
        assert!(css.contains("font-size: 20.0pt;"));
        assert!(css.contains("line-height: 1.70;"));
    }
}

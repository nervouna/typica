use std::fmt::Write;
use typica_theme::{ResolvedTheme, ThemeRegistry, resolve_custom_theme_json};

use crate::error::LinuxCoreError;

fn sanitize_font_stack(stack: &str, cjk_fallback: &str, default_linux: &str) -> String {
    let mut parts: Vec<String> = stack
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty() && !p.starts_with('-'))
        .map(|p| {
            let clean = p.trim_matches('"').trim_matches('\'');
            if clean.contains(' ') {
                format!("\"{clean}\"")
            } else {
                clean.to_string()
            }
        })
        .collect();
    for cjk in cjk_fallback
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        let clean = cjk.trim_matches('"').trim_matches('\'');
        let quoted = if clean.contains(' ') {
            format!("\"{clean}\"")
        } else {
            clean.to_string()
        };
        if !parts.iter().any(|existing| existing == &quoted) {
            parts.push(quoted);
        }
    }
    if parts.is_empty() {
        default_linux.to_string()
    } else {
        parts.join(", ")
    }
}

pub fn generate_gtk_css(theme: &ResolvedTheme) -> String {
    let s = &theme.colors.semantic;
    let syn = &theme.colors.syntax;
    let t = &theme.typography;

    let ui_fonts = sanitize_font_stack(&t.ui_font, &t.cjk_fallback_font, "Cantarell, sans-serif");
    let prose_fonts = sanitize_font_stack(&t.prose_font, &t.cjk_fallback_font, "Serif");
    let mono_fonts = sanitize_font_stack(&t.mono_font, &t.cjk_fallback_font, "monospace");
    let font_size_pt = t.font_size.clamp(10.0, 32.0);
    let ui_font_size_pt = (font_size_pt * 0.85).clamp(10.0, 22.0);

    let mut css = String::with_capacity(2048);
    let _ = writeln!(css, "@define-color window_bg_color {};", s.bg_primary);
    let _ = writeln!(css, "@define-color window_fg_color {};", s.fg_primary);
    let _ = writeln!(css, "@define-color view_bg_color {};", s.bg_primary);
    let _ = writeln!(css, "@define-color view_fg_color {};", s.fg_primary);
    let _ = writeln!(css, "@define-color headerbar_bg_color {};", s.bg_secondary);
    let _ = writeln!(css, "@define-color headerbar_fg_color {};", s.fg_primary);
    let _ = writeln!(css, "@define-color sidebar_bg_color {};", s.bg_secondary);
    let _ = writeln!(css, "@define-color sidebar_fg_color {};", s.fg_primary);
    let _ = writeln!(css, "@define-color card_bg_color {};", s.bg_elevated);
    let _ = writeln!(css, "@define-color card_fg_color {};", s.fg_primary);
    let _ = writeln!(css, "@define-color accent_bg_color {};", s.accent);
    let _ = writeln!(css, "@define-color accent_fg_color {};", s.accent_fg);
    let _ = writeln!(css, "@define-color accent_color {};", s.accent);
    let _ = writeln!(css, "@define-color success_color {};", s.success);
    let _ = writeln!(css, "@define-color warning_color {};", s.warning);
    let _ = writeln!(css, "@define-color destructive_color {};", s.error);
    let _ = writeln!(css, "@define-color typica_border {};", s.border);
    let _ = writeln!(css, "@define-color typica_border_focus {};", s.border_focus);
    let _ = writeln!(css, "@define-color typica_selection {};", s.bg_selection);
    let _ = writeln!(css, "@define-color typica_muted {};", s.fg_muted);

    let _ = writeln!(
        css,
        "window, .typica-window {{\n  background-color: {};\n  color: {};\n  font-family: {};\n  font-size: {:.1}pt;\n}}",
        s.bg_primary, s.fg_primary, ui_fonts, ui_font_size_pt
    );
    let _ = writeln!(
        css,
        ".typica-sidebar {{\n  background-color: {};\n  color: {};\n  border-right: 1px solid {};\n}}",
        s.bg_secondary, s.fg_primary, s.border
    );
    let _ = writeln!(
        css,
        ".typica-item-list {{\n  background-color: {};\n  color: {};\n  border-right: 1px solid {};\n}}",
        s.bg_primary, s.fg_primary, s.border
    );
    let _ = writeln!(
        css,
        ".typica-item-row {{\n  padding: 8px 12px;\n  border-radius: 6px;\n  color: {};\n}}",
        s.fg_primary
    );
    let _ = writeln!(
        css,
        ".typica-item-row:hover {{\n  background-color: {};\n}}",
        s.bg_hover
    );
    let _ = writeln!(
        css,
        ".typica-item-row-selected {{\n  background-color: {};\n  color: {};\n}}",
        s.bg_selection, s.fg_primary
    );
    let _ = writeln!(
        css,
        ".typica-editor-surface {{\n  background-color: {};\n  color: {};\n}}",
        s.bg_primary, s.fg_primary
    );
    let _ = writeln!(
        css,
        ".typica-prose-editor {{\n  background-color: {};\n  color: {};\n  caret-color: {};\n  font-family: {};\n  font-size: {:.1}pt;\n}}",
        s.bg_primary, s.fg_primary, s.accent, prose_fonts, font_size_pt
    );
    let _ = writeln!(
        css,
        ".typica-mono-editor {{\n  background-color: {};\n  color: {};\n  caret-color: {};\n  font-family: {};\n  font-size: {:.1}pt;\n}}",
        s.bg_primary, s.fg_primary, s.accent, mono_fonts, ui_font_size_pt
    );
    let _ = writeln!(
        css,
        ".typica-inspector {{\n  background-color: {};\n  color: {};\n  border-left: 1px solid {};\n}}",
        s.bg_secondary, s.fg_secondary, s.border
    );
    let _ = writeln!(
        css,
        ".typica-command-palette {{\n  background-color: {};\n  color: {};\n  border: 1px solid {};\n  border-radius: 12px;\n}}",
        s.bg_elevated, s.fg_primary, s.border_focus
    );
    let _ = writeln!(
        css,
        ".typica-vim-badge {{\n  background-color: {};\n  color: {};\n  border-radius: 4px;\n  padding: 2px 8px;\n  font-family: {};\n  font-weight: 600;\n}}",
        s.accent, s.accent_fg, mono_fonts
    );
    let _ = writeln!(
        css,
        ".typica-quick-capture {{\n  background-color: {};\n  color: {};\n  border: 1px solid {};\n  border-radius: 8px;\n}}",
        s.bg_elevated, s.fg_primary, s.border
    );
    let _ = writeln!(
        css,
        ".typica-status-banner {{\n  padding: 6px 10px;\n  border-radius: 6px;\n  background-color: {};\n  color: {};\n}}\n.typica-status-error {{\n  background-color: {};\n  color: {};\n  border: 1px solid {};\n}}",
        s.bg_elevated, s.fg_primary, s.bg_elevated, s.error, s.error
    );
    let _ = writeln!(
        css,
        ".typica-syntax-heading {{ color: {}; font-weight: 700; }}\n.typica-syntax-link {{ color: {}; }}\n.typica-syntax-code {{ color: {}; background-color: {}; font-family: {}; }}\n.typica-syntax-blockquote {{ color: {}; }}",
        syn.heading, syn.link, syn.code, syn.code_bg, mono_fonts, syn.blockquote
    );

    css
}

pub fn generate_gtk_css_from_id(id: &str) -> Result<String, LinuxCoreError> {
    let registry = ThemeRegistry::new();
    let resolved = registry.resolve(id)?;
    Ok(generate_gtk_css(&resolved))
}

pub fn generate_gtk_css_from_custom_json(json: &str) -> Result<String, LinuxCoreError> {
    let resolved = resolve_custom_theme_json(json)?;
    Ok(generate_gtk_css(&resolved))
}

use gtk4::gdk;
use libadwaita as adw;
use typica_linux_core::generate_gtk_css;
use typica_theme::{Appearance, ResolvedTheme};

pub struct ThemeCssController {
    provider: gtk4::CssProvider,
}

impl Default for ThemeCssController {
    fn default() -> Self {
        Self::new()
    }
}

impl ThemeCssController {
    pub fn new() -> Self {
        let provider = gtk4::CssProvider::new();
        if let Some(display) = gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        Self { provider }
    }

    #[allow(deprecated)]
    pub fn apply(&self, theme: &ResolvedTheme) {
        let css = generate_gtk_css(theme);
        self.provider.load_from_data(&css);
        let style_manager = adw::StyleManager::default();
        match theme.appearance {
            Appearance::Light => style_manager.set_color_scheme(adw::ColorScheme::ForceLight),
            Appearance::Dark => style_manager.set_color_scheme(adw::ColorScheme::ForceDark),
        }
    }
}

use typica_theme::{
    Appearance, ResolvedTheme, SemanticColors, SyntaxColors, ThemeRegistry, TypographyTokens,
    builtin_presets, resolve_custom_theme_json as core_resolve_custom_theme_json,
};

use crate::error::FfiError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiThemeAppearance {
    Light,
    Dark,
}

impl From<Appearance> for FfiThemeAppearance {
    fn from(appearance: Appearance) -> Self {
        match appearance {
            Appearance::Light => Self::Light,
            Appearance::Dark => Self::Dark,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiSemanticColors {
    pub bg_primary: String,
    pub bg_secondary: String,
    pub bg_elevated: String,
    pub bg_selection: String,
    pub bg_cursor_line: String,
    pub bg_hover: String,
    pub fg_primary: String,
    pub fg_secondary: String,
    pub fg_muted: String,
    pub accent: String,
    pub accent_fg: String,
    pub border: String,
    pub border_focus: String,
    pub success: String,
    pub warning: String,
    pub error: String,
    pub info: String,
}

impl From<SemanticColors> for FfiSemanticColors {
    fn from(c: SemanticColors) -> Self {
        Self {
            bg_primary: c.bg_primary,
            bg_secondary: c.bg_secondary,
            bg_elevated: c.bg_elevated,
            bg_selection: c.bg_selection,
            bg_cursor_line: c.bg_cursor_line,
            bg_hover: c.bg_hover,
            fg_primary: c.fg_primary,
            fg_secondary: c.fg_secondary,
            fg_muted: c.fg_muted,
            accent: c.accent,
            accent_fg: c.accent_fg,
            border: c.border,
            border_focus: c.border_focus,
            success: c.success,
            warning: c.warning,
            error: c.error,
            info: c.info,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiSyntaxColors {
    pub heading: String,
    pub link: String,
    pub code: String,
    pub code_bg: String,
    pub blockquote: String,
    pub keyword: String,
    pub string: String,
    pub number: String,
    pub comment: String,
    pub type_name: String,
    pub function: String,
    pub operator: String,
    pub tag: String,
    pub attribute: String,
}

impl From<SyntaxColors> for FfiSyntaxColors {
    fn from(c: SyntaxColors) -> Self {
        Self {
            heading: c.heading,
            link: c.link,
            code: c.code,
            code_bg: c.code_bg,
            blockquote: c.blockquote,
            keyword: c.keyword,
            string: c.string,
            number: c.number,
            comment: c.comment,
            type_name: c.type_name,
            function: c.function,
            operator: c.operator,
            tag: c.tag,
            attribute: c.attribute,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiThemeTypography {
    pub prose_font: String,
    pub ui_font: String,
    pub mono_font: String,
    pub cjk_fallback_font: String,
    pub font_size: f64,
    pub line_height_multiple: f64,
    pub paragraph_spacing: f64,
    pub letter_spacing: f64,
    pub max_line_width_chars: u32,
    pub cjk_latin_auto_spacing: bool,
}

impl From<TypographyTokens> for FfiThemeTypography {
    fn from(t: TypographyTokens) -> Self {
        Self {
            prose_font: t.prose_font,
            ui_font: t.ui_font,
            mono_font: t.mono_font,
            cjk_fallback_font: t.cjk_fallback_font,
            font_size: t.font_size,
            line_height_multiple: t.line_height_multiple,
            paragraph_spacing: t.paragraph_spacing,
            letter_spacing: t.letter_spacing,
            max_line_width_chars: t.max_line_width_chars,
            cjk_latin_auto_spacing: t.cjk_latin_auto_spacing,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiResolvedTheme {
    pub version: u32,
    pub id: String,
    pub name: String,
    pub appearance: FfiThemeAppearance,
    pub tokens: FfiSemanticColors,
    pub syntax: FfiSyntaxColors,
    pub typography: FfiThemeTypography,
}

impl From<ResolvedTheme> for FfiResolvedTheme {
    fn from(t: ResolvedTheme) -> Self {
        Self {
            version: t.version,
            id: t.id,
            name: t.name,
            appearance: t.appearance.into(),
            tokens: t.colors.semantic.into(),
            syntax: t.colors.syntax.into(),
            typography: t.typography.into(),
        }
    }
}

#[uniffi::export]
pub fn builtin_theme_presets() -> Vec<FfiResolvedTheme> {
    builtin_presets().into_iter().map(Into::into).collect()
}

#[uniffi::export]
pub fn resolve_theme(id: String) -> Result<FfiResolvedTheme, FfiError> {
    let registry = ThemeRegistry::new();
    Ok(registry.resolve(&id)?.into())
}

#[uniffi::export]
pub fn resolve_custom_theme_json(json: String) -> Result<FfiResolvedTheme, FfiError> {
    Ok(core_resolve_custom_theme_json(&json)?.into())
}

use crate::presets::{builtin_preset, builtin_presets};
use crate::types::{
    ColorPalette, ColorPalettePatch, ResolvedTheme, SemanticColors, SemanticColorsPatch,
    SyntaxColors, SyntaxColorsPatch, ThemeError, ThemeInput, ThemePreset, TypographyPatch,
    TypographyTokens,
};
use std::collections::BTreeMap;
use std::str::FromStr;

pub fn is_valid_theme_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub fn is_valid_hex_color(value: &str) -> bool {
    let Some(hex) = value.strip_prefix('#') else {
        return false;
    };
    matches!(hex.len(), 3 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn validate_color(token: &str, value: &str) -> Result<String, ThemeError> {
    if !is_valid_hex_color(value) {
        return Err(ThemeError::InvalidHexColor {
            token: token.to_owned(),
            value: value.to_owned(),
        });
    }
    Ok(value.to_owned())
}

fn validate_opt_color(token: &str, value: &Option<String>) -> Result<(), ThemeError> {
    if let Some(v) = value {
        validate_color(token, v)?;
    }
    Ok(())
}

fn validate_non_empty_font(token: &str, value: &str) -> Result<(), ThemeError> {
    if value.trim().is_empty() {
        return Err(ThemeError::InvalidTypography {
            token: token.to_owned(),
            reason: "font stack must not be empty".to_owned(),
        });
    }
    Ok(())
}

fn validate_finite_range(token: &str, value: f64, min: f64, max: f64) -> Result<(), ThemeError> {
    if !value.is_finite() || value < min || value > max {
        return Err(ThemeError::InvalidTypography {
            token: token.to_owned(),
            reason: format!("value {value} must be between {min} and {max}"),
        });
    }
    Ok(())
}

fn validate_typography_tokens(t: &TypographyTokens) -> Result<(), ThemeError> {
    validate_non_empty_font("proseFont", &t.prose_font)?;
    validate_non_empty_font("uiFont", &t.ui_font)?;
    validate_non_empty_font("monoFont", &t.mono_font)?;
    validate_non_empty_font("cjkFallbackFont", &t.cjk_fallback_font)?;
    validate_finite_range("fontSize", t.font_size, 8.0, 72.0)?;
    validate_finite_range("lineHeightMultiple", t.line_height_multiple, 1.0, 3.5)?;
    validate_finite_range("paragraphSpacing", t.paragraph_spacing, 0.0, 64.0)?;
    validate_finite_range("letterSpacing", t.letter_spacing, -2.0, 10.0)?;
    if t.max_line_width_chars < 20 || t.max_line_width_chars > 240 {
        return Err(ThemeError::InvalidTypography {
            token: "maxLineWidthChars".to_owned(),
            reason: format!(
                "value {} must be between 20 and 240",
                t.max_line_width_chars
            ),
        });
    }
    Ok(())
}

fn validate_typography_patch(p: &TypographyPatch) -> Result<(), ThemeError> {
    if let Some(v) = &p.prose_font {
        validate_non_empty_font("proseFont", v)?;
    }
    if let Some(v) = &p.ui_font {
        validate_non_empty_font("uiFont", v)?;
    }
    if let Some(v) = &p.mono_font {
        validate_non_empty_font("monoFont", v)?;
    }
    if let Some(v) = &p.cjk_fallback_font {
        validate_non_empty_font("cjkFallbackFont", v)?;
    }
    if let Some(v) = p.font_size {
        validate_finite_range("fontSize", v, 8.0, 72.0)?;
    }
    if let Some(v) = p.line_height_multiple {
        validate_finite_range("lineHeightMultiple", v, 1.0, 3.5)?;
    }
    if let Some(v) = p.paragraph_spacing {
        validate_finite_range("paragraphSpacing", v, 0.0, 64.0)?;
    }
    if let Some(v) = p.letter_spacing {
        validate_finite_range("letterSpacing", v, -2.0, 10.0)?;
    }
    if let Some(v) = p.max_line_width_chars
        && !(20..=240).contains(&v)
    {
        return Err(ThemeError::InvalidTypography {
            token: "maxLineWidthChars".to_owned(),
            reason: format!("value {v} must be between 20 and 240"),
        });
    }
    Ok(())
}

fn validate_semantic_patch(p: &SemanticColorsPatch) -> Result<(), ThemeError> {
    validate_opt_color("colors.semantic.bgPrimary", &p.bg_primary)?;
    validate_opt_color("colors.semantic.bgSecondary", &p.bg_secondary)?;
    validate_opt_color("colors.semantic.bgElevated", &p.bg_elevated)?;
    validate_opt_color("colors.semantic.bgSelection", &p.bg_selection)?;
    validate_opt_color("colors.semantic.bgCursorLine", &p.bg_cursor_line)?;
    validate_opt_color("colors.semantic.bgHover", &p.bg_hover)?;
    validate_opt_color("colors.semantic.fgPrimary", &p.fg_primary)?;
    validate_opt_color("colors.semantic.fgSecondary", &p.fg_secondary)?;
    validate_opt_color("colors.semantic.fgMuted", &p.fg_muted)?;
    validate_opt_color("colors.semantic.accent", &p.accent)?;
    validate_opt_color("colors.semantic.accentFg", &p.accent_fg)?;
    validate_opt_color("colors.semantic.border", &p.border)?;
    validate_opt_color("colors.semantic.borderFocus", &p.border_focus)?;
    validate_opt_color("colors.semantic.success", &p.success)?;
    validate_opt_color("colors.semantic.warning", &p.warning)?;
    validate_opt_color("colors.semantic.error", &p.error)?;
    validate_opt_color("colors.semantic.info", &p.info)?;
    Ok(())
}

fn validate_syntax_patch(p: &SyntaxColorsPatch) -> Result<(), ThemeError> {
    validate_opt_color("colors.syntax.heading", &p.heading)?;
    validate_opt_color("colors.syntax.link", &p.link)?;
    validate_opt_color("colors.syntax.code", &p.code)?;
    validate_opt_color("colors.syntax.codeBg", &p.code_bg)?;
    validate_opt_color("colors.syntax.blockquote", &p.blockquote)?;
    validate_opt_color("colors.syntax.keyword", &p.keyword)?;
    validate_opt_color("colors.syntax.string", &p.string)?;
    validate_opt_color("colors.syntax.number", &p.number)?;
    validate_opt_color("colors.syntax.comment", &p.comment)?;
    validate_opt_color("colors.syntax.typeName", &p.type_name)?;
    validate_opt_color("colors.syntax.function", &p.function)?;
    validate_opt_color("colors.syntax.operator", &p.operator)?;
    validate_opt_color("colors.syntax.tag", &p.tag)?;
    validate_opt_color("colors.syntax.attribute", &p.attribute)?;
    Ok(())
}

fn apply_semantic_patch(target: &mut SemanticColors, patch: &SemanticColorsPatch) {
    if let Some(v) = &patch.bg_primary {
        target.bg_primary = v.clone();
    }
    if let Some(v) = &patch.bg_secondary {
        target.bg_secondary = v.clone();
    }
    if let Some(v) = &patch.bg_elevated {
        target.bg_elevated = v.clone();
    }
    if let Some(v) = &patch.bg_selection {
        target.bg_selection = v.clone();
    }
    if let Some(v) = &patch.bg_cursor_line {
        target.bg_cursor_line = v.clone();
    }
    if let Some(v) = &patch.bg_hover {
        target.bg_hover = v.clone();
    }
    if let Some(v) = &patch.fg_primary {
        target.fg_primary = v.clone();
    }
    if let Some(v) = &patch.fg_secondary {
        target.fg_secondary = v.clone();
    }
    if let Some(v) = &patch.fg_muted {
        target.fg_muted = v.clone();
    }
    if let Some(v) = &patch.accent {
        target.accent = v.clone();
    }
    if let Some(v) = &patch.accent_fg {
        target.accent_fg = v.clone();
    }
    if let Some(v) = &patch.border {
        target.border = v.clone();
    }
    if let Some(v) = &patch.border_focus {
        target.border_focus = v.clone();
    }
    if let Some(v) = &patch.success {
        target.success = v.clone();
    }
    if let Some(v) = &patch.warning {
        target.warning = v.clone();
    }
    if let Some(v) = &patch.error {
        target.error = v.clone();
    }
    if let Some(v) = &patch.info {
        target.info = v.clone();
    }
}

fn apply_syntax_patch(target: &mut SyntaxColors, patch: &SyntaxColorsPatch) {
    if let Some(v) = &patch.heading {
        target.heading = v.clone();
    }
    if let Some(v) = &patch.link {
        target.link = v.clone();
    }
    if let Some(v) = &patch.code {
        target.code = v.clone();
    }
    if let Some(v) = &patch.code_bg {
        target.code_bg = v.clone();
    }
    if let Some(v) = &patch.blockquote {
        target.blockquote = v.clone();
    }
    if let Some(v) = &patch.keyword {
        target.keyword = v.clone();
    }
    if let Some(v) = &patch.string {
        target.string = v.clone();
    }
    if let Some(v) = &patch.number {
        target.number = v.clone();
    }
    if let Some(v) = &patch.comment {
        target.comment = v.clone();
    }
    if let Some(v) = &patch.type_name {
        target.type_name = v.clone();
    }
    if let Some(v) = &patch.function {
        target.function = v.clone();
    }
    if let Some(v) = &patch.operator {
        target.operator = v.clone();
    }
    if let Some(v) = &patch.tag {
        target.tag = v.clone();
    }
    if let Some(v) = &patch.attribute {
        target.attribute = v.clone();
    }
}

fn apply_typography_patch(target: &mut TypographyTokens, patch: &TypographyPatch) {
    if let Some(v) = &patch.prose_font {
        target.prose_font = v.clone();
    }
    if let Some(v) = &patch.ui_font {
        target.ui_font = v.clone();
    }
    if let Some(v) = &patch.mono_font {
        target.mono_font = v.clone();
    }
    if let Some(v) = &patch.cjk_fallback_font {
        target.cjk_fallback_font = v.clone();
    }
    if let Some(v) = patch.font_size {
        target.font_size = v;
    }
    if let Some(v) = patch.line_height_multiple {
        target.line_height_multiple = v;
    }
    if let Some(v) = patch.paragraph_spacing {
        target.paragraph_spacing = v;
    }
    if let Some(v) = patch.letter_spacing {
        target.letter_spacing = v;
    }
    if let Some(v) = patch.max_line_width_chars {
        target.max_line_width_chars = v;
    }
    if let Some(v) = patch.cjk_latin_auto_spacing {
        target.cjk_latin_auto_spacing = v;
    }
}

fn req_field<T>(opt: Option<T>, path: &str) -> Result<T, ThemeError> {
    opt.ok_or_else(|| ThemeError::MissingRequiredSection(path.to_owned()))
}

fn resolve_standalone_colors(patch: &ColorPalettePatch) -> Result<ColorPalette, ThemeError> {
    let sem = req_field(patch.semantic.as_ref(), "colors.semantic")?;
    let syn = req_field(patch.syntax.as_ref(), "colors.syntax")?;

    Ok(ColorPalette {
        semantic: SemanticColors {
            bg_primary: req_field(sem.bg_primary.clone(), "colors.semantic.bgPrimary")?,
            bg_secondary: req_field(sem.bg_secondary.clone(), "colors.semantic.bgSecondary")?,
            bg_elevated: req_field(sem.bg_elevated.clone(), "colors.semantic.bgElevated")?,
            bg_selection: req_field(sem.bg_selection.clone(), "colors.semantic.bgSelection")?,
            bg_cursor_line: req_field(sem.bg_cursor_line.clone(), "colors.semantic.bgCursorLine")?,
            bg_hover: req_field(sem.bg_hover.clone(), "colors.semantic.bgHover")?,
            fg_primary: req_field(sem.fg_primary.clone(), "colors.semantic.fgPrimary")?,
            fg_secondary: req_field(sem.fg_secondary.clone(), "colors.semantic.fgSecondary")?,
            fg_muted: req_field(sem.fg_muted.clone(), "colors.semantic.fgMuted")?,
            accent: req_field(sem.accent.clone(), "colors.semantic.accent")?,
            accent_fg: req_field(sem.accent_fg.clone(), "colors.semantic.accentFg")?,
            border: req_field(sem.border.clone(), "colors.semantic.border")?,
            border_focus: req_field(sem.border_focus.clone(), "colors.semantic.borderFocus")?,
            success: req_field(sem.success.clone(), "colors.semantic.success")?,
            warning: req_field(sem.warning.clone(), "colors.semantic.warning")?,
            error: req_field(sem.error.clone(), "colors.semantic.error")?,
            info: req_field(sem.info.clone(), "colors.semantic.info")?,
        },
        syntax: SyntaxColors {
            heading: req_field(syn.heading.clone(), "colors.syntax.heading")?,
            link: req_field(syn.link.clone(), "colors.syntax.link")?,
            code: req_field(syn.code.clone(), "colors.syntax.code")?,
            code_bg: req_field(syn.code_bg.clone(), "colors.syntax.codeBg")?,
            blockquote: req_field(syn.blockquote.clone(), "colors.syntax.blockquote")?,
            keyword: req_field(syn.keyword.clone(), "colors.syntax.keyword")?,
            string: req_field(syn.string.clone(), "colors.syntax.string")?,
            number: req_field(syn.number.clone(), "colors.syntax.number")?,
            comment: req_field(syn.comment.clone(), "colors.syntax.comment")?,
            type_name: req_field(syn.type_name.clone(), "colors.syntax.typeName")?,
            function: req_field(syn.function.clone(), "colors.syntax.function")?,
            operator: req_field(syn.operator.clone(), "colors.syntax.operator")?,
            tag: req_field(syn.tag.clone(), "colors.syntax.tag")?,
            attribute: req_field(syn.attribute.clone(), "colors.syntax.attribute")?,
        },
    })
}

fn resolve_standalone_typography(patch: &TypographyPatch) -> Result<TypographyTokens, ThemeError> {
    let tokens = TypographyTokens {
        prose_font: req_field(patch.prose_font.clone(), "typography.proseFont")?,
        ui_font: req_field(patch.ui_font.clone(), "typography.uiFont")?,
        mono_font: req_field(patch.mono_font.clone(), "typography.monoFont")?,
        cjk_fallback_font: req_field(
            patch.cjk_fallback_font.clone(),
            "typography.cjkFallbackFont",
        )?,
        font_size: req_field(patch.font_size, "typography.fontSize")?,
        line_height_multiple: req_field(
            patch.line_height_multiple,
            "typography.lineHeightMultiple",
        )?,
        paragraph_spacing: req_field(patch.paragraph_spacing, "typography.paragraphSpacing")?,
        letter_spacing: req_field(patch.letter_spacing, "typography.letterSpacing")?,
        max_line_width_chars: req_field(
            patch.max_line_width_chars,
            "typography.maxLineWidthChars",
        )?,
        cjk_latin_auto_spacing: req_field(
            patch.cjk_latin_auto_spacing,
            "typography.cjkLatinAutoSpacing",
        )?,
    };
    validate_typography_tokens(&tokens)?;
    Ok(tokens)
}

pub fn validate_theme_input(input: &ThemeInput) -> Result<(), ThemeError> {
    if input.version != 1 {
        return Err(ThemeError::UnsupportedVersion(input.version));
    }
    if !is_valid_theme_id(&input.id) {
        return Err(ThemeError::InvalidThemeId(input.id.clone()));
    }
    if input.name.trim().is_empty() || input.name.chars().count() > 120 {
        return Err(ThemeError::InvalidThemeName);
    }

    if let Some(colors) = &input.colors {
        if let Some(semantic) = &colors.semantic {
            validate_semantic_patch(semantic)?;
        }
        if let Some(syntax) = &colors.syntax {
            validate_syntax_patch(syntax)?;
        }
    }
    if let Some(typography) = &input.typography {
        validate_typography_patch(typography)?;
    }

    if input.base.is_none() {
        let _ = req_field(input.appearance, "appearance")?;
        let colors = req_field(input.colors.as_ref(), "colors")?;
        let _ = resolve_standalone_colors(colors)?;
        let typography = req_field(input.typography.as_ref(), "typography")?;
        let _ = resolve_standalone_typography(typography)?;
    }

    Ok(())
}

pub fn parse_and_validate_theme(json: &str) -> Result<ThemeInput, ThemeError> {
    let input: ThemeInput =
        serde_json::from_str(json).map_err(|e| ThemeError::InvalidJson(e.to_string()))?;
    validate_theme_input(&input)?;
    Ok(input)
}

pub fn resolve_custom_theme(input: &ThemeInput) -> Result<ResolvedTheme, ThemeError> {
    validate_theme_input(input)?;

    if let Some(base_preset) = input.base {
        let mut resolved = builtin_preset(base_preset);
        resolved.version = input.version;
        resolved.id = input.id.clone();
        resolved.name = input.name.clone();
        if let Some(appearance) = input.appearance {
            resolved.appearance = appearance;
        }
        if let Some(colors) = &input.colors {
            if let Some(sem) = &colors.semantic {
                apply_semantic_patch(&mut resolved.colors.semantic, sem);
            }
            if let Some(syn) = &colors.syntax {
                apply_syntax_patch(&mut resolved.colors.syntax, syn);
            }
        }
        if let Some(typo) = &input.typography {
            apply_typography_patch(&mut resolved.typography, typo);
        }
        validate_typography_tokens(&resolved.typography)?;
        Ok(resolved)
    } else {
        let appearance = req_field(input.appearance, "appearance")?;
        let colors = resolve_standalone_colors(req_field(input.colors.as_ref(), "colors")?)?;
        let typography =
            resolve_standalone_typography(req_field(input.typography.as_ref(), "typography")?)?;
        Ok(ResolvedTheme {
            version: input.version,
            id: input.id.clone(),
            name: input.name.clone(),
            appearance,
            colors,
            typography,
        })
    }
}

pub fn resolve_custom_theme_json(json: &str) -> Result<ResolvedTheme, ThemeError> {
    let input = parse_and_validate_theme(json)?;
    resolve_custom_theme(&input)
}

#[derive(Debug, Clone)]
pub struct ThemeRegistry {
    themes: BTreeMap<String, ResolvedTheme>,
}

impl Default for ThemeRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ThemeRegistry {
    pub fn new() -> Self {
        let mut themes = BTreeMap::new();
        for preset in builtin_presets() {
            themes.insert(preset.id.clone(), preset);
        }
        Self { themes }
    }

    pub fn register_custom(&mut self, input: &ThemeInput) -> Result<ResolvedTheme, ThemeError> {
        let resolved = resolve_custom_theme(input)?;
        self.themes.insert(resolved.id.clone(), resolved.clone());
        Ok(resolved)
    }

    pub fn register_custom_json(&mut self, json: &str) -> Result<ResolvedTheme, ThemeError> {
        let resolved = resolve_custom_theme_json(json)?;
        self.themes.insert(resolved.id.clone(), resolved.clone());
        Ok(resolved)
    }

    pub fn resolve(&self, theme_id: &str) -> Result<ResolvedTheme, ThemeError> {
        if let Some(theme) = self.themes.get(theme_id) {
            return Ok(theme.clone());
        }
        if let Ok(preset) = ThemePreset::from_str(theme_id) {
            return Ok(builtin_preset(preset));
        }
        Err(ThemeError::UnknownTheme(theme_id.to_owned()))
    }

    pub fn list(&self) -> Vec<&ResolvedTheme> {
        self.themes.values().collect()
    }
}

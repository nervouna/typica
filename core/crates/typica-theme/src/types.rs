use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ThemeError {
    #[error("invalid theme json: {0}")]
    InvalidJson(String),
    #[error("invalid theme id: {0}")]
    InvalidThemeId(String),
    #[error("invalid theme name")]
    InvalidThemeName,
    #[error("unsupported theme version: {0}")]
    UnsupportedVersion(u32),
    #[error("unknown preset: {0}")]
    UnknownPreset(String),
    #[error("unknown theme: {0}")]
    UnknownTheme(String),
    #[error("missing required section for standalone theme: {0}")]
    MissingRequiredSection(String),
    #[error("invalid hex color for {token}: {value}")]
    InvalidHexColor { token: String, value: String },
    #[error("invalid typography token {token}: {reason}")]
    InvalidTypography { token: String, reason: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThemePreset {
    #[serde(rename = "light")]
    Light,
    #[serde(rename = "dark")]
    Dark,
    #[serde(rename = "high-contrast")]
    HighContrast,
}

impl ThemePreset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::HighContrast => "high-contrast",
        }
    }
}

impl fmt::Display for ThemePreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ThemePreset {
    type Err = ThemeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "light" => Ok(Self::Light),
            "dark" => Ok(Self::Dark),
            "high-contrast" | "high_contrast" => Ok(Self::HighContrast),
            _ => Err(ThemeError::UnknownPreset(s.to_owned())),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SemanticColors {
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

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SemanticColorsPatch {
    pub bg_primary: Option<String>,
    pub bg_secondary: Option<String>,
    pub bg_elevated: Option<String>,
    pub bg_selection: Option<String>,
    pub bg_cursor_line: Option<String>,
    pub bg_hover: Option<String>,
    pub fg_primary: Option<String>,
    pub fg_secondary: Option<String>,
    pub fg_muted: Option<String>,
    pub accent: Option<String>,
    pub accent_fg: Option<String>,
    pub border: Option<String>,
    pub border_focus: Option<String>,
    pub success: Option<String>,
    pub warning: Option<String>,
    pub error: Option<String>,
    pub info: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyntaxColors {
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

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyntaxColorsPatch {
    pub heading: Option<String>,
    pub link: Option<String>,
    pub code: Option<String>,
    pub code_bg: Option<String>,
    pub blockquote: Option<String>,
    pub keyword: Option<String>,
    pub string: Option<String>,
    pub number: Option<String>,
    pub comment: Option<String>,
    pub type_name: Option<String>,
    pub function: Option<String>,
    pub operator: Option<String>,
    pub tag: Option<String>,
    pub attribute: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ColorPalette {
    pub semantic: SemanticColors,
    pub syntax: SyntaxColors,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ColorPalettePatch {
    pub semantic: Option<SemanticColorsPatch>,
    pub syntax: Option<SyntaxColorsPatch>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TypographyTokens {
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

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TypographyPatch {
    pub prose_font: Option<String>,
    pub ui_font: Option<String>,
    pub mono_font: Option<String>,
    pub cjk_fallback_font: Option<String>,
    pub font_size: Option<f64>,
    pub line_height_multiple: Option<f64>,
    pub paragraph_spacing: Option<f64>,
    pub letter_spacing: Option<f64>,
    pub max_line_width_chars: Option<u32>,
    pub cjk_latin_auto_spacing: Option<bool>,
}

fn default_version() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThemeInput {
    #[serde(default = "default_version")]
    pub version: u32,
    pub id: String,
    pub name: String,
    pub appearance: Option<Appearance>,
    pub base: Option<ThemePreset>,
    pub colors: Option<ColorPalettePatch>,
    pub typography: Option<TypographyPatch>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedTheme {
    pub version: u32,
    pub id: String,
    pub name: String,
    pub appearance: Appearance,
    pub colors: ColorPalette,
    pub typography: TypographyTokens,
}

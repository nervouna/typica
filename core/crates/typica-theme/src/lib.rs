pub mod presets;
pub mod resolver;
pub mod types;

pub use presets::{
    builtin_preset, builtin_presets, dark_preset, high_contrast_preset, light_preset,
};
pub use resolver::{
    ThemeRegistry, is_valid_hex_color, is_valid_theme_id, parse_and_validate_theme,
    resolve_custom_theme, resolve_custom_theme_json, validate_theme_input,
};
pub use types::{
    Appearance, ColorPalette, ColorPalettePatch, ResolvedTheme, SemanticColors,
    SemanticColorsPatch, SyntaxColors, SyntaxColorsPatch, ThemeError, ThemeInput, ThemePreset,
    TypographyPatch, TypographyTokens,
};

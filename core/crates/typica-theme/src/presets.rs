use crate::types::{
    Appearance, ColorPalette, ResolvedTheme, SemanticColors, SyntaxColors, ThemePreset,
    TypographyTokens,
};

pub fn default_typography() -> TypographyTokens {
    TypographyTokens {
        prose_font: "New York, Charter, Georgia, serif".to_owned(),
        ui_font: "-apple-system, BlinkMacSystemFont, Inter, sans-serif".to_owned(),
        mono_font: "JetBrains Mono, SF Mono, Menlo, monospace".to_owned(),
        cjk_fallback_font: "PingFang SC, Hiragino Sans, Noto Sans CJK SC, sans-serif".to_owned(),
        font_size: 16.0,
        line_height_multiple: 1.6,
        paragraph_spacing: 12.0,
        letter_spacing: 0.0,
        max_line_width_chars: 72,
        cjk_latin_auto_spacing: true,
    }
}

pub fn light_preset() -> ResolvedTheme {
    ResolvedTheme {
        version: 1,
        id: "light".to_owned(),
        name: "Typica Light".to_owned(),
        appearance: Appearance::Light,
        colors: ColorPalette {
            semantic: SemanticColors {
                bg_primary: "#FFFFFF".to_owned(),
                bg_secondary: "#F7F7F5".to_owned(),
                bg_elevated: "#FFFFFF".to_owned(),
                bg_selection: "#D7E8FF".to_owned(),
                bg_cursor_line: "#F5F7FA".to_owned(),
                bg_hover: "#ECECE8".to_owned(),
                fg_primary: "#1C1B18".to_owned(),
                fg_secondary: "#57554E".to_owned(),
                fg_muted: "#8C897F".to_owned(),
                accent: "#2563EB".to_owned(),
                accent_fg: "#FFFFFF".to_owned(),
                border: "#E5E4DF".to_owned(),
                border_focus: "#2563EB".to_owned(),
                success: "#15803D".to_owned(),
                warning: "#B45309".to_owned(),
                error: "#DC2626".to_owned(),
                info: "#0284C7".to_owned(),
            },
            syntax: SyntaxColors {
                heading: "#111827".to_owned(),
                link: "#2563EB".to_owned(),
                code: "#B42318".to_owned(),
                code_bg: "#F3F4F6".to_owned(),
                blockquote: "#4B5563".to_owned(),
                keyword: "#7C3AED".to_owned(),
                string: "#15803D".to_owned(),
                number: "#C2410C".to_owned(),
                comment: "#6B7280".to_owned(),
                type_name: "#0369A1".to_owned(),
                function: "#1D4ED8".to_owned(),
                operator: "#374151".to_owned(),
                tag: "#B91C1C".to_owned(),
                attribute: "#9A3412".to_owned(),
            },
        },
        typography: default_typography(),
    }
}

pub fn dark_preset() -> ResolvedTheme {
    ResolvedTheme {
        version: 1,
        id: "dark".to_owned(),
        name: "Typica Dark".to_owned(),
        appearance: Appearance::Dark,
        colors: ColorPalette {
            semantic: SemanticColors {
                bg_primary: "#141619".to_owned(),
                bg_secondary: "#1B1E23".to_owned(),
                bg_elevated: "#23272E".to_owned(),
                bg_selection: "#264F78".to_owned(),
                bg_cursor_line: "#1E2228".to_owned(),
                bg_hover: "#2A2F38".to_owned(),
                fg_primary: "#E6E8EB".to_owned(),
                fg_secondary: "#A6ACB8".to_owned(),
                fg_muted: "#6E7681".to_owned(),
                accent: "#60A5FA".to_owned(),
                accent_fg: "#0B1120".to_owned(),
                border: "#2D323B".to_owned(),
                border_focus: "#60A5FA".to_owned(),
                success: "#4ADE80".to_owned(),
                warning: "#FBBF24".to_owned(),
                error: "#F87171".to_owned(),
                info: "#38BDF8".to_owned(),
            },
            syntax: SyntaxColors {
                heading: "#F3F4F6".to_owned(),
                link: "#60A5FA".to_owned(),
                code: "#FCA5A5".to_owned(),
                code_bg: "#1F242D".to_owned(),
                blockquote: "#9CA3AF".to_owned(),
                keyword: "#C084FC".to_owned(),
                string: "#86EFAC".to_owned(),
                number: "#FDBA74".to_owned(),
                comment: "#7D8590".to_owned(),
                type_name: "#67E8F9".to_owned(),
                function: "#93C5FD".to_owned(),
                operator: "#D1D5DB".to_owned(),
                tag: "#FDA4AF".to_owned(),
                attribute: "#FCD34D".to_owned(),
            },
        },
        typography: default_typography(),
    }
}

pub fn high_contrast_preset() -> ResolvedTheme {
    let mut typography = default_typography();
    typography.font_size = 17.0;
    typography.line_height_multiple = 1.65;

    ResolvedTheme {
        version: 1,
        id: "high-contrast".to_owned(),
        name: "Typica High Contrast".to_owned(),
        appearance: Appearance::Dark,
        colors: ColorPalette {
            semantic: SemanticColors {
                bg_primary: "#000000".to_owned(),
                bg_secondary: "#0A0A0A".to_owned(),
                bg_elevated: "#121212".to_owned(),
                bg_selection: "#1D4ED8".to_owned(),
                bg_cursor_line: "#141414".to_owned(),
                bg_hover: "#1F2937".to_owned(),
                fg_primary: "#FFFFFF".to_owned(),
                fg_secondary: "#E5E7EB".to_owned(),
                fg_muted: "#9CA3AF".to_owned(),
                accent: "#38BDF8".to_owned(),
                accent_fg: "#000000".to_owned(),
                border: "#FFFFFF".to_owned(),
                border_focus: "#FACC15".to_owned(),
                success: "#22C55E".to_owned(),
                warning: "#FACC15".to_owned(),
                error: "#FF4D4D".to_owned(),
                info: "#38BDF8".to_owned(),
            },
            syntax: SyntaxColors {
                heading: "#FFFFFF".to_owned(),
                link: "#7DD3FC".to_owned(),
                code: "#FDE047".to_owned(),
                code_bg: "#171717".to_owned(),
                blockquote: "#D1D5DB".to_owned(),
                keyword: "#F472B6".to_owned(),
                string: "#4ADE80".to_owned(),
                number: "#FB923C".to_owned(),
                comment: "#A3A3A3".to_owned(),
                type_name: "#22D3EE".to_owned(),
                function: "#93C5FD".to_owned(),
                operator: "#FFFFFF".to_owned(),
                tag: "#FB7185".to_owned(),
                attribute: "#FDE047".to_owned(),
            },
        },
        typography,
    }
}

pub fn builtin_preset(preset: ThemePreset) -> ResolvedTheme {
    match preset {
        ThemePreset::Light => light_preset(),
        ThemePreset::Dark => dark_preset(),
        ThemePreset::HighContrast => high_contrast_preset(),
    }
}

pub fn builtin_presets() -> [ResolvedTheme; 3] {
    [light_preset(), dark_preset(), high_contrast_preset()]
}

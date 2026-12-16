use std::str::FromStr;
use typica_theme::{
    Appearance, ThemeError, ThemePreset, ThemeRegistry, builtin_preset, parse_and_validate_theme,
    resolve_custom_theme_json,
};

#[test]
fn builtin_presets_exist_and_have_valid_tokens() {
    for (id, expected_appearance) in [
        ("light", Appearance::Light),
        ("dark", Appearance::Dark),
        ("high-contrast", Appearance::Dark),
    ] {
        let preset = ThemePreset::from_str(id).expect("preset parses");
        let resolved = builtin_preset(preset);
        assert_eq!(resolved.id, id);
        assert_eq!(resolved.appearance, expected_appearance);
        assert!(resolved.typography.font_size >= 8.0);
        assert!(resolved.typography.line_height_multiple >= 1.0);
        assert!(resolved.typography.max_line_width_chars >= 20);
        assert!(!resolved.typography.prose_font.is_empty());
        assert!(!resolved.typography.ui_font.is_empty());
        assert!(!resolved.typography.mono_font.is_empty());
        assert!(!resolved.typography.cjk_fallback_font.is_empty());
    }

    let light = builtin_preset(ThemePreset::Light);
    let dark = builtin_preset(ThemePreset::Dark);
    let hc = builtin_preset(ThemePreset::HighContrast);
    assert_ne!(
        light.colors.semantic.bg_primary,
        dark.colors.semantic.bg_primary
    );
    assert_ne!(
        dark.colors.semantic.fg_primary,
        hc.colors.semantic.fg_primary
    );
}

#[test]
fn theme_schema_and_serialized_preset_keys_align() {
    let schema_raw = include_str!("../../../../specs/theme-schema.json");
    let schema: serde_json::Value = serde_json::from_str(schema_raw).expect("valid schema JSON");

    let light = builtin_preset(ThemePreset::Light);
    let serialized = serde_json::to_value(&light).expect("serialize preset");

    let semantic_required = schema["$defs"]["semanticColors"]["required"]
        .as_array()
        .expect("semantic required");
    for key in semantic_required {
        let k = key.as_str().unwrap();
        assert!(
            serialized["colors"]["semantic"][k].is_string(),
            "missing semantic token {k}"
        );
    }

    let syntax_required = schema["$defs"]["syntaxColors"]["required"]
        .as_array()
        .expect("syntax required");
    for key in syntax_required {
        let k = key.as_str().unwrap();
        assert!(
            serialized["colors"]["syntax"][k].is_string(),
            "missing syntax token {k}"
        );
    }

    let typo_required = schema["$defs"]["typographyTokens"]["required"]
        .as_array()
        .expect("typography required");
    for key in typo_required {
        let k = key.as_str().unwrap();
        assert!(
            !serialized["typography"][k].is_null(),
            "missing typography token {k}"
        );
    }

    let expected_presets: std::collections::BTreeSet<&str> =
        schema["$defs"]["builtinPresetId"]["enum"]
            .as_array()
            .expect("builtinPresetId enum")
            .iter()
            .map(|v| v.as_str().expect("preset string"))
            .collect();
    let actual_presets: std::collections::BTreeSet<String> = typica_theme::builtin_presets()
        .into_iter()
        .map(|p| p.id)
        .collect();
    let expected_owned: std::collections::BTreeSet<String> =
        expected_presets.into_iter().map(str::to_owned).collect();
    assert_eq!(actual_presets, expected_owned);
}

#[test]
fn custom_theme_inheriting_base_preset_resolves_all_tokens() {
    let json = r##"{
      "version": 1,
      "id": "solarized-warm",
      "name": "Solarized Warm",
      "base": "light",
      "colors": {
        "semantic": {
          "bgPrimary": "#FDF6E3",
          "accent": "#268BD2"
        },
        "syntax": {
          "heading": "#B58900"
        }
      },
      "typography": {
        "proseFont": "Charter, Georgia, serif",
        "fontSize": 18.0,
        "lineHeightMultiple": 1.75,
        "maxLineWidthChars": 68,
        "cjkLatinAutoSpacing": false
      }
    }"##;

    let resolved = resolve_custom_theme_json(json).expect("custom theme resolves");
    let light = builtin_preset(ThemePreset::Light);

    assert_eq!(resolved.id, "solarized-warm");
    assert_eq!(resolved.appearance, Appearance::Light);
    assert_eq!(resolved.colors.semantic.bg_primary, "#FDF6E3");
    assert_eq!(resolved.colors.semantic.accent, "#268BD2");
    assert_eq!(
        resolved.colors.semantic.fg_primary,
        light.colors.semantic.fg_primary
    );
    assert_eq!(resolved.colors.syntax.heading, "#B58900");
    assert_eq!(resolved.colors.syntax.code, light.colors.syntax.code);
    assert_eq!(resolved.typography.prose_font, "Charter, Georgia, serif");
    assert_eq!(resolved.typography.ui_font, light.typography.ui_font);
    assert_eq!(resolved.typography.font_size, 18.0);
    assert_eq!(resolved.typography.line_height_multiple, 1.75);
    assert_eq!(resolved.typography.max_line_width_chars, 68);
    assert!(!resolved.typography.cjk_latin_auto_spacing);
}

#[test]
fn standalone_full_custom_theme_round_trips_and_validates() {
    let mut standalone = builtin_preset(ThemePreset::Dark);
    standalone.id = "nord-night".to_owned();
    standalone.name = "Nord Night".to_owned();
    standalone.colors.semantic.bg_primary = "#2E3440".to_owned();
    standalone.typography.letter_spacing = 0.25;
    standalone.typography.paragraph_spacing = 14.0;

    let json = serde_json::to_string(&standalone).expect("serialize standalone");
    let resolved = resolve_custom_theme_json(&json).expect("standalone theme resolves");
    assert_eq!(resolved, standalone);
}

#[test]
fn invalid_custom_themes_are_rejected() {
    let bad_hex = r##"{
      "id": "bad-hex",
      "name": "Bad Hex",
      "base": "dark",
      "colors": {
        "semantic": { "bgPrimary": "not-a-color" }
      }
    }"##;
    assert!(matches!(
        resolve_custom_theme_json(bad_hex),
        Err(ThemeError::InvalidHexColor { .. })
    ));

    let bad_id = r##"{
      "id": "Bad_ID!",
      "name": "Bad ID",
      "base": "dark"
    }"##;
    assert!(matches!(
        resolve_custom_theme_json(bad_id),
        Err(ThemeError::InvalidThemeId(_))
    ));

    let bad_font_size = r##"{
      "id": "bad-size",
      "name": "Bad Size",
      "base": "light",
      "typography": { "fontSize": 4.0 }
    }"##;
    assert!(matches!(
        resolve_custom_theme_json(bad_font_size),
        Err(ThemeError::InvalidTypography { .. })
    ));

    let incomplete_standalone = r##"{
      "id": "incomplete",
      "name": "Incomplete",
      "appearance": "light",
      "colors": { "semantic": { "bgPrimary": "#FFFFFF" } }
    }"##;
    assert!(matches!(
        parse_and_validate_theme(incomplete_standalone),
        Err(ThemeError::MissingRequiredSection(_))
    ));
}

#[test]
fn theme_registry_resolves_presets_and_custom_themes() {
    let mut registry = ThemeRegistry::new();
    assert_eq!(registry.resolve("dark").unwrap().id, "dark");

    let custom_json = r##"{
      "id": "midnight-ink",
      "name": "Midnight Ink",
      "base": "dark",
      "colors": {
        "semantic": {
          "bgPrimary": "#0B0E14",
          "accent": "#7AA2F7"
        }
      },
      "typography": {
        "cjkFallbackFont": "Noto Sans CJK SC, sans-serif",
        "cjkLatinAutoSpacing": true
      }
    }"##;

    registry
        .register_custom_json(custom_json)
        .expect("registers custom theme");
    let resolved = registry
        .resolve("midnight-ink")
        .expect("resolves registered custom theme");
    assert_eq!(resolved.colors.semantic.bg_primary, "#0B0E14");
    assert_eq!(
        resolved.typography.cjk_fallback_font,
        "Noto Sans CJK SC, sans-serif"
    );
    assert!(registry.resolve("unknown-theme").is_err());
}

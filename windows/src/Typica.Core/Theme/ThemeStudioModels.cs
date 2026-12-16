using System.Text.Json;
using System.Text.Json.Serialization;
using Typica.Core.Ffi;

namespace Typica.Core.Theme;

public sealed class MutableSemanticColors
{
    [JsonPropertyName("bgPrimary")]
    public string BgPrimary { get; set; } = "#FFFFFF";

    [JsonPropertyName("bgSecondary")]
    public string BgSecondary { get; set; } = "#F7F7F5";

    [JsonPropertyName("bgElevated")]
    public string BgElevated { get; set; } = "#FFFFFF";

    [JsonPropertyName("bgSelection")]
    public string BgSelection { get; set; } = "#D7E8FF";

    [JsonPropertyName("bgCursorLine")]
    public string BgCursorLine { get; set; } = "#F5F7FA";

    [JsonPropertyName("bgHover")]
    public string BgHover { get; set; } = "#ECECE8";

    [JsonPropertyName("fgPrimary")]
    public string FgPrimary { get; set; } = "#1C1B18";

    [JsonPropertyName("fgSecondary")]
    public string FgSecondary { get; set; } = "#57554E";

    [JsonPropertyName("fgMuted")]
    public string FgMuted { get; set; } = "#8C897F";

    [JsonPropertyName("accent")]
    public string Accent { get; set; } = "#2563EB";

    [JsonPropertyName("accentFg")]
    public string AccentFg { get; set; } = "#FFFFFF";

    [JsonPropertyName("border")]
    public string Border { get; set; } = "#E5E4DF";

    [JsonPropertyName("borderFocus")]
    public string BorderFocus { get; set; } = "#2563EB";

    [JsonPropertyName("success")]
    public string Success { get; set; } = "#15803D";

    [JsonPropertyName("warning")]
    public string Warning { get; set; } = "#B45309";

    [JsonPropertyName("error")]
    public string Error { get; set; } = "#DC2626";

    [JsonPropertyName("info")]
    public string Info { get; set; } = "#0284C7";

    public static MutableSemanticColors FromFfi(FfiSemanticColors source)
    {
        ArgumentNullException.ThrowIfNull(source);
        return new MutableSemanticColors
        {
            BgPrimary = source.BgPrimary,
            BgSecondary = source.BgSecondary,
            BgElevated = source.BgElevated,
            BgSelection = source.BgSelection,
            BgCursorLine = source.BgCursorLine,
            BgHover = source.BgHover,
            FgPrimary = source.FgPrimary,
            FgSecondary = source.FgSecondary,
            FgMuted = source.FgMuted,
            Accent = source.Accent,
            AccentFg = source.AccentFg,
            Border = source.Border,
            BorderFocus = source.BorderFocus,
            Success = source.Success,
            Warning = source.Warning,
            Error = source.Error,
            Info = source.Info
        };
    }

    public MutableSemanticColors Clone() => new()
    {
        BgPrimary = BgPrimary,
        BgSecondary = BgSecondary,
        BgElevated = BgElevated,
        BgSelection = BgSelection,
        BgCursorLine = BgCursorLine,
        BgHover = BgHover,
        FgPrimary = FgPrimary,
        FgSecondary = FgSecondary,
        FgMuted = FgMuted,
        Accent = Accent,
        AccentFg = AccentFg,
        Border = Border,
        BorderFocus = BorderFocus,
        Success = Success,
        Warning = Warning,
        Error = Error,
        Info = Info
    };

    public IEnumerable<(string Token, string Value)> EnumerateTokens()
    {
        yield return ("bgPrimary", BgPrimary);
        yield return ("bgSecondary", BgSecondary);
        yield return ("bgElevated", BgElevated);
        yield return ("bgSelection", BgSelection);
        yield return ("bgCursorLine", BgCursorLine);
        yield return ("bgHover", BgHover);
        yield return ("fgPrimary", FgPrimary);
        yield return ("fgSecondary", FgSecondary);
        yield return ("fgMuted", FgMuted);
        yield return ("accent", Accent);
        yield return ("accentFg", AccentFg);
        yield return ("border", Border);
        yield return ("borderFocus", BorderFocus);
        yield return ("success", Success);
        yield return ("warning", Warning);
        yield return ("error", Error);
        yield return ("info", Info);
    }
}

public sealed class MutableSyntaxColors
{
    [JsonPropertyName("heading")]
    public string Heading { get; set; } = "#111827";

    [JsonPropertyName("link")]
    public string Link { get; set; } = "#2563EB";

    [JsonPropertyName("code")]
    public string Code { get; set; } = "#B42318";

    [JsonPropertyName("codeBg")]
    public string CodeBg { get; set; } = "#F3F4F6";

    [JsonPropertyName("blockquote")]
    public string Blockquote { get; set; } = "#4B5563";

    [JsonPropertyName("keyword")]
    public string Keyword { get; set; } = "#7C3AED";

    [JsonPropertyName("string")]
    public string String { get; set; } = "#15803D";

    [JsonPropertyName("number")]
    public string Number { get; set; } = "#C2410C";

    [JsonPropertyName("comment")]
    public string Comment { get; set; } = "#6B7280";

    [JsonPropertyName("typeName")]
    public string TypeName { get; set; } = "#0369A1";

    [JsonPropertyName("function")]
    public string Function { get; set; } = "#1D4ED8";

    [JsonPropertyName("operator")]
    public string Operator { get; set; } = "#374151";

    [JsonPropertyName("tag")]
    public string Tag { get; set; } = "#B91C1C";

    [JsonPropertyName("attribute")]
    public string Attribute { get; set; } = "#9A3412";

    public static MutableSyntaxColors FromFfi(FfiSyntaxColors source)
    {
        ArgumentNullException.ThrowIfNull(source);
        return new MutableSyntaxColors
        {
            Heading = source.Heading,
            Link = source.Link,
            Code = source.Code,
            CodeBg = source.CodeBg,
            Blockquote = source.Blockquote,
            Keyword = source.Keyword,
            String = source.String,
            Number = source.Number,
            Comment = source.Comment,
            TypeName = source.TypeName,
            Function = source.Function,
            Operator = source.Operator,
            Tag = source.Tag,
            Attribute = source.Attribute
        };
    }

    public MutableSyntaxColors Clone() => new()
    {
        Heading = Heading,
        Link = Link,
        Code = Code,
        CodeBg = CodeBg,
        Blockquote = Blockquote,
        Keyword = Keyword,
        String = String,
        Number = Number,
        Comment = Comment,
        TypeName = TypeName,
        Function = Function,
        Operator = Operator,
        Tag = Tag,
        Attribute = Attribute
    };

    public IEnumerable<(string Token, string Value)> EnumerateTokens()
    {
        yield return ("heading", Heading);
        yield return ("link", Link);
        yield return ("code", Code);
        yield return ("codeBg", CodeBg);
        yield return ("blockquote", Blockquote);
        yield return ("keyword", Keyword);
        yield return ("string", String);
        yield return ("number", Number);
        yield return ("comment", Comment);
        yield return ("typeName", TypeName);
        yield return ("function", Function);
        yield return ("operator", Operator);
        yield return ("tag", Tag);
        yield return ("attribute", Attribute);
    }
}

public sealed class MutableTypographyTokens
{
    [JsonPropertyName("proseFont")]
    public string ProseFont { get; set; } = "New York, Charter, Georgia, serif";

    [JsonPropertyName("uiFont")]
    public string UiFont { get; set; } = "-apple-system, BlinkMacSystemFont, Inter, sans-serif";

    [JsonPropertyName("monoFont")]
    public string MonoFont { get; set; } = "JetBrains Mono, SF Mono, Menlo, monospace";

    [JsonPropertyName("cjkFallbackFont")]
    public string CjkFallbackFont { get; set; } = "PingFang SC, Hiragino Sans, Noto Sans CJK SC, sans-serif";

    [JsonPropertyName("fontSize")]
    public double FontSize { get; set; } = 16.0;

    [JsonPropertyName("lineHeightMultiple")]
    public double LineHeightMultiple { get; set; } = 1.6;

    [JsonPropertyName("paragraphSpacing")]
    public double ParagraphSpacing { get; set; } = 12.0;

    [JsonPropertyName("letterSpacing")]
    public double LetterSpacing { get; set; } = 0.0;

    [JsonPropertyName("maxLineWidthChars")]
    public uint MaxLineWidthChars { get; set; } = 72;

    [JsonPropertyName("cjkLatinAutoSpacing")]
    public bool CjkLatinAutoSpacing { get; set; } = true;

    public static MutableTypographyTokens FromFfi(FfiThemeTypography source)
    {
        ArgumentNullException.ThrowIfNull(source);
        return new MutableTypographyTokens
        {
            ProseFont = source.ProseFont,
            UiFont = source.UiFont,
            MonoFont = source.MonoFont,
            CjkFallbackFont = source.CjkFallbackFont,
            FontSize = source.FontSize,
            LineHeightMultiple = source.LineHeightMultiple,
            ParagraphSpacing = source.ParagraphSpacing,
            LetterSpacing = source.LetterSpacing,
            MaxLineWidthChars = source.MaxLineWidthChars,
            CjkLatinAutoSpacing = source.CjkLatinAutoSpacing
        };
    }

    public MutableTypographyTokens Clone() => new()
    {
        ProseFont = ProseFont,
        UiFont = UiFont,
        MonoFont = MonoFont,
        CjkFallbackFont = CjkFallbackFont,
        FontSize = FontSize,
        LineHeightMultiple = LineHeightMultiple,
        ParagraphSpacing = ParagraphSpacing,
        LetterSpacing = LetterSpacing,
        MaxLineWidthChars = MaxLineWidthChars,
        CjkLatinAutoSpacing = CjkLatinAutoSpacing
    };

    public void ClampToSchemaBounds()
    {
        FontSize = Math.Clamp(FontSize, ThemeSchemaCatalog.MinFontSize, ThemeSchemaCatalog.MaxFontSize);
        LineHeightMultiple = Math.Clamp(LineHeightMultiple, ThemeSchemaCatalog.MinLineHeightMultiple, ThemeSchemaCatalog.MaxLineHeightMultiple);
        ParagraphSpacing = Math.Clamp(ParagraphSpacing, ThemeSchemaCatalog.MinParagraphSpacing, ThemeSchemaCatalog.MaxParagraphSpacing);
        LetterSpacing = Math.Clamp(LetterSpacing, ThemeSchemaCatalog.MinLetterSpacing, ThemeSchemaCatalog.MaxLetterSpacing);
        MaxLineWidthChars = Math.Clamp(MaxLineWidthChars, ThemeSchemaCatalog.MinMaxLineWidthChars, ThemeSchemaCatalog.MaxMaxLineWidthChars);
    }
}

public sealed class CustomThemeDraft
{
    private static readonly JsonSerializerOptions SerializerOptions = new()
    {
        WriteIndented = true,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull
    };

    public int Version { get; set; } = ThemeSchemaCatalog.SchemaVersion;
    public string Id { get; set; } = "light-custom";
    public string Name { get; set; } = "Typica Light Custom";
    public FfiThemeAppearance Appearance { get; set; } = FfiThemeAppearance.Light;
    public string? Base { get; set; } = "light";
    public MutableSemanticColors Semantic { get; set; } = new();
    public MutableSyntaxColors Syntax { get; set; } = new();
    public MutableTypographyTokens Typography { get; set; } = new();

    public static CustomThemeDraft FromResolved(
        FfiResolvedTheme theme,
        string? customId = null,
        string? customName = null,
        string? basePreset = null)
    {
        ArgumentNullException.ThrowIfNull(theme);
        var isBuiltin = ThemeSchemaCatalog.BuiltinPresetIds.Contains(theme.Id);
        var resolvedId = customId ?? (isBuiltin ? $"{theme.Id}-custom" : theme.Id);
        var resolvedName = customName ?? (isBuiltin ? $"{theme.Name} Custom" : theme.Name);
        var resolvedBase = basePreset ?? (isBuiltin ? theme.Id : null);

        return new CustomThemeDraft
        {
            Version = (int)theme.Version,
            Id = resolvedId,
            Name = resolvedName,
            Appearance = theme.Appearance,
            Base = resolvedBase,
            Semantic = MutableSemanticColors.FromFfi(theme.Tokens),
            Syntax = MutableSyntaxColors.FromFfi(theme.Syntax),
            Typography = MutableTypographyTokens.FromFfi(theme.Typography)
        };
    }

    public CustomThemeDraft Clone() => new()
    {
        Version = Version,
        Id = Id,
        Name = Name,
        Appearance = Appearance,
        Base = Base,
        Semantic = Semantic.Clone(),
        Syntax = Syntax.Clone(),
        Typography = Typography.Clone()
    };

    public void Validate()
    {
        if (Version != ThemeSchemaCatalog.SchemaVersion)
        {
            throw new ArgumentException($"Unsupported theme schema version: {Version}.");
        }
        var trimmedId = Id?.Trim() ?? string.Empty;
        if (!ThemeSchemaCatalog.IsValidThemeId(trimmedId))
        {
            throw new ArgumentException($"Invalid theme ID '{Id}'. Must match ^[a-z0-9][a-z0-9-]{{0,63}}$.");
        }
        var trimmedName = Name?.Trim() ?? string.Empty;
        if (trimmedName.Length < 1 || trimmedName.Length > 120)
        {
            throw new ArgumentException("Theme name must be between 1 and 120 characters.");
        }
        if (Base is not null && !ThemeSchemaCatalog.BuiltinPresetIds.Contains(Base))
        {
            throw new ArgumentException($"Unknown base preset '{Base}'.");
        }
        foreach (var (token, value) in Semantic.EnumerateTokens())
        {
            if (!ThemeSchemaCatalog.IsValidHexColor(value))
            {
                throw new ArgumentException($"Invalid hex color for semantic token '{token}': '{value}'.");
            }
        }
        foreach (var (token, value) in Syntax.EnumerateTokens())
        {
            if (!ThemeSchemaCatalog.IsValidHexColor(value))
            {
                throw new ArgumentException($"Invalid hex color for syntax token '{token}': '{value}'.");
            }
        }
        if (string.IsNullOrWhiteSpace(Typography.ProseFont)
            || string.IsNullOrWhiteSpace(Typography.UiFont)
            || string.IsNullOrWhiteSpace(Typography.MonoFont)
            || string.IsNullOrWhiteSpace(Typography.CjkFallbackFont))
        {
            throw new ArgumentException("Typography font stacks must not be empty.");
        }
        if (double.IsNaN(Typography.FontSize)
            || Typography.FontSize < ThemeSchemaCatalog.MinFontSize
            || Typography.FontSize > ThemeSchemaCatalog.MaxFontSize)
        {
            throw new ArgumentException($"fontSize must be between {ThemeSchemaCatalog.MinFontSize} and {ThemeSchemaCatalog.MaxFontSize}.");
        }
        if (double.IsNaN(Typography.LineHeightMultiple)
            || Typography.LineHeightMultiple < ThemeSchemaCatalog.MinLineHeightMultiple
            || Typography.LineHeightMultiple > ThemeSchemaCatalog.MaxLineHeightMultiple)
        {
            throw new ArgumentException($"lineHeightMultiple must be between {ThemeSchemaCatalog.MinLineHeightMultiple} and {ThemeSchemaCatalog.MaxLineHeightMultiple}.");
        }
        if (double.IsNaN(Typography.ParagraphSpacing)
            || Typography.ParagraphSpacing < ThemeSchemaCatalog.MinParagraphSpacing
            || Typography.ParagraphSpacing > ThemeSchemaCatalog.MaxParagraphSpacing)
        {
            throw new ArgumentException($"paragraphSpacing must be between {ThemeSchemaCatalog.MinParagraphSpacing} and {ThemeSchemaCatalog.MaxParagraphSpacing}.");
        }
        if (double.IsNaN(Typography.LetterSpacing)
            || Typography.LetterSpacing < ThemeSchemaCatalog.MinLetterSpacing
            || Typography.LetterSpacing > ThemeSchemaCatalog.MaxLetterSpacing)
        {
            throw new ArgumentException($"letterSpacing must be between {ThemeSchemaCatalog.MinLetterSpacing} and {ThemeSchemaCatalog.MaxLetterSpacing}.");
        }
        if (Typography.MaxLineWidthChars < ThemeSchemaCatalog.MinMaxLineWidthChars
            || Typography.MaxLineWidthChars > ThemeSchemaCatalog.MaxMaxLineWidthChars)
        {
            throw new ArgumentException($"maxLineWidthChars must be between {ThemeSchemaCatalog.MinMaxLineWidthChars} and {ThemeSchemaCatalog.MaxMaxLineWidthChars}.");
        }
    }

    public string ToThemeInputJson()
    {
        Validate();
        var payload = new ThemeInputPayload(
            Version: Version,
            Id: Id.Trim(),
            Name: Name.Trim(),
            Appearance: Appearance == FfiThemeAppearance.Dark ? "dark" : "light",
            Base: string.IsNullOrWhiteSpace(Base) ? null : Base.Trim(),
            Colors: new ThemeInputColorsPayload(Semantic, Syntax),
            Typography: Typography);
        return JsonSerializer.Serialize(payload, SerializerOptions);
    }

    public FfiResolvedTheme ResolveViaFfi() =>
        TypicaWorkspaceBridge.ResolveCustomThemeJson(ToThemeInputJson());

    public static string ResolveWindowsFontFamilyName(string cssStack, string defaultFallback)
    {
        if (string.IsNullOrWhiteSpace(cssStack))
        {
            return defaultFallback;
        }
        var candidates = cssStack
            .Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
            .Select(c => c.Trim('"', '\'', ' '))
            .Where(c => !string.IsNullOrWhiteSpace(c))
            .Where(c => !c.StartsWith('-'))
            .Where(c => c is not ("BlinkMacSystemFont" or "serif" or "sans-serif" or "monospace" or "system-ui"))
            .ToList();

        return candidates.Count > 0 ? string.Join(", ", candidates) : defaultFallback;
    }

    private sealed record ThemeInputColorsPayload(
        [property: JsonPropertyName("semantic")] MutableSemanticColors Semantic,
        [property: JsonPropertyName("syntax")] MutableSyntaxColors Syntax);

    private sealed record ThemeInputPayload(
        [property: JsonPropertyName("version")] int Version,
        [property: JsonPropertyName("id")] string Id,
        [property: JsonPropertyName("name")] string Name,
        [property: JsonPropertyName("appearance")] string Appearance,
        [property: JsonPropertyName("base")] string? Base,
        [property: JsonPropertyName("colors")] ThemeInputColorsPayload Colors,
        [property: JsonPropertyName("typography")] MutableTypographyTokens Typography);
}

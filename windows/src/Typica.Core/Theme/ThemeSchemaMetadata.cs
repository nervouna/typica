using System.Text.RegularExpressions;

namespace Typica.Core.Theme;

public static partial class ThemeSchemaCatalog
{
    public const int SchemaVersion = 1;
    public const string DefaultPresetId = "light";
    public const string ActiveThemeConfigKey = "theme.active";
    public const string CustomThemeIndexConfigKey = "theme.custom.index";
    public const string CustomThemeConfigPrefix = "theme.custom.";
    public const string KeymapModeConfigKey = "editor.keymap_mode";

    public const double MinFontSize = 8.0;
    public const double MaxFontSize = 72.0;
    public const double MinLineHeightMultiple = 1.0;
    public const double MaxLineHeightMultiple = 3.5;
    public const double MinParagraphSpacing = 0.0;
    public const double MaxParagraphSpacing = 64.0;
    public const double MinLetterSpacing = -2.0;
    public const double MaxLetterSpacing = 10.0;
    public const uint MinMaxLineWidthChars = 20u;
    public const uint MaxMaxLineWidthChars = 240u;

    public static IReadOnlySet<string> BuiltinPresetIds { get; } = new HashSet<string>(StringComparer.Ordinal)
    {
        "light",
        "dark",
        "high-contrast"
    };

    public static IReadOnlySet<string> Appearances { get; } = new HashSet<string>(StringComparer.Ordinal)
    {
        "light",
        "dark"
    };

    public static IReadOnlySet<string> SemanticTokenNames { get; } = new HashSet<string>(StringComparer.Ordinal)
    {
        "bgPrimary",
        "bgSecondary",
        "bgElevated",
        "bgSelection",
        "bgCursorLine",
        "bgHover",
        "fgPrimary",
        "fgSecondary",
        "fgMuted",
        "accent",
        "accentFg",
        "border",
        "borderFocus",
        "success",
        "warning",
        "error",
        "info"
    };

    public static IReadOnlySet<string> SyntaxTokenNames { get; } = new HashSet<string>(StringComparer.Ordinal)
    {
        "heading",
        "link",
        "code",
        "codeBg",
        "blockquote",
        "keyword",
        "string",
        "number",
        "comment",
        "typeName",
        "function",
        "operator",
        "tag",
        "attribute"
    };

    public static IReadOnlySet<string> TypographyTokenNames { get; } = new HashSet<string>(StringComparer.Ordinal)
    {
        "proseFont",
        "uiFont",
        "monoFont",
        "cjkFallbackFont",
        "fontSize",
        "lineHeightMultiple",
        "paragraphSpacing",
        "letterSpacing",
        "maxLineWidthChars",
        "cjkLatinAutoSpacing"
    };

    public static string CustomThemeConfigKey(string id)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(id);
        return $"{CustomThemeConfigPrefix}{id.Trim()}";
    }

    public static bool IsValidThemeId(string? id)
    {
        if (string.IsNullOrWhiteSpace(id))
        {
            return false;
        }
        return ThemeIdRegex().IsMatch(id.Trim());
    }

    public static bool IsValidHexColor(string? hex)
    {
        if (string.IsNullOrWhiteSpace(hex))
        {
            return false;
        }
        return HexColorRegex().IsMatch(hex.Trim());
    }

    [GeneratedRegex("^[a-z0-9][a-z0-9-]{0,63}$", RegexOptions.CultureInvariant)]
    private static partial Regex ThemeIdRegex();

    [GeneratedRegex("^#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$", RegexOptions.CultureInvariant)]
    private static partial Regex HexColorRegex();
}

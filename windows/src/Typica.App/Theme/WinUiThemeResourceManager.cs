using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Typica.Core.Ffi;
using Typica.Core.Theme;
using Windows.UI;

namespace Typica.App.Theme;

public static class WinUiThemeResourceManager
{
    public const string ThemeDictionaryTagKey = "TypicaThemeManagedDictionary";

    public static Color ToWinUiColor(string hex, Color fallback)
    {
        return HexColorParser.TryParse(hex, out var rgba)
            ? Color.FromArgb(rgba.A, rgba.R, rgba.G, rgba.B)
            : fallback;
    }

    public static SolidColorBrush CreateBrush(string hex, Color fallback)
    {
        return new SolidColorBrush(ToWinUiColor(hex, fallback));
    }

    public static ResourceDictionary BuildResourceDictionary(FfiResolvedTheme theme)
    {
        ArgumentNullException.ThrowIfNull(theme);

        var dict = new ResourceDictionary
        {
            [ThemeDictionaryTagKey] = theme.Id,
            ["TypicaThemeId"] = theme.Id,
            ["TypicaThemeName"] = theme.Name
        };

        var tokens = theme.Tokens;
        dict["TypicaBgPrimaryBrush"] = CreateBrush(tokens.BgPrimary, Color.FromArgb(255, 255, 255, 255));
        dict["TypicaBgSecondaryBrush"] = CreateBrush(tokens.BgSecondary, Color.FromArgb(255, 244, 244, 245));
        dict["TypicaBgElevatedBrush"] = CreateBrush(tokens.BgElevated, Color.FromArgb(255, 255, 255, 255));
        dict["TypicaBgSurfaceBrush"] = CreateBrush(tokens.BgSurface, Color.FromArgb(255, 244, 244, 245));
        dict["TypicaBgHoverBrush"] = CreateBrush(tokens.BgHover, Color.FromArgb(255, 228, 228, 231));
        dict["TypicaBgActiveBrush"] = CreateBrush(tokens.BgActive, Color.FromArgb(255, 212, 212, 216));
        dict["TypicaTextPrimaryBrush"] = CreateBrush(tokens.TextPrimary, Color.FromArgb(255, 24, 24, 27));
        dict["TypicaTextSecondaryBrush"] = CreateBrush(tokens.TextSecondary, Color.FromArgb(255, 82, 82, 91));
        dict["TypicaTextMutedBrush"] = CreateBrush(tokens.TextMuted, Color.FromArgb(255, 113, 113, 122));
        dict["TypicaTextInverseBrush"] = CreateBrush(tokens.TextInverse, Color.FromArgb(255, 255, 255, 255));
        dict["TypicaBorderDefaultBrush"] = CreateBrush(tokens.BorderDefault, Color.FromArgb(255, 228, 228, 231));
        dict["TypicaBorderStrongBrush"] = CreateBrush(tokens.BorderStrong, Color.FromArgb(255, 161, 161, 170));
        dict["TypicaAccentBrush"] = CreateBrush(tokens.Accent, Color.FromArgb(255, 37, 99, 235));
        dict["TypicaAccentHoverBrush"] = CreateBrush(tokens.AccentHover, Color.FromArgb(255, 29, 78, 216));
        dict["TypicaSuccessBrush"] = CreateBrush(tokens.Success, Color.FromArgb(255, 22, 163, 74));
        dict["TypicaWarningBrush"] = CreateBrush(tokens.Warning, Color.FromArgb(255, 217, 119, 6));
        dict["TypicaDangerBrush"] = CreateBrush(tokens.Danger, Color.FromArgb(255, 220, 38, 38));

        var syntax = theme.Syntax;
        dict["TypicaSyntaxHeadingBrush"] = CreateBrush(syntax.Heading, ToWinUiColor(tokens.TextPrimary, Color.FromArgb(255, 24, 24, 27)));
        dict["TypicaSyntaxKeywordBrush"] = CreateBrush(syntax.Keyword, ToWinUiColor(tokens.Accent, Color.FromArgb(255, 37, 99, 235)));
        dict["TypicaSyntaxStringBrush"] = CreateBrush(syntax.String, ToWinUiColor(tokens.Success, Color.FromArgb(255, 22, 163, 74)));
        dict["TypicaSyntaxCommentBrush"] = CreateBrush(syntax.Comment, ToWinUiColor(tokens.TextMuted, Color.FromArgb(255, 113, 113, 122)));
        dict["TypicaSyntaxNumberBrush"] = CreateBrush(syntax.Number, ToWinUiColor(tokens.Warning, Color.FromArgb(255, 217, 119, 6)));
        dict["TypicaSyntaxFunctionBrush"] = CreateBrush(syntax.Function, ToWinUiColor(tokens.Accent, Color.FromArgb(255, 37, 99, 235)));
        dict["TypicaSyntaxTypeBrush"] = CreateBrush(syntax.Type, ToWinUiColor(tokens.AccentHover, Color.FromArgb(255, 29, 78, 216)));
        dict["TypicaSyntaxOperatorBrush"] = CreateBrush(syntax.Operator, ToWinUiColor(tokens.TextPrimary, Color.FromArgb(255, 24, 24, 27)));
        dict["TypicaSyntaxLinkBrush"] = CreateBrush(syntax.Link, ToWinUiColor(tokens.Accent, Color.FromArgb(255, 37, 99, 235)));
        dict["TypicaSyntaxCodeBgBrush"] = CreateBrush(syntax.CodeBg, ToWinUiColor(tokens.BgSurface, Color.FromArgb(255, 244, 244, 245)));
        dict["TypicaSyntaxQuoteBorderBrush"] = CreateBrush(syntax.QuoteBorder, ToWinUiColor(tokens.BorderStrong, Color.FromArgb(255, 161, 161, 170)));
        dict["TypicaSyntaxSelectionBrush"] = CreateBrush(syntax.Selection, Color.FromArgb(64, 37, 99, 235));
        dict["TypicaSyntaxHighlightBrush"] = CreateBrush(syntax.Highlight, Color.FromArgb(96, 250, 204, 21));
        dict["TypicaSyntaxStrikethroughBrush"] = CreateBrush(syntax.Strikethrough, ToWinUiColor(tokens.TextMuted, Color.FromArgb(255, 113, 113, 122)));

        var typo = theme.Typography;
        dict["TypicaProseFontFamily"] = new FontFamily(string.IsNullOrWhiteSpace(typo.ProseFont) ? "Segoe UI Variable Text" : typo.ProseFont);
        dict["TypicaUiFontFamily"] = new FontFamily(string.IsNullOrWhiteSpace(typo.UiFont) ? "Segoe UI Variable Text" : typo.UiFont);
        dict["TypicaMonoFontFamily"] = new FontFamily(string.IsNullOrWhiteSpace(typo.MonoFont) ? "Cascadia Mono" : typo.MonoFont);
        dict["TypicaCjkFallbackFontFamily"] = new FontFamily(string.IsNullOrWhiteSpace(typo.CjkFallbackFont) ? "Microsoft YaHei UI" : typo.CjkFallbackFont);
        dict["TypicaFontSize"] = typo.FontSize;
        dict["TypicaLineHeightMultiple"] = typo.LineHeightMultiple;
        dict["TypicaLineHeightPixels"] = Math.Round(typo.FontSize * typo.LineHeightMultiple, 2);
        dict["TypicaParagraphSpacing"] = typo.ParagraphSpacing;
        dict["TypicaLetterSpacing"] = typo.LetterSpacing;
        dict["TypicaMaxLineWidthChars"] = (double)typo.MaxLineWidthChars;
        dict["TypicaCjkLatinAutoSpacing"] = typo.CjkLatinAutoSpacing;

        return dict;
    }

    public static void ApplyToApplicationResources(FfiResolvedTheme theme)
    {
        ArgumentNullException.ThrowIfNull(theme);
        if (Application.Current is null)
        {
            return;
        }

        var merged = Application.Current.Resources.MergedDictionaries;
        for (var i = merged.Count - 1; i >= 0; i--)
        {
            if (merged[i].ContainsKey(ThemeDictionaryTagKey))
            {
                merged.RemoveAt(i);
            }
        }
        merged.Add(BuildResourceDictionary(theme));
    }

    public static void ApplyToWindow(Window window, FrameworkElement? rootElement, FfiResolvedTheme theme)
    {
        ArgumentNullException.ThrowIfNull(window);
        ArgumentNullException.ThrowIfNull(theme);

        ApplyToApplicationResources(theme);

        if (rootElement is not null)
        {
            rootElement.RequestedTheme = theme.Appearance == FfiThemeAppearance.Dark
                ? ElementTheme.Dark
                : ElementTheme.Light;
            if (rootElement is Panel panel)
            {
                panel.Background = CreateBrush(
                    theme.Tokens.BgPrimary,
                    theme.Appearance == FfiThemeAppearance.Dark
                        ? Color.FromArgb(255, 24, 24, 27)
                        : Color.FromArgb(255, 255, 255, 255));
            }
        }

        if (AppWindowTitleBar.IsCustomizationSupported())
        {
            var titleBar = window.AppWindow.TitleBar;
            var bg = ToWinUiColor(theme.Tokens.BgSecondary, Color.FromArgb(255, 244, 244, 245));
            var fg = ToWinUiColor(theme.Tokens.TextPrimary, Color.FromArgb(255, 24, 24, 27));
            var muted = ToWinUiColor(theme.Tokens.TextMuted, Color.FromArgb(255, 113, 113, 122));
            var hover = ToWinUiColor(theme.Tokens.BgHover, Color.FromArgb(255, 228, 228, 231));
            var active = ToWinUiColor(theme.Tokens.BgActive, Color.FromArgb(255, 212, 212, 216));

            titleBar.BackgroundColor = bg;
            titleBar.ForegroundColor = fg;
            titleBar.InactiveBackgroundColor = bg;
            titleBar.InactiveForegroundColor = muted;
            titleBar.ButtonBackgroundColor = bg;
            titleBar.ButtonForegroundColor = fg;
            titleBar.ButtonHoverBackgroundColor = hover;
            titleBar.ButtonHoverForegroundColor = fg;
            titleBar.ButtonPressedBackgroundColor = active;
            titleBar.ButtonPressedForegroundColor = fg;
            titleBar.ButtonInactiveBackgroundColor = bg;
            titleBar.ButtonInactiveForegroundColor = muted;
        }
    }
}

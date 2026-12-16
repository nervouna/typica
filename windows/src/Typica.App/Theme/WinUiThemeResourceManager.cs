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
        dict["TypicaBgSelectionBrush"] = CreateBrush(tokens.BgSelection, Color.FromArgb(255, 215, 232, 255));
        dict["TypicaBgCursorLineBrush"] = CreateBrush(tokens.BgCursorLine, Color.FromArgb(255, 245, 247, 250));
        dict["TypicaBgHoverBrush"] = CreateBrush(tokens.BgHover, Color.FromArgb(255, 228, 228, 231));
        dict["TypicaFgPrimaryBrush"] = CreateBrush(tokens.FgPrimary, Color.FromArgb(255, 24, 24, 27));
        dict["TypicaFgSecondaryBrush"] = CreateBrush(tokens.FgSecondary, Color.FromArgb(255, 82, 82, 91));
        dict["TypicaFgMutedBrush"] = CreateBrush(tokens.FgMuted, Color.FromArgb(255, 113, 113, 122));
        dict["TypicaAccentBrush"] = CreateBrush(tokens.Accent, Color.FromArgb(255, 37, 99, 235));
        dict["TypicaAccentFgBrush"] = CreateBrush(tokens.AccentFg, Color.FromArgb(255, 255, 255, 255));
        dict["TypicaBorderBrush"] = CreateBrush(tokens.Border, Color.FromArgb(255, 228, 228, 231));
        dict["TypicaBorderFocusBrush"] = CreateBrush(tokens.BorderFocus, Color.FromArgb(255, 37, 99, 235));
        dict["TypicaSuccessBrush"] = CreateBrush(tokens.Success, Color.FromArgb(255, 22, 163, 74));
        dict["TypicaWarningBrush"] = CreateBrush(tokens.Warning, Color.FromArgb(255, 217, 119, 6));
        dict["TypicaErrorBrush"] = CreateBrush(tokens.Error, Color.FromArgb(255, 220, 38, 38));
        dict["TypicaInfoBrush"] = CreateBrush(tokens.Info, Color.FromArgb(255, 2, 132, 199));

        var syntax = theme.Syntax;
        dict["TypicaSyntaxHeadingBrush"] = CreateBrush(syntax.Heading, ToWinUiColor(tokens.FgPrimary, Color.FromArgb(255, 24, 24, 27)));
        dict["TypicaSyntaxLinkBrush"] = CreateBrush(syntax.Link, ToWinUiColor(tokens.Accent, Color.FromArgb(255, 37, 99, 235)));
        dict["TypicaSyntaxCodeBrush"] = CreateBrush(syntax.Code, ToWinUiColor(tokens.FgPrimary, Color.FromArgb(255, 180, 35, 24)));
        dict["TypicaSyntaxCodeBgBrush"] = CreateBrush(syntax.CodeBg, ToWinUiColor(tokens.BgElevated, Color.FromArgb(255, 244, 244, 245)));
        dict["TypicaSyntaxBlockquoteBrush"] = CreateBrush(syntax.Blockquote, ToWinUiColor(tokens.FgSecondary, Color.FromArgb(255, 75, 85, 99)));
        dict["TypicaSyntaxKeywordBrush"] = CreateBrush(syntax.Keyword, ToWinUiColor(tokens.Accent, Color.FromArgb(255, 37, 99, 235)));
        dict["TypicaSyntaxStringBrush"] = CreateBrush(syntax.String, ToWinUiColor(tokens.Success, Color.FromArgb(255, 22, 163, 74)));
        dict["TypicaSyntaxNumberBrush"] = CreateBrush(syntax.Number, ToWinUiColor(tokens.Warning, Color.FromArgb(255, 217, 119, 6)));
        dict["TypicaSyntaxCommentBrush"] = CreateBrush(syntax.Comment, ToWinUiColor(tokens.FgMuted, Color.FromArgb(255, 113, 113, 122)));
        dict["TypicaSyntaxTypeNameBrush"] = CreateBrush(syntax.TypeName, ToWinUiColor(tokens.Info, Color.FromArgb(255, 3, 105, 161)));
        dict["TypicaSyntaxFunctionBrush"] = CreateBrush(syntax.Function, ToWinUiColor(tokens.Accent, Color.FromArgb(255, 37, 99, 235)));
        dict["TypicaSyntaxOperatorBrush"] = CreateBrush(syntax.Operator, ToWinUiColor(tokens.FgPrimary, Color.FromArgb(255, 24, 24, 27)));
        dict["TypicaSyntaxTagBrush"] = CreateBrush(syntax.Tag, ToWinUiColor(tokens.Error, Color.FromArgb(255, 185, 28, 28)));
        dict["TypicaSyntaxAttributeBrush"] = CreateBrush(syntax.Attribute, ToWinUiColor(tokens.Warning, Color.FromArgb(255, 154, 52, 18)));

        var typo = theme.Typography;
        dict["TypicaProseFontFamily"] = new FontFamily(CustomThemeDraft.ResolveWindowsFontFamilyName(typo.ProseFont, "Segoe UI Variable Text"));
        dict["TypicaUiFontFamily"] = new FontFamily(CustomThemeDraft.ResolveWindowsFontFamilyName(typo.UiFont, "Segoe UI Variable Text"));
        dict["TypicaMonoFontFamily"] = new FontFamily(CustomThemeDraft.ResolveWindowsFontFamilyName(typo.MonoFont, "Cascadia Mono"));
        dict["TypicaCjkFallbackFontFamily"] = new FontFamily(CustomThemeDraft.ResolveWindowsFontFamilyName(typo.CjkFallbackFont, "Microsoft YaHei UI"));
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
            var fg = ToWinUiColor(theme.Tokens.FgPrimary, Color.FromArgb(255, 24, 24, 27));
            var muted = ToWinUiColor(theme.Tokens.FgMuted, Color.FromArgb(255, 113, 113, 122));
            var hover = ToWinUiColor(theme.Tokens.BgHover, Color.FromArgb(255, 228, 228, 231));
            var active = ToWinUiColor(theme.Tokens.BgSelection, Color.FromArgb(255, 212, 212, 216));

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

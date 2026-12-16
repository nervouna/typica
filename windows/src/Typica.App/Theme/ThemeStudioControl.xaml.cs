using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Typica.Core.Ffi;
using Typica.Core.Theme;
using Windows.UI;

namespace Typica.App.Theme;

public sealed partial class ThemeStudioControl : UserControl
{
    private readonly ThemeStudioService _service;
    private bool _isBinding;

    public ThemeStudioControl(ThemeStudioService service)
    {
        _service = service ?? throw new ArgumentNullException(nameof(service));
        InitializeComponent();
        BindCatalog();
        BindDraftToControls();
        UpdateLivePreview();
    }

    public event EventHandler<FfiResolvedTheme>? ThemeApplied;

    private void BindCatalog()
    {
        _isBinding = true;
        try
        {
            PresetComboBox.Items.Clear();
            foreach (var preset in _service.BuiltinPresets)
            {
                PresetComboBox.Items.Add(new ThemeChoice(preset.Id, $"{preset.Name} (Preset)"));
            }
            foreach (var custom in _service.CustomThemes)
            {
                PresetComboBox.Items.Add(new ThemeChoice(custom.Id, $"{custom.Name} (Custom)"));
            }

            for (var i = 0; i < PresetComboBox.Items.Count; i++)
            {
                if (PresetComboBox.Items[i] is ThemeChoice choice &&
                    string.Equals(choice.Id, _service.ActiveTheme.Id, StringComparison.Ordinal))
                {
                    PresetComboBox.SelectedIndex = i;
                    break;
                }
            }
        }
        finally
        {
            _isBinding = false;
        }
    }

    private void BindDraftToControls()
    {
        _isBinding = true;
        try
        {
            var draft = _service.Draft;
            ThemeIdTextBox.Text = draft.Id;
            ThemeNameTextBox.Text = draft.Name;
            AppearanceComboBox.SelectedIndex = draft.Appearance == FfiThemeAppearance.Dark ? 1 : 0;

            BgPrimaryBox.Text = draft.Semantic.BgPrimary;
            BgSecondaryBox.Text = draft.Semantic.BgSecondary;
            BgSurfaceBox.Text = draft.Semantic.BgSurface;
            TextPrimaryBox.Text = draft.Semantic.TextPrimary;
            TextSecondaryBox.Text = draft.Semantic.TextSecondary;
            BorderDefaultBox.Text = draft.Semantic.BorderDefault;
            AccentBox.Text = draft.Semantic.Accent;
            AccentHoverBox.Text = draft.Semantic.AccentHover;
            DangerBox.Text = draft.Semantic.Danger;

            SyntaxHeadingBox.Text = draft.Syntax.Heading;
            SyntaxKeywordBox.Text = draft.Syntax.Keyword;
            SyntaxStringBox.Text = draft.Syntax.String;
            SyntaxCommentBox.Text = draft.Syntax.Comment;
            SyntaxLinkBox.Text = draft.Syntax.Link;
            SyntaxCodeBgBox.Text = draft.Syntax.CodeBg;

            ProseFontBox.Text = draft.Typography.ProseFont;
            UiFontBox.Text = draft.Typography.UiFont;
            MonoFontBox.Text = draft.Typography.MonoFont;
            CjkFontBox.Text = draft.Typography.CjkFallbackFont;
            FontSizeNumberBox.Value = draft.Typography.FontSize;
            LineHeightNumberBox.Value = draft.Typography.LineHeightMultiple;
            ParagraphSpacingNumberBox.Value = draft.Typography.ParagraphSpacing;
            LetterSpacingNumberBox.Value = draft.Typography.LetterSpacing;
            MaxLineWidthNumberBox.Value = draft.Typography.MaxLineWidthChars;
            CjkAutoSpacingToggle.IsOn = draft.Typography.CjkLatinAutoSpacing;
        }
        finally
        {
            _isBinding = false;
        }
    }

    private void PushControlsToDraft()
    {
        _service.UpdateDraft(draft =>
        {
            draft.Id = ThemeIdTextBox.Text;
            draft.Name = ThemeNameTextBox.Text;
            draft.Appearance = AppearanceComboBox.SelectedIndex == 1
                ? FfiThemeAppearance.Dark
                : FfiThemeAppearance.Light;

            draft.Semantic.BgPrimary = BgPrimaryBox.Text;
            draft.Semantic.BgSecondary = BgSecondaryBox.Text;
            draft.Semantic.BgSurface = BgSurfaceBox.Text;
            draft.Semantic.TextPrimary = TextPrimaryBox.Text;
            draft.Semantic.TextSecondary = TextSecondaryBox.Text;
            draft.Semantic.BorderDefault = BorderDefaultBox.Text;
            draft.Semantic.Accent = AccentBox.Text;
            draft.Semantic.AccentHover = AccentHoverBox.Text;
            draft.Semantic.Danger = DangerBox.Text;

            draft.Syntax.Heading = SyntaxHeadingBox.Text;
            draft.Syntax.Keyword = SyntaxKeywordBox.Text;
            draft.Syntax.String = SyntaxStringBox.Text;
            draft.Syntax.Comment = SyntaxCommentBox.Text;
            draft.Syntax.Link = SyntaxLinkBox.Text;
            draft.Syntax.CodeBg = SyntaxCodeBgBox.Text;

            draft.Typography.ProseFont = ProseFontBox.Text;
            draft.Typography.UiFont = UiFontBox.Text;
            draft.Typography.MonoFont = MonoFontBox.Text;
            draft.Typography.CjkFallbackFont = CjkFontBox.Text;

            if (!double.IsNaN(FontSizeNumberBox.Value))
            {
                draft.Typography.FontSize = FontSizeNumberBox.Value;
            }
            if (!double.IsNaN(LineHeightNumberBox.Value))
            {
                draft.Typography.LineHeightMultiple = LineHeightNumberBox.Value;
            }
            if (!double.IsNaN(ParagraphSpacingNumberBox.Value))
            {
                draft.Typography.ParagraphSpacing = ParagraphSpacingNumberBox.Value;
            }
            if (!double.IsNaN(LetterSpacingNumberBox.Value))
            {
                draft.Typography.LetterSpacing = LetterSpacingNumberBox.Value;
            }
            if (!double.IsNaN(MaxLineWidthNumberBox.Value))
            {
                draft.Typography.MaxLineWidthChars = (uint)Math.Clamp(
                    Math.Round(MaxLineWidthNumberBox.Value),
                    ThemeSchemaCatalog.MaxLineWidthMin,
                    ThemeSchemaCatalog.MaxLineWidthMax);
            }
            draft.Typography.CjkLatinAutoSpacing = CjkAutoSpacingToggle.IsOn;
        });

        UpdateLivePreview();
    }

    private void UpdateLivePreview()
    {
        var theme = _service.PreviewTheme;
        var tokens = theme.Tokens;
        var syntax = theme.Syntax;
        var typo = theme.Typography;

        PreviewSurfaceBorder.Background = WinUiThemeResourceManager.CreateBrush(tokens.BgPrimary, Color.FromArgb(255, 255, 255, 255));
        PreviewSurfaceBorder.BorderBrush = WinUiThemeResourceManager.CreateBrush(tokens.BorderDefault, Color.FromArgb(255, 228, 228, 231));
        PreviewBadgeText.Foreground = WinUiThemeResourceManager.CreateBrush(tokens.TextMuted, Color.FromArgb(255, 113, 113, 122));
        PreviewHeadingText.Foreground = WinUiThemeResourceManager.CreateBrush(syntax.Heading, Color.FromArgb(255, 24, 24, 27));
        PreviewBodyText.Foreground = WinUiThemeResourceManager.CreateBrush(tokens.TextPrimary, Color.FromArgb(255, 24, 24, 27));
        PreviewBodyText.FontSize = typo.FontSize;
        if (!string.IsNullOrWhiteSpace(typo.ProseFont))
        {
            PreviewBodyText.FontFamily = new FontFamily(typo.ProseFont);
        }

        PreviewCodeBox.Background = WinUiThemeResourceManager.CreateBrush(syntax.CodeBg, Color.FromArgb(255, 244, 244, 245));
        PreviewCodeKeywordText.Foreground = WinUiThemeResourceManager.CreateBrush(syntax.Keyword, Color.FromArgb(255, 37, 99, 235));
        PreviewCodeCommentText.Foreground = WinUiThemeResourceManager.CreateBrush(syntax.Comment, Color.FromArgb(255, 113, 113, 122));
        if (!string.IsNullOrWhiteSpace(typo.MonoFont))
        {
            var mono = new FontFamily(typo.MonoFont);
            PreviewCodeKeywordText.FontFamily = mono;
            PreviewCodeCommentText.FontFamily = mono;
        }

        PreviewAccentPill.Background = WinUiThemeResourceManager.CreateBrush(tokens.Accent, Color.FromArgb(255, 37, 99, 235));
        PreviewAccentText.Foreground = WinUiThemeResourceManager.CreateBrush(tokens.TextInverse, Color.FromArgb(255, 255, 255, 255));

        StatusMessageText.Text = _service.ValidationError ?? $"Previewing {theme.Name} ({theme.Id})";
    }

    private void OnPresetSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_isBinding || PresetComboBox.SelectedItem is not ThemeChoice choice)
        {
            return;
        }

        var selected = _service.SelectPreset(choice.Id);
        BindDraftToControls();
        UpdateLivePreview();
        ThemeApplied?.Invoke(this, selected);
    }

    private void OnApplyPresetClick(object sender, RoutedEventArgs e)
    {
        if (PresetComboBox.SelectedItem is not ThemeChoice choice)
        {
            return;
        }

        var selected = _service.SelectPreset(choice.Id);
        BindDraftToControls();
        UpdateLivePreview();
        ThemeApplied?.Invoke(this, selected);
        StatusMessageText.Text = $"Applied theme {selected.Name}.";
    }

    private void OnResetDraftClick(object sender, RoutedEventArgs e)
    {
        _service.ResetDraftFromActive();
        BindDraftToControls();
        UpdateLivePreview();
    }

    private void OnSaveCustomThemeClick(object sender, RoutedEventArgs e)
    {
        try
        {
            PushControlsToDraft();
            var saved = _service.SaveAndApplyCustomTheme();
            BindCatalog();
            BindDraftToControls();
            UpdateLivePreview();
            ThemeApplied?.Invoke(this, saved);
            StatusMessageText.Text = $"Saved and applied custom theme {saved.Name} ({saved.Id}).";
        }
        catch (Exception ex)
        {
            StatusMessageText.Text = ex.Message;
        }
    }

    private void OnFieldTextChanged(object sender, TextChangedEventArgs e)
    {
        if (!_isBinding)
        {
            PushControlsToDraft();
        }
    }

    private void OnAppearanceChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!_isBinding)
        {
            PushControlsToDraft();
        }
    }

    private void OnTypographyNumberChanged(NumberBox sender, NumberBoxValueChangedEventArgs args)
    {
        if (!_isBinding)
        {
            PushControlsToDraft();
        }
    }

    private void OnToggleChanged(object sender, RoutedEventArgs e)
    {
        if (!_isBinding)
        {
            PushControlsToDraft();
        }
    }

    private sealed record ThemeChoice(string Id, string Label)
    {
        public override string ToString() => Label;
    }
}

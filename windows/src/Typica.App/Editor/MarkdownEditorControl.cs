using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Media;
using Typica.App.Theme;
using Typica.Core;
using Typica.Core.Editor;
using Typica.Core.Ffi;
using Typica.Core.Theme;
using Windows.UI;

namespace Typica.App.Editor;

public sealed class MarkdownEditorControl : UserControl, IDisposable
{
    private readonly RichEditBox _editorBox;
    private readonly Border _splitPreviewBorder;
    private readonly RichTextBlock _splitPreviewTextBlock;
    private readonly ColumnDefinition _editorColumn;
    private readonly ColumnDefinition _previewColumn;
    private readonly TextBlock _modeBadge;
    private readonly TextBlock _imeBadge;
    private readonly ToggleSwitch _livePreviewToggle;
    private readonly ComboBox _keymapCombo;
    private TsfRichEditBoxCoordinator? _coordinator;
    private FfiResolvedTheme _theme = TypicaWorkspaceBridge.ResolveTheme("light");
    private EditorPresentationMode _presentationMode = EditorPresentationMode.LivePreview;
    private Action<EditorPresentationMode>? _onPresentationModeChanged;
    private bool _isSyncingKeymap;
    private bool _isSyncingMode;

    public MarkdownEditorControl()
    {
        _modeBadge = new TextBlock { Text = "Default", VerticalAlignment = VerticalAlignment.Center };
        _imeBadge = new TextBlock { Text = "IME Idle", VerticalAlignment = VerticalAlignment.Center };
        _livePreviewToggle = new ToggleSwitch { Header = "Live Preview", IsOn = true };
        _keymapCombo = new ComboBox { MinWidth = 120 };
        _keymapCombo.Items.Add("Default");
        _keymapCombo.Items.Add("Vim");
        _keymapCombo.Items.Add("Emacs");
        _keymapCombo.SelectedIndex = 0;

        _editorBox = new RichEditBox
        {
            AcceptsReturn = true,
            TextWrapping = TextWrapping.Wrap
        };

        _splitPreviewTextBlock = new RichTextBlock
        {
            IsTextSelectionEnabled = true,
            TextWrapping = TextWrapping.Wrap
        };

        _splitPreviewBorder = new Border
        {
            Visibility = Visibility.Collapsed,
            Padding = new Thickness(12),
            CornerRadius = new CornerRadius(6),
            BorderThickness = new Thickness(1),
            Child = new ScrollViewer
            {
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                Content = _splitPreviewTextBlock
            }
        };

        _livePreviewToggle.Toggled += (_, _) =>
        {
            if (_isSyncingMode)
            {
                return;
            }
            var nextMode = _livePreviewToggle.IsOn
                ? EditorPresentationMode.LivePreview
                : EditorPresentationMode.Source;
            SetPresentationMode(nextMode);
            _onPresentationModeChanged?.Invoke(nextMode);
        };

        _keymapCombo.SelectionChanged += (_, _) =>
        {
            if (_coordinator is null || _isSyncingKeymap)
            {
                return;
            }
            var mode = _keymapCombo.SelectedIndex switch
            {
                1 => FfiKeymapMode.Vim,
                2 => FfiKeymapMode.Emacs,
                _ => FfiKeymapMode.Default
            };
            _coordinator.SetKeymapMode(mode);
            RefreshBadges();
        };

        var toolbar = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 12,
            Padding = new Thickness(8, 4, 8, 4)
        };
        toolbar.Children.Add(_keymapCombo);
        toolbar.Children.Add(_livePreviewToggle);
        toolbar.Children.Add(_modeBadge);
        toolbar.Children.Add(_imeBadge);

        _editorColumn = new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) };
        _previewColumn = new ColumnDefinition { Width = new GridLength(0) };

        var bodyGrid = new Grid { ColumnSpacing = 10 };
        bodyGrid.ColumnDefinitions.Add(_editorColumn);
        bodyGrid.ColumnDefinitions.Add(_previewColumn);
        Grid.SetColumn(_editorBox, 0);
        Grid.SetColumn(_splitPreviewBorder, 1);
        bodyGrid.Children.Add(_editorBox);
        bodyGrid.Children.Add(_splitPreviewBorder);

        var root = new Grid { RowSpacing = 8 };
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        Grid.SetRow(toolbar, 0);
        Grid.SetRow(bodyGrid, 1);
        root.Children.Add(toolbar);
        root.Children.Add(bodyGrid);

        Content = root;
    }

    public RichEditBox EditorBox => _editorBox;

    public string CurrentText => _coordinator?.CurrentText ?? string.Empty;

    public bool HasActivePreedit => _coordinator?.HasActivePreedit == true;

    public EditorPresentationMode PresentationMode => _presentationMode;

    public void Attach(
        FfiResolvedTheme theme,
        FfiKeymapMode keymapMode,
        Action<string>? onWorkspaceCommand = null,
        Action<string>? onTextCommitted = null,
        Func<IntPtr>? hwndProvider = null,
        string? keymapOverridesJson = null,
        bool keymapOverridesLocallyApproved = true,
        EditorPresentationMode presentationMode = EditorPresentationMode.LivePreview,
        Action<EditorPresentationMode>? onPresentationModeChanged = null,
        Action<int, int>? onSelectionChanged = null)
    {
        _theme = theme ?? throw new ArgumentNullException(nameof(theme));
        _onPresentationModeChanged = onPresentationModeChanged;
        _coordinator?.Dispose();
        _coordinator = new TsfRichEditBoxCoordinator(
            _editorBox,
            theme,
            keymapMode,
            onWorkspaceCommand,
            committed =>
            {
                if (_presentationMode == EditorPresentationMode.Split)
                {
                    RenderSplitPreview(committed);
                }
                onTextCommitted?.Invoke(committed);
            },
            hwndProvider,
            keymapOverridesJson,
            keymapOverridesLocallyApproved,
            onSelectionChanged);
        _coordinator.StateChanged += RefreshBadges;
        _isSyncingKeymap = true;
        try
        {
            _keymapCombo.SelectedIndex = keymapMode switch
            {
                FfiKeymapMode.Vim => 1,
                FfiKeymapMode.Emacs => 2,
                _ => 0
            };
        }
        finally
        {
            _isSyncingKeymap = false;
        }
        SetPresentationMode(presentationMode);
        RefreshBadges();
    }

    public void SetPresentationMode(EditorPresentationMode mode)
    {
        _presentationMode = mode;
        _isSyncingMode = true;
        try
        {
            _livePreviewToggle.IsOn = mode == EditorPresentationMode.LivePreview;
        }
        finally
        {
            _isSyncingMode = false;
        }

        if (_coordinator is not null)
        {
            _coordinator.LivePreviewEnabled = mode == EditorPresentationMode.LivePreview;
        }

        if (mode == EditorPresentationMode.Split)
        {
            _previewColumn.Width = new GridLength(1, GridUnitType.Star);
            _splitPreviewBorder.Visibility = Visibility.Visible;
            RenderSplitPreview(CurrentText);
        }
        else
        {
            _splitPreviewBorder.Visibility = Visibility.Collapsed;
            _previewColumn.Width = new GridLength(0);
        }
    }

    public void RevealSelection(int start, int length)
    {
        if (_coordinator is not null)
        {
            _coordinator.RevealSelection(start, length);
            return;
        }
        var text = CurrentText;
        var safeStart = Math.Clamp(start, 0, text.Length);
        var safeEnd = Math.Clamp(safeStart + Math.Max(0, length), safeStart, text.Length);
        _editorBox.Document.Selection.SetRange(safeStart, safeEnd);
        _editorBox.Document.Selection.ScrollIntoView(PointOptions.Start);
    }

    public bool FocusEditor()
    {
        return _editorBox.Focus(FocusState.Programmatic);
    }

    public void UpdateKeymapConfig(FfiKeymapMode keymapMode, string? keymapOverridesJson, bool locallyApproved = false)
    {
        _isSyncingKeymap = true;
        try
        {
            _keymapCombo.SelectedIndex = keymapMode switch
            {
                FfiKeymapMode.Vim => 1,
                FfiKeymapMode.Emacs => 2,
                _ => 0
            };
            _coordinator?.SetKeymapConfig(keymapMode, keymapOverridesJson, locallyApproved);
        }
        finally
        {
            _isSyncingKeymap = false;
        }
        RefreshBadges();
    }

    public void SetText(string text)
    {
        _coordinator?.SetDocumentText(text);
        if (_presentationMode == EditorPresentationMode.Split)
        {
            RenderSplitPreview(text ?? string.Empty);
        }
    }

    public void UpdateTheme(FfiResolvedTheme theme)
    {
        _theme = theme ?? throw new ArgumentNullException(nameof(theme));
        _coordinator?.SetTheme(theme);
        if (_presentationMode == EditorPresentationMode.Split)
        {
            RenderSplitPreview(CurrentText);
        }
    }

    private void RenderSplitPreview(string source)
    {
        _splitPreviewBorder.Background = WinUiThemeResourceManager.CreateBrush(
            _theme.Tokens.BgSecondary,
            Color.FromArgb(255, 244, 244, 245));
        _splitPreviewBorder.BorderBrush = WinUiThemeResourceManager.CreateBrush(
            _theme.Tokens.Border,
            Color.FromArgb(255, 228, 228, 231));

        _splitPreviewTextBlock.Blocks.Clear();
        var baseParagraph = new Paragraph();

        if (string.IsNullOrEmpty(source))
        {
            _splitPreviewTextBlock.Blocks.Add(baseParagraph);
            return;
        }

        var plan = MarkdownLivePreviewPlanner.Build(
            source,
            document: null,
            selectionStartUtf16: -1,
            selectionEndUtf16: -1,
            activePreeditUtf16Range: null,
            _theme);

        var proseFamily = new FontFamily(CustomThemeDraft.ResolveWindowsFontFamilyName(_theme.Typography.ProseFont, "Segoe UI Variable Text"));
        var monoFamily = new FontFamily(CustomThemeDraft.ResolveWindowsFontFamilyName(_theme.Typography.MonoFont, "Cascadia Mono"));
        var primaryBrush = WinUiThemeResourceManager.CreateBrush(_theme.Tokens.FgPrimary, Color.FromArgb(255, 24, 24, 27));
        var mutedBrush = WinUiThemeResourceManager.CreateBrush(_theme.Tokens.FgMuted, Color.FromArgb(255, 113, 113, 122));
        var headingBrush = WinUiThemeResourceManager.CreateBrush(_theme.Syntax.Heading, Color.FromArgb(255, 24, 24, 27));
        var linkBrush = WinUiThemeResourceManager.CreateBrush(_theme.Syntax.Link, Color.FromArgb(255, 37, 99, 235));
        var codeBrush = WinUiThemeResourceManager.CreateBrush(_theme.Syntax.Code, Color.FromArgb(255, 180, 35, 24));
        var quoteBrush = WinUiThemeResourceManager.CreateBrush(_theme.Syntax.Blockquote, Color.FromArgb(255, 75, 85, 99));
        var baseSize = Math.Max(10.0, _theme.Typography.FontSize);

        var syntaxHidden = new bool[source.Length];
        foreach (var run in plan.Runs)
        {
            if (run.Role == MarkdownDecorationRole.SyntaxMuted)
            {
                var end = Math.Min(source.Length, run.Utf16Start + run.Utf16Length);
                for (var i = Math.Max(0, run.Utf16Start); i < end; i++)
                {
                    syntaxHidden[i] = true;
                }
            }
        }

        var styleRuns = plan.Runs
            .Where(r => r.Role != MarkdownDecorationRole.SyntaxMuted
                && r.Role != MarkdownDecorationRole.SyntaxRevealed
                && r.Role != MarkdownDecorationRole.CjkLatinSpacing)
            .ToList();

        var boundaries = new SortedSet<int> { 0, source.Length };
        foreach (var r in styleRuns)
        {
            var s = Math.Clamp(r.Utf16Start, 0, source.Length);
            var e = Math.Clamp(r.Utf16Start + r.Utf16Length, s, source.Length);
            boundaries.Add(s);
            boundaries.Add(e);
        }

        var pos = 0;
        foreach (var next in boundaries)
        {
            if (next <= pos)
            {
                continue;
            }

            var slice = ExtractVisibleSlice(source, pos, next, syntaxHidden);
            if (!string.IsNullOrEmpty(slice))
            {
                var isBold = false;
                var isItalic = false;
                var isCode = false;
                var isLink = false;
                var isStrike = false;
                var isQuote = false;
                byte? headingLevel = null;

                foreach (var r in styleRuns)
                {
                    if (r.Utf16Start <= pos && r.Utf16Start + r.Utf16Length >= next)
                    {
                        switch (r.Role)
                        {
                            case MarkdownDecorationRole.Heading:
                                headingLevel = r.HeadingLevel ?? 1;
                                isBold = true;
                                break;
                            case MarkdownDecorationRole.Bold:
                                isBold = true;
                                break;
                            case MarkdownDecorationRole.Italic:
                                isItalic = true;
                                break;
                            case MarkdownDecorationRole.StrongEmphasis:
                                isBold = true;
                                isItalic = true;
                                break;
                            case MarkdownDecorationRole.InlineCode:
                            case MarkdownDecorationRole.CodeBlock:
                            case MarkdownDecorationRole.CodeBody:
                                isCode = true;
                                break;
                            case MarkdownDecorationRole.Link:
                            case MarkdownDecorationRole.WikiLink:
                            case MarkdownDecorationRole.Embed:
                            case MarkdownDecorationRole.TypicaUri:
                            case MarkdownDecorationRole.Autolink:
                                isLink = true;
                                break;
                            case MarkdownDecorationRole.Strikethrough:
                                isStrike = true;
                                break;
                            case MarkdownDecorationRole.Blockquote:
                            case MarkdownDecorationRole.Callout:
                                isQuote = true;
                                break;
                        }
                    }
                }

                var textRun = new Run
                {
                    Text = slice,
                    FontFamily = isCode ? monoFamily : proseFamily,
                    FontSize = headingLevel is { } lvl
                        ? baseSize * (lvl switch { 1 => 1.65, 2 => 1.40, 3 => 1.22, _ => 1.08 })
                        : baseSize,
                    FontWeight = isBold ? FontWeights.Bold : FontWeights.Normal,
                    FontStyle = isItalic || isQuote ? Windows.UI.Text.FontStyle.Italic : Windows.UI.Text.FontStyle.Normal,
                    Foreground = headingLevel is not null
                        ? headingBrush
                        : isLink
                            ? linkBrush
                            : isCode
                                ? codeBrush
                                : isStrike
                                    ? mutedBrush
                                    : isQuote
                                        ? quoteBrush
                                        : primaryBrush
                };

                if (isLink)
                {
                    var underline = new Underline();
                    underline.Inlines.Add(textRun);
                    baseParagraph.Inlines.Add(underline);
                }
                else
                {
                    baseParagraph.Inlines.Add(textRun);
                }
            }

            pos = next;
        }

        _splitPreviewTextBlock.Blocks.Add(baseParagraph);
    }

    private static string ExtractVisibleSlice(string source, int start, int end, bool[] syntaxHidden)
    {
        var anyHidden = false;
        for (var i = start; i < end; i++)
        {
            if (syntaxHidden[i])
            {
                anyHidden = true;
                break;
            }
        }
        if (!anyHidden)
        {
            return source[start..end];
        }

        var chars = new List<char>(end - start);
        for (var i = start; i < end; i++)
        {
            if (!syntaxHidden[i])
            {
                chars.Add(source[i]);
            }
        }
        return chars.Count == 0 ? string.Empty : new string(chars.ToArray());
    }

    private void RefreshBadges()
    {
        if (_coordinator is null)
        {
            return;
        }
        _modeBadge.Text = _coordinator.Keymap.Mode == FfiKeymapMode.Vim
            ? $"Vim: {_coordinator.Keymap.VimMode}"
            : _coordinator.Keymap.Mode.ToString();
        _imeBadge.Text = _coordinator.Keymap.Ime.HasActivePreedit
            ? $"IME Preedit ({_coordinator.Keymap.Ime.Preedit.Text})"
            : "IME Idle";
    }

    public void Dispose() => _coordinator?.Dispose();
}

public sealed class EditorRegistry
{
    private readonly Dictionary<FfiItemKind, Func<Control>> _factories = new();

    public EditorRegistry()
    {
        Register(FfiItemKind.Markdown, () => new MarkdownEditorControl());
        Register(FfiItemKind.Plaintext, () => new TextBox
        {
            AcceptsReturn = true,
            TextWrapping = TextWrapping.Wrap
        });
    }

    public void Register(FfiItemKind kind, Func<Control> factory)
    {
        _factories[kind] = factory ?? throw new ArgumentNullException(nameof(factory));
    }

    public bool TryCreateEditor(FfiItemKind kind, out Control? control)
    {
        if (_factories.TryGetValue(kind, out var factory))
        {
            control = factory();
            return true;
        }
        control = null;
        return false;
    }

    public IReadOnlyCollection<FfiItemKind> RegisteredKinds => _factories.Keys;
}

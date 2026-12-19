using Microsoft.UI.Input;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Typica.Core.Editor;
using Typica.Core.Ffi;
using Windows.System;
using Windows.UI;
using Windows.UI.Core;

namespace Typica.App.Editor;

public sealed class RichEditBoxTextBufferAdapter : ITypicaTextBuffer, IDisposable
{
    private readonly RichEditBox _richEditBox;
    private volatile string? _cachedClipboardText;
    private bool _disposed;

    public RichEditBoxTextBufferAdapter(RichEditBox richEditBox)
    {
        _richEditBox = richEditBox ?? throw new ArgumentNullException(nameof(richEditBox));
        try
        {
            Windows.ApplicationModel.DataTransfer.Clipboard.ContentChanged += OnClipboardContentChanged;
            _ = RefreshClipboardCacheAsync();
        }
        catch
        {
        }
    }

    public string BufferText
    {
        get
        {
            _richEditBox.Document.GetText(TextGetOptions.None, out var text);
            return NormalizeRichEditText(text);
        }
    }

    public Utf16Range SelectedUtf16Range
    {
        get
        {
            var sel = _richEditBox.Document.Selection;
            var start = Math.Min(sel.StartPosition, sel.EndPosition);
            var end = Math.Max(sel.StartPosition, sel.EndPosition);
            return new Utf16Range(Math.Max(0, start), Math.Max(0, end - start));
        }
        set
        {
            _richEditBox.Document.Selection.SetRange(value.Start, value.End);
        }
    }

    public void ReplaceUtf16Range(Utf16Range range, string replacement)
    {
        var docRange = _richEditBox.Document.GetRange(range.Start, range.End);
        docRange.Text = replacement ?? string.Empty;
        var nextPos = range.Start + (replacement?.Length ?? 0);
        _richEditBox.Document.Selection.SetRange(nextPos, nextPos);
    }

    public bool PerformUndo()
    {
        if (_richEditBox.Document.CanUndo())
        {
            _richEditBox.Document.Undo();
            return true;
        }
        return false;
    }

    public bool PerformRedo()
    {
        if (_richEditBox.Document.CanRedo())
        {
            _richEditBox.Document.Redo();
            return true;
        }
        return false;
    }

    public void CopyToClipboard(string text)
    {
        var value = text ?? string.Empty;
        _cachedClipboardText = NormalizeClipboardText(value);
        var pkg = new Windows.ApplicationModel.DataTransfer.DataPackage();
        pkg.SetText(value);
        Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(pkg);
    }

    public string? PasteFromClipboard() => ReadClipboardText();

    public string? ReadClipboardText()
    {
        try
        {
            if (!TryStartClipboardTextRead(out var op) || op is null)
            {
                return null;
            }

            if (op.Status == Windows.Foundation.AsyncStatus.Completed)
            {
                var text = NormalizeClipboardText(op.GetResults());
                _cachedClipboardText = text;
                return text;
            }

            op.Completed = (asyncOp, status) =>
            {
                if (_disposed || status != Windows.Foundation.AsyncStatus.Completed)
                {
                    return;
                }
                try
                {
                    _cachedClipboardText = NormalizeClipboardText(asyncOp.GetResults());
                }
                catch
                {
                }
            };
        }
        catch
        {
        }

        return _cachedClipboardText;
    }

    private void OnClipboardContentChanged(object? sender, object e)
    {
        if (_disposed)
        {
            return;
        }

        var dispatcher = _richEditBox.DispatcherQueue;
        if (dispatcher is not null)
        {
            dispatcher.TryEnqueue(() => _ = RefreshClipboardCacheAsync());
        }
        else
        {
            _ = RefreshClipboardCacheAsync();
        }
    }

    private async Task RefreshClipboardCacheAsync()
    {
        if (_disposed)
        {
            return;
        }

        try
        {
            if (!TryStartClipboardTextRead(out var op) || op is null)
            {
                return;
            }

            var text = await op;
            if (!_disposed)
            {
                _cachedClipboardText = NormalizeClipboardText(text);
            }
        }
        catch
        {
        }
    }

    private bool TryStartClipboardTextRead(out Windows.Foundation.IAsyncOperation<string>? op)
    {
        op = null;
        var view = Windows.ApplicationModel.DataTransfer.Clipboard.GetContent();
        if (view is null || !view.Contains(Windows.ApplicationModel.DataTransfer.StandardDataFormats.Text))
        {
            _cachedClipboardText = null;
            return false;
        }

        op = view.GetTextAsync();
        return true;
    }

    private static string NormalizeClipboardText(string? raw) =>
        string.IsNullOrEmpty(raw)
            ? string.Empty
            : raw.Replace("\r\n", "\n", StringComparison.Ordinal).Replace('\r', '\n');

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }
        _disposed = true;
        try
        {
            Windows.ApplicationModel.DataTransfer.Clipboard.ContentChanged -= OnClipboardContentChanged;
        }
        catch
        {
        }
    }

    public void ScrollPage(int direction)
    {
        _richEditBox.Document.Selection.MoveDown(TextRangeUnit.Screen, direction, false);
    }

    public void RecenterCursor()
    {
        _richEditBox.Document.Selection.ScrollIntoView(PointOptions.Start);
    }

    public void SelectAllText()
    {
        var len = BufferText.Length;
        _richEditBox.Document.Selection.SetRange(0, len);
    }

    public static string NormalizeRichEditText(string? raw)
    {
        if (string.IsNullOrEmpty(raw))
        {
            return string.Empty;
        }
        var normalized = raw.Replace("\r\n", "\n", StringComparison.Ordinal).Replace('\r', '\n');
        return normalized.EndsWith('\n') ? normalized[..^1] : normalized;
    }
}

public sealed class TsfRichEditBoxCoordinator : IDisposable
{
    private readonly RichEditBox _richEditBox;
    private readonly TypicaKeymapController _keymap;
    private readonly TypicaEditingCommandExecutor _executor;
    private readonly RichEditBoxTextBufferAdapter _buffer;
    private readonly Action<string>? _onTextCommitted;
    private readonly Func<IntPtr>? _hwndProvider;
    private readonly Action<int, int>? _onSelectionChanged;

    private MarkdownEditorDocumentSession? _markdownSession;
    private FfiResolvedTheme _theme;
    private bool _livePreviewEnabled = true;
    private bool _isApplyingFormatting;
    private bool _isSyncingText;
    private bool _isExecutingCommand;
    private bool _disposed;

    public TsfRichEditBoxCoordinator(
        RichEditBox richEditBox,
        FfiResolvedTheme theme,
        FfiKeymapMode keymapMode,
        Action<string>? onWorkspaceCommand = null,
        Action<string>? onTextCommitted = null,
        Func<IntPtr>? hwndProvider = null,
        string? keymapOverridesJson = null,
        bool keymapOverridesLocallyApproved = true,
        Action<int, int>? onSelectionChanged = null)
    {
        _richEditBox = richEditBox ?? throw new ArgumentNullException(nameof(richEditBox));
        _theme = theme ?? throw new ArgumentNullException(nameof(theme));
        _onTextCommitted = onTextCommitted;
        _hwndProvider = hwndProvider;
        _onSelectionChanged = onSelectionChanged;

        _keymap = new TypicaKeymapController(
            keymapMode,
            new TsfImeCoordinator(new Win32TsfInputProfileSwitcher()),
            keymapOverridesJson,
            keymapOverridesLocallyApproved);
        _executor = new TypicaEditingCommandExecutor(onWorkspaceCommand);
        _buffer = new RichEditBoxTextBufferAdapter(_richEditBox);
        _markdownSession = new MarkdownEditorDocumentSession(string.Empty);

        _richEditBox.PreviewKeyDown += OnPreviewKeyDown;
        _richEditBox.TextChanging += OnTextChanging;
        _richEditBox.TextChanged += OnTextChanged;
        _richEditBox.SelectionChanged += OnSelectionChanged;
        _richEditBox.TextCompositionStarted += OnTextCompositionStarted;
        _richEditBox.TextCompositionChanged += OnTextCompositionChanged;
        _richEditBox.TextCompositionEnded += OnTextCompositionEnded;
    }

    public TypicaKeymapController Keymap => _keymap;

    public string CurrentText => _buffer.BufferText;

    public bool HasActivePreedit => _keymap.Ime.HasActivePreedit;

    public bool LivePreviewEnabled
    {
        get => _livePreviewEnabled;
        set
        {
            if (_livePreviewEnabled != value)
            {
                _livePreviewEnabled = value;
                ApplyDecorationsIfIdle();
            }
        }
    }

    public event Action? StateChanged;

    public void SetTheme(FfiResolvedTheme theme)
    {
        _theme = theme ?? throw new ArgumentNullException(nameof(theme));
        ApplyDecorationsIfIdle();
    }

    public void SetKeymapMode(FfiKeymapMode mode)
    {
        _keymap.SetMode(mode);
        StateChanged?.Invoke();
    }

    public void SetKeymapConfig(FfiKeymapMode mode, string? overridesJson, bool locallyApproved = false)
    {
        try
        {
            _keymap.ApplySyncedConfig(mode, overridesJson, locallyApproved);
        }
        catch
        {
            _keymap.SetMode(mode);
        }
        StateChanged?.Invoke();
    }

    public void SetDocumentText(string text)
    {
        var next = text ?? string.Empty;
        if (string.Equals(_buffer.BufferText, next, StringComparison.Ordinal))
        {
            return;
        }

        _isSyncingText = true;
        try
        {
            _richEditBox.Document.SetText(TextSetOptions.None, next);
            _markdownSession?.Reset(next);
            _executor.InvalidateYankSequence();
        }
        finally
        {
            _isSyncingText = false;
        }

        ApplyDecorationsIfIdle();
    }

    public void RevealSelection(int start, int length)
    {
        var text = CurrentText;
        var safeStart = Math.Clamp(start, 0, text.Length);
        var safeEnd = Math.Clamp(safeStart + Math.Max(0, length), safeStart, text.Length);
        _isSyncingText = true;
        try
        {
            _richEditBox.Document.Selection.SetRange(safeStart, safeEnd);
            _richEditBox.Document.Selection.ScrollIntoView(PointOptions.Start);
        }
        finally
        {
            _isSyncingText = false;
        }
        ApplyDecorationsIfIdle();
    }

    private void OnTextCompositionStarted(RichEditBox sender, TextCompositionStartedEventArgs args)
    {
        _executor.InvalidateYankSequence();
        _keymap.Ime.OnPreeditStart();
        _keymap.Ime.OnPreeditChanged(string.Empty, args.StartIndex, args.Length);
        StateChanged?.Invoke();
    }

    private void OnTextCompositionChanged(RichEditBox sender, TextCompositionChangedEventArgs args)
    {
        var docText = _buffer.BufferText;
        var start = Math.Clamp(args.StartIndex, 0, docText.Length);
        var len = Math.Clamp(args.Length, 0, docText.Length - start);
        var preeditSlice = len > 0 ? docText.Substring(start, len) : string.Empty;
        _keymap.Ime.OnPreeditChanged(preeditSlice, start, len);
        StateChanged?.Invoke();
    }

    private void OnTextCompositionEnded(RichEditBox sender, TextCompositionEndedEventArgs args)
    {
        var docText = _buffer.BufferText;
        var start = Math.Clamp(args.StartIndex, 0, docText.Length);
        var len = Math.Clamp(args.Length, 0, docText.Length - start);
        var committed = len > 0 ? docText.Substring(start, len) : string.Empty;

        var outcome = string.IsNullOrEmpty(committed)
            ? _keymap.OnImePreeditEnd()
            : _keymap.OnImeCommit(committed);

        _isExecutingCommand = true;
        try
        {
            _executor.ExecuteAll(outcome.Invocations, _buffer, _keymap.Mode, FfiVimMode.Insert, outcome.VimMode);
        }
        finally
        {
            _isExecutingCommand = false;
        }

        _executor.InvalidateYankSequence();
        SyncCommittedText();
        ApplyDecorationsIfIdle();
        StateChanged?.Invoke();
    }

    private void OnPreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (_isSyncingText || _isApplyingFormatting)
        {
            return;
        }

        if (IsModifierOrLockKey(e.Key))
        {
            return;
        }

        var ctrl = IsDown(VirtualKey.Control);
        var alt = IsDown(VirtualKey.Menu);
        var shift = IsDown(VirtualKey.Shift);
        var meta = IsDown(VirtualKey.LeftWindows) || IsDown(VirtualKey.RightWindows);

        var keyInput = TranslateVirtualKey(e.Key, ctrl, alt, shift, meta);
        if (keyInput is null)
        {
            if (ShouldBlockUnmappedKeyInVimNonInsert(e.Key, ctrl, alt, meta))
            {
                _executor.InvalidateYankSequence();
                e.Handled = true;
            }
            return;
        }

        KeyDispatchOutcome outcome;
        _isExecutingCommand = true;
        try
        {
            outcome = _executor.HandleKey(keyInput, _keymap, _buffer);
        }
        finally
        {
            _isExecutingCommand = false;
        }

        foreach (var act in outcome.ImeActions)
        {
            if (act.Kind == TsfImeActionKind.FlushImPreedit && _hwndProvider is not null)
            {
                Win32TsfInputProfileSwitcher.FlushWindowComposition(_hwndProvider());
            }
        }

        if (outcome.Consumed && !outcome.ForwardToIme)
        {
            e.Handled = true;
        }

        StateChanged?.Invoke();
    }

    private void OnTextChanging(RichEditBox sender, RichEditBoxTextChangingEventArgs args)
    {
        if (!args.IsContentChanging || _isSyncingText || _isApplyingFormatting)
        {
            return;
        }

        if (!_isExecutingCommand)
        {
            _executor.InvalidateYankSequence();
        }

        if (_keymap.Ime.HasActivePreedit)
        {
            return;
        }

        SyncCommittedText();
    }

    private void OnTextChanged(object sender, Microsoft.UI.Xaml.RoutedEventArgs e)
    {
        if (_isSyncingText || _isApplyingFormatting || _keymap.Ime.HasActivePreedit)
        {
            return;
        }
        ApplyDecorationsIfIdle();
    }

    private void OnSelectionChanged(object sender, Microsoft.UI.Xaml.RoutedEventArgs e)
    {
        if (_isSyncingText || _isApplyingFormatting || _keymap.Ime.HasActivePreedit)
        {
            return;
        }

        if (!_isExecutingCommand)
        {
            _executor.InvalidateYankSequence();
        }

        var sel = _buffer.SelectedUtf16Range;
        _onSelectionChanged?.Invoke(sel.Start, sel.Length);

        ApplyDecorationsIfIdle();
    }

    private void SyncCommittedText()
    {
        var current = _buffer.BufferText;
        _markdownSession?.Reset(current);
        _onTextCommitted?.Invoke(current);
    }

    private void ApplyDecorationsIfIdle()
    {
        if (_keymap.Ime.HasActivePreedit || _markdownSession is null)
        {
            return;
        }

        var source = _buffer.BufferText;
        if (string.IsNullOrEmpty(source))
        {
            return;
        }

        if (!_livePreviewEnabled)
        {
            _isApplyingFormatting = true;
            try
            {
                var doc = _richEditBox.Document;
                var fullRange = doc.GetRange(0, source.Length);
                var sourceFmt = fullRange.CharacterFormat;
                sourceFmt.Name = Typica.Core.Theme.CustomThemeDraft.ResolveWindowsFontFamilyName(_theme.Typography.MonoFont, "Cascadia Mono");
                sourceFmt.Size = (float)_theme.Typography.FontSize;
                sourceFmt.Bold = FormatEffect.Off;
                sourceFmt.Italic = FormatEffect.Off;
                sourceFmt.Strikethrough = FormatEffect.Off;
                sourceFmt.Underline = UnderlineType.None;
                sourceFmt.ForegroundColor = ParseHexColor(_theme.Tokens.FgPrimary);
                sourceFmt.BackgroundColor = ParseHexColor(_theme.Tokens.BgPrimary);
                sourceFmt.Spacing = 0f;
                fullRange.CharacterFormat = sourceFmt;
            }
            finally
            {
                _isApplyingFormatting = false;
            }
            return;
        }

        var sel = _buffer.SelectedUtf16Range;
        var plan = MarkdownLivePreviewPlanner.Build(
            source,
            _markdownSession.Document,
            sel.Start,
            sel.End,
            activePreeditUtf16Range: null,
            _theme);

        if (plan.SuspendedForPreedit || plan.SkippedDueToSize)
        {
            return;
        }

        _isApplyingFormatting = true;
        try
        {
            var doc = _richEditBox.Document;
            var fullRange = doc.GetRange(0, source.Length);
            var baseFmt = fullRange.CharacterFormat;
            baseFmt.Name = _theme.Typography.ProseFont.Split(',')[0].Trim();
            baseFmt.Size = (float)_theme.Typography.FontSize;
            baseFmt.Bold = FormatEffect.Off;
            baseFmt.Italic = FormatEffect.Off;
            baseFmt.Strikethrough = FormatEffect.Off;
            baseFmt.Underline = UnderlineType.None;
            baseFmt.ForegroundColor = ParseHexColor(_theme.Tokens.FgPrimary);
            baseFmt.BackgroundColor = ParseHexColor(_theme.Tokens.BgPrimary);
            baseFmt.Spacing = (float)_theme.Typography.LetterSpacing;
            fullRange.CharacterFormat = baseFmt;

            var monoFamily = _theme.Typography.MonoFont.Split(',')[0].Trim();
            var headingColor = ParseHexColor(_theme.Syntax.Heading);
            var linkColor = ParseHexColor(_theme.Syntax.Link);
            var codeColor = ParseHexColor(_theme.Syntax.Code);
            var codeBgColor = ParseHexColor(_theme.Syntax.CodeBg);
            var quoteColor = ParseHexColor(_theme.Syntax.Blockquote);
            var mutedSyntax = ParseHexColor(_theme.Tokens.FgMuted, alpha: 90);
            var revealedSyntax = ParseHexColor(_theme.Tokens.FgSecondary);
            var baseSize = (float)_theme.Typography.FontSize;

            foreach (var run in plan.Runs)
            {
                var range = doc.GetRange(run.Utf16Start, run.Utf16Start + run.Utf16Length);
                var fmt = range.CharacterFormat;
                switch (run.Role)
                {
                    case MarkdownDecorationRole.Heading:
                    {
                        var scale = (run.HeadingLevel ?? 1) switch
                        {
                            1 => 1.65f,
                            2 => 1.40f,
                            3 => 1.22f,
                            _ => 1.08f
                        };
                        fmt.Size = baseSize * scale;
                        fmt.Bold = FormatEffect.On;
                        fmt.ForegroundColor = headingColor;
                        break;
                    }
                    case MarkdownDecorationRole.Bold:
                        fmt.Bold = FormatEffect.On;
                        break;
                    case MarkdownDecorationRole.Italic:
                        fmt.Italic = FormatEffect.On;
                        break;
                    case MarkdownDecorationRole.StrongEmphasis:
                        fmt.Bold = FormatEffect.On;
                        fmt.Italic = FormatEffect.On;
                        break;
                    case MarkdownDecorationRole.Strikethrough:
                        fmt.Strikethrough = FormatEffect.On;
                        fmt.ForegroundColor = ParseHexColor(_theme.Tokens.FgMuted);
                        break;
                    case MarkdownDecorationRole.InlineCode:
                    case MarkdownDecorationRole.CodeBlock:
                    case MarkdownDecorationRole.CodeBody:
                        fmt.Name = monoFamily;
                        fmt.ForegroundColor = codeColor;
                        fmt.BackgroundColor = codeBgColor;
                        break;
                    case MarkdownDecorationRole.Link:
                    case MarkdownDecorationRole.WikiLink:
                    case MarkdownDecorationRole.Embed:
                    case MarkdownDecorationRole.TypicaUri:
                    case MarkdownDecorationRole.Autolink:
                        fmt.ForegroundColor = linkColor;
                        fmt.Underline = UnderlineType.Single;
                        break;
                    case MarkdownDecorationRole.Blockquote:
                    case MarkdownDecorationRole.Callout:
                        fmt.ForegroundColor = quoteColor;
                        break;
                    case MarkdownDecorationRole.SyntaxMuted:
                        fmt.ForegroundColor = mutedSyntax;
                        break;
                    case MarkdownDecorationRole.SyntaxRevealed:
                        fmt.ForegroundColor = revealedSyntax;
                        break;
                    case MarkdownDecorationRole.CjkLatinSpacing:
                        fmt.Spacing = (float)(_theme.Typography.LetterSpacing + Math.Max(1.5, _theme.Typography.FontSize * 0.16));
                        break;
                }
                range.CharacterFormat = fmt;
            }
        }
        finally
        {
            _isApplyingFormatting = false;
        }
    }

    private bool ShouldBlockUnmappedKeyInVimNonInsert(VirtualKey key, bool ctrl, bool alt, bool meta)
    {
        if (_keymap.Mode != FfiKeymapMode.Vim ||
            _keymap.VimMode == FfiVimMode.Insert ||
            _keymap.Ime.HasActivePreedit ||
            ctrl || alt || meta)
        {
            return false;
        }

        var vk = (int)key;
        return (vk >= 186 && vk <= 226) || vk == 229 || vk == 231;
    }

    private static bool IsModifierOrLockKey(VirtualKey key) => key is
        VirtualKey.Shift or VirtualKey.LeftShift or VirtualKey.RightShift or
        VirtualKey.Control or VirtualKey.LeftControl or VirtualKey.RightControl or
        VirtualKey.Menu or VirtualKey.LeftMenu or VirtualKey.RightMenu or
        VirtualKey.LeftWindows or VirtualKey.RightWindows or
        VirtualKey.CapitalLock or VirtualKey.NumberKeyLock or VirtualKey.Scroll;

    private static KeyInputEvent? TranslateVirtualKey(VirtualKey key, bool ctrl, bool alt, bool shift, bool meta)
    {
        var name = key switch
        {
            VirtualKey.Escape => "escape",
            VirtualKey.Enter => "enter",
            VirtualKey.Tab => "tab",
            VirtualKey.Back => "backspace",
            VirtualKey.Delete => "delete",
            VirtualKey.Space => "space",
            VirtualKey.Up => "up",
            VirtualKey.Down => "down",
            VirtualKey.Left => "left",
            VirtualKey.Right => "right",
            VirtualKey.Home => "home",
            VirtualKey.End => "end",
            VirtualKey.PageUp => "pageup",
            VirtualKey.PageDown => "pagedown",
            >= VirtualKey.F1 and <= VirtualKey.F12 => $"f{(int)key - (int)VirtualKey.F1 + 1}",
            >= VirtualKey.A and <= VirtualKey.Z => ((char)((shift ? 'A' : 'a') + ((int)key - (int)VirtualKey.A))).ToString(),
            VirtualKey.Number0 => shift ? ")" : "0",
            VirtualKey.Number1 => shift ? "!" : "1",
            VirtualKey.Number2 => shift ? "@" : "2",
            VirtualKey.Number3 => shift ? "#" : "3",
            VirtualKey.Number4 => shift ? "$" : "4",
            VirtualKey.Number5 => shift ? "%" : "5",
            VirtualKey.Number6 => shift ? "^" : "6",
            VirtualKey.Number7 => shift ? "&" : "7",
            VirtualKey.Number8 => shift ? "*" : "8",
            VirtualKey.Number9 => shift ? "(" : "9",
            >= VirtualKey.NumberPad0 and <= VirtualKey.NumberPad9 => ((char)('0' + ((int)key - (int)VirtualKey.NumberPad0))).ToString(),
            VirtualKey.Add => "+",
            VirtualKey.Subtract => "-",
            VirtualKey.Multiply => "*",
            VirtualKey.Divide => "/",
            VirtualKey.Decimal => ".",
            (VirtualKey)186 => shift ? ":" : ";",
            (VirtualKey)187 => shift ? "+" : "=",
            (VirtualKey)188 => shift ? "<" : ",",
            (VirtualKey)189 => shift ? "_" : "-",
            (VirtualKey)190 => shift ? ">" : ".",
            (VirtualKey)191 => shift ? "?" : "/",
            (VirtualKey)192 => shift ? "~" : "`",
            (VirtualKey)219 => shift ? "{" : "[",
            (VirtualKey)220 => shift ? "|" : "\\",
            (VirtualKey)221 => shift ? "}" : "]",
            (VirtualKey)222 => shift ? "\"" : "'",
            (VirtualKey)226 => shift ? ">" : "<",
            _ => null
        };

        return name is null ? null : new KeyInputEvent(name, ctrl, alt, shift, meta);
    }

    private static bool IsDown(VirtualKey key) =>
        (InputKeyboardSource.GetKeyStateForCurrentThread(key) & CoreVirtualKeyStates.Down) == CoreVirtualKeyStates.Down;

    private static Color ParseHexColor(string hex, byte alpha = 255)
    {
        var clean = (hex ?? string.Empty).Trim().TrimStart('#');
        if (clean.Length == 6 &&
            byte.TryParse(clean[0..2], System.Globalization.NumberStyles.HexNumber, null, out var r) &&
            byte.TryParse(clean[2..4], System.Globalization.NumberStyles.HexNumber, null, out var g) &&
            byte.TryParse(clean[4..6], System.Globalization.NumberStyles.HexNumber, null, out var b))
        {
            return Color.FromArgb(alpha, r, g, b);
        }
        return Color.FromArgb(alpha, 30, 30, 30);
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }
        _disposed = true;
        _richEditBox.PreviewKeyDown -= OnPreviewKeyDown;
        _richEditBox.TextChanging -= OnTextChanging;
        _richEditBox.TextChanged -= OnTextChanged;
        _richEditBox.SelectionChanged -= OnSelectionChanged;
        _richEditBox.TextCompositionStarted -= OnTextCompositionStarted;
        _richEditBox.TextCompositionChanged -= OnTextCompositionChanged;
        _richEditBox.TextCompositionEnded -= OnTextCompositionEnded;
        _markdownSession?.Dispose();
        _buffer.Dispose();
        _keymap.Dispose();
    }
}

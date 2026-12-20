using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Typica.Core;
using Typica.Core.Ffi;
using Typica.Core.Viewers;
using Windows.System;

namespace Typica.App.Viewers;

public sealed class PlaintextViewerControl : UserControl, ITypicaItemViewerControl
{
    private readonly PlaintextViewerModel _model = new();
    private readonly TextBlock _metaLabel = new();
    private readonly TextBox _editor = new() { AcceptsReturn = true, TextWrapping = TextWrapping.NoWrap };
    private Action<string>? _onDraftChanged;
    private Action<int, int>? _onSelectionChanged;
    private bool _syncing;

    public PlaintextViewerControl()
    {
        _editor.TextChanged += (_, _) =>
        {
            if (!_syncing)
            {
                _onDraftChanged?.Invoke(_editor.Text);
            }
        };
        _editor.SelectionChanged += (_, _) =>
        {
            if (!_syncing)
            {
                _onSelectionChanged?.Invoke(_editor.SelectionStart, _editor.SelectionLength);
            }
        };

        var root = new Grid { RowSpacing = 6 };
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        Grid.SetRow(_metaLabel, 0);
        Grid.SetRow(_editor, 1);
        root.Children.Add(_metaLabel);
        root.Children.Add(_editor);
        Content = root;
    }

    public void BindItem(FfiItemDetail detail, string draftContent, TypicaWorkspaceBridge bridge, Action<string>? onDraftChanged)
    {
        _onDraftChanged = onDraftChanged;
        _syncing = true;
        try
        {
            _model.Load(draftContent, detail.Item.MimeType);
            _metaLabel.Text = $"{_model.LanguageLabel} · {_model.LineCount} lines · {_model.CharacterCount} chars";
            if (!string.Equals(_editor.Text, draftContent, StringComparison.Ordinal))
            {
                _editor.Text = draftContent;
            }
        }
        finally
        {
            _syncing = false;
        }
    }

    public void ConfigureEditorHost(
        FfiResolvedTheme? theme,
        Action<string>? onWorkspaceCommand,
        Func<IntPtr>? hwndProvider,
        FfiKeymapMode keymapMode = FfiKeymapMode.Default,
        string? keymapOverridesJson = null,
        bool keymapOverridesLocallyApproved = true,
        EditorPresentationMode presentationMode = EditorPresentationMode.LivePreview,
        Action<EditorPresentationMode>? onPresentationModeChanged = null,
        Action<int, int>? onSelectionChanged = null)
    {
        _onSelectionChanged = onSelectionChanged;
    }

    public void RevealSelection(int start, int length)
    {
        var text = _editor.Text ?? string.Empty;
        var safeStart = Math.Clamp(start, 0, text.Length);
        var safeLength = Math.Clamp(length, 0, text.Length - safeStart);
        _syncing = true;
        try
        {
            _editor.Select(safeStart, safeLength);
        }
        finally
        {
            _syncing = false;
        }
    }

    public bool FocusEditor() => _editor.Focus(FocusState.Programmatic);
}

public sealed class LinkViewerControl : UserControl, ITypicaItemViewerControl
{
    private readonly LinkViewerModel _model = new();
    private readonly ViewerDraftSyncCoordinator _sync = new();
    private readonly TextBlock _urlLabel = new() { IsTextSelectionEnabled = true };
    private readonly TextBlock _siteLabel = new();
    private readonly TextBox _notesBox = new() { AcceptsReturn = true, TextWrapping = TextWrapping.Wrap, Height = 120 };
    private readonly TextBox _snapshotPreviewBox = new() { IsReadOnly = true, AcceptsReturn = true, TextWrapping = TextWrapping.Wrap };
    private readonly Button _openButton = new() { Content = "Open Link" };
    private Action<string>? _onDraftChanged;
    private bool _syncing;

    public LinkViewerControl()
    {
        _openButton.Click += async (_, _) =>
        {
            if (_model.OpenableUrl is { } uri)
            {
                await Launcher.LaunchUriAsync(uri);
            }
        };

        _notesBox.TextChanged += (_, _) =>
        {
            if (_syncing)
            {
                return;
            }
            _model.SetNotes(_notesBox.Text);
            var serialized = _model.SerializedContentInline();
            _onDraftChanged?.Invoke(serialized);
        };

        var stack = new StackPanel { Spacing = 8, Padding = new Thickness(8) };
        stack.Children.Add(_siteLabel);
        stack.Children.Add(_urlLabel);
        stack.Children.Add(_openButton);
        stack.Children.Add(new TextBlock { Text = "Notes" });
        stack.Children.Add(_notesBox);
        stack.Children.Add(new TextBlock { Text = "Reader Snapshot" });
        stack.Children.Add(_snapshotPreviewBox);
        Content = new ScrollViewer { Content = stack };
    }

    public void BindItem(FfiItemDetail detail, string draftContent, TypicaWorkspaceBridge bridge, Action<string>? onDraftChanged)
    {
        _onDraftChanged = onDraftChanged;
        if (!_sync.ShouldReloadForSourceTextChange(draftContent))
        {
            return;
        }

        _syncing = true;
        try
        {
            _model.Load(draftContent, detail.Tags.Select(t => t.Name));
            _sync.RecordLoadedBaseline(_model.SerializedContentInline());
            _siteLabel.Text = string.IsNullOrEmpty(_model.SiteName) ? "Web Link" : _model.SiteName;
            _urlLabel.Text = _model.Url;
            _openButton.IsEnabled = _model.OpenableUrl is not null;
            _notesBox.Text = _model.Notes;
            _snapshotPreviewBox.Text = _model.SnapshotPlainPreview();
        }
        finally
        {
            _syncing = false;
        }
    }
}

public sealed class HtmlViewerControl : UserControl, ITypicaItemViewerControl
{
    private readonly HtmlViewerModel _model = new();
    private readonly WebView2 _webView = new();
    private readonly TextBox _sourceBox = new() { AcceptsReturn = true, TextWrapping = TextWrapping.Wrap };
    private readonly ToggleSwitch _jsToggle = new() { Header = "Enable Scripts", IsOn = false };
    private readonly ComboBox _modeCombo = new();
    private Action<string>? _onDraftChanged;
    private Action<int, int>? _onSelectionChanged;
    private bool _syncing;
    private bool _webViewReady;

    public HtmlViewerControl()
    {
        _modeCombo.Items.Add("Preview");
        _modeCombo.Items.Add("Source");
        _modeCombo.Items.Add("Split");
        _modeCombo.SelectedIndex = 0;

        _modeCombo.SelectionChanged += (_, _) => ApplyModeVisibility();
        _jsToggle.Toggled += async (_, _) =>
        {
            _model.JavaScriptEnabled = _jsToggle.IsOn;
            await ReloadWebViewAsync();
        };

        _sourceBox.TextChanged += async (_, _) =>
        {
            if (_syncing)
            {
                return;
            }
            _model.Load(_sourceBox.Text);
            _onDraftChanged?.Invoke(_sourceBox.Text);
            await ReloadWebViewAsync();
        };
        _sourceBox.SelectionChanged += (_, _) =>
        {
            if (!_syncing)
            {
                _onSelectionChanged?.Invoke(_sourceBox.SelectionStart, _sourceBox.SelectionLength);
            }
        };

        var header = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 12 };
        header.Children.Add(_modeCombo);
        header.Children.Add(_jsToggle);

        var body = new Grid { ColumnSpacing = 8 };
        body.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        body.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        Grid.SetColumn(_sourceBox, 0);
        Grid.SetColumn(_webView, 1);
        body.Children.Add(_sourceBox);
        body.Children.Add(_webView);

        var root = new Grid { RowSpacing = 8 };
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        Grid.SetRow(header, 0);
        Grid.SetRow(body, 1);
        root.Children.Add(header);
        root.Children.Add(body);
        Content = root;
        ApplyModeVisibility();
    }

    public async void BindItem(FfiItemDetail detail, string draftContent, TypicaWorkspaceBridge bridge, Action<string>? onDraftChanged)
    {
        _onDraftChanged = onDraftChanged;
        _syncing = true;
        try
        {
            _sourceBox.Text = draftContent;
            _model.Load(draftContent);
        }
        finally
        {
            _syncing = false;
        }
        await ReloadWebViewAsync();
    }

    private async Task ReloadWebViewAsync()
    {
        try
        {
            if (!_webViewReady)
            {
                await _webView.EnsureCoreWebView2Async();
                _webView.CoreWebView2.NavigationStarting += (_, args) =>
                {
                    if (Uri.TryCreate(args.Uri, UriKind.Absolute, out var uri))
                    {
                        args.Cancel = !_model.ShouldAllowNavigation(uri, args.IsUserInitiated);
                    }
                    else
                    {
                        args.Cancel = true;
                    }
                };
                _webViewReady = true;
            }

            _webView.CoreWebView2.Settings.IsScriptEnabled = _model.JavaScriptEnabled;
            _webView.CoreWebView2.Settings.AreDefaultContextMenusEnabled = false;
            _webView.NavigateToString(_model.BuildSandboxedDocument(_sourceBox.Text));
        }
        catch
        {
        }
    }

    private void ApplyModeVisibility()
    {
        var idx = _modeCombo.SelectedIndex;
        _sourceBox.Visibility = idx == 0 ? Visibility.Collapsed : Visibility.Visible;
        _webView.Visibility = idx == 1 ? Visibility.Collapsed : Visibility.Visible;
    }

    public void ConfigureEditorHost(
        FfiResolvedTheme? theme,
        Action<string>? onWorkspaceCommand,
        Func<IntPtr>? hwndProvider,
        FfiKeymapMode keymapMode = FfiKeymapMode.Default,
        string? keymapOverridesJson = null,
        bool keymapOverridesLocallyApproved = true,
        EditorPresentationMode presentationMode = EditorPresentationMode.LivePreview,
        Action<EditorPresentationMode>? onPresentationModeChanged = null,
        Action<int, int>? onSelectionChanged = null)
    {
        _onSelectionChanged = onSelectionChanged;
    }

    public void RevealSelection(int start, int length)
    {
        if (_modeCombo.SelectedIndex == 0)
        {
            _modeCombo.SelectedIndex = 2;
        }
        var text = _sourceBox.Text ?? string.Empty;
        var safeStart = Math.Clamp(start, 0, text.Length);
        var safeLength = Math.Clamp(length, 0, text.Length - safeStart);
        _syncing = true;
        try
        {
            _sourceBox.Select(safeStart, safeLength);
        }
        finally
        {
            _syncing = false;
        }
    }

    public void RestoreSelection(int start, int length)
    {
        if (_modeCombo.SelectedIndex == 0 && start == 0 && length == 0)
        {
            return;
        }
        RevealSelection(start, length);
    }

    public bool FocusEditor()
    {
        if (_modeCombo.SelectedIndex == 0)
        {
            _modeCombo.SelectedIndex = 2;
        }
        return _sourceBox.Focus(FocusState.Programmatic);
    }
}

public sealed class JsonViewerControl : UserControl, ITypicaItemViewerControl
{
    private readonly JsonTreeModel _model = new();
    private readonly TreeView _treeView = new();
    private readonly TextBox _sourceBox = new() { AcceptsReturn = true, TextWrapping = TextWrapping.NoWrap };
    private readonly TextBox _jsonPathBox = new() { PlaceholderText = "JSONPath (e.g. $.items[0])", Text = "$" };
    private readonly TextBlock _resultLabel = new() { TextWrapping = TextWrapping.Wrap };
    private Action<string>? _onDraftChanged;
    private Action<int, int>? _onSelectionChanged;
    private bool _syncing;

    public JsonViewerControl()
    {
        var formatBtn = new Button { Content = "Format" };
        formatBtn.Click += (_, _) =>
        {
            if (_model.FormatSource(_sourceBox.Text, pretty: true) is { } formatted)
            {
                _sourceBox.Text = formatted;
                _onDraftChanged?.Invoke(formatted);
            }
        };

        var queryBtn = new Button { Content = "Run JSONPath" };
        queryBtn.Click += (_, _) =>
        {
            _model.JsonPathQuery = _jsonPathBox.Text;
            _model.EvaluateQuery(_sourceBox.Text);
            _resultLabel.Text = _model.JsonPathError ?? _model.JsonPathResult;
        };

        _sourceBox.TextChanged += (_, _) =>
        {
            if (_syncing)
            {
                return;
            }
            _model.Load(_sourceBox.Text);
            RebuildTree();
            _onDraftChanged?.Invoke(_sourceBox.Text);
        };
        _sourceBox.SelectionChanged += (_, _) =>
        {
            if (!_syncing)
            {
                _onSelectionChanged?.Invoke(_sourceBox.SelectionStart, _sourceBox.SelectionLength);
            }
        };

        var toolbar = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        toolbar.Children.Add(formatBtn);
        toolbar.Children.Add(_jsonPathBox);
        toolbar.Children.Add(queryBtn);

        var split = new Grid { ColumnSpacing = 8 };
        split.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        split.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        Grid.SetColumn(_sourceBox, 0);
        Grid.SetColumn(_treeView, 1);
        split.Children.Add(_sourceBox);
        split.Children.Add(_treeView);

        var root = new Grid { RowSpacing = 8 };
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        Grid.SetRow(toolbar, 0);
        Grid.SetRow(_resultLabel, 1);
        Grid.SetRow(split, 2);
        root.Children.Add(toolbar);
        root.Children.Add(_resultLabel);
        root.Children.Add(split);
        Content = root;
    }

    public void BindItem(FfiItemDetail detail, string draftContent, TypicaWorkspaceBridge bridge, Action<string>? onDraftChanged)
    {
        _onDraftChanged = onDraftChanged;
        _syncing = true;
        try
        {
            _sourceBox.Text = draftContent;
            _model.Load(draftContent);
            RebuildTree();
            _resultLabel.Text = _model.ValidationError ?? _model.JsonPathResult;
        }
        finally
        {
            _syncing = false;
        }
    }

    private void RebuildTree()
    {
        _treeView.RootNodes.Clear();
        foreach (var root in _model.Roots)
        {
            _treeView.RootNodes.Add(BuildWinUiNode(root));
        }
    }

    private TreeViewNode BuildWinUiNode(JsonTreeNode node)
    {
        var winNode = new TreeViewNode
        {
            Content = $"{node.Key}: {node.Summary}",
            IsExpanded = _model.ExpandedIds.Contains(node.Id)
        };
        foreach (var child in node.Children)
        {
            winNode.Children.Add(BuildWinUiNode(child));
        }
        return winNode;
    }

    public void ConfigureEditorHost(
        FfiResolvedTheme? theme,
        Action<string>? onWorkspaceCommand,
        Func<IntPtr>? hwndProvider,
        FfiKeymapMode keymapMode = FfiKeymapMode.Default,
        string? keymapOverridesJson = null,
        bool keymapOverridesLocallyApproved = true,
        EditorPresentationMode presentationMode = EditorPresentationMode.LivePreview,
        Action<EditorPresentationMode>? onPresentationModeChanged = null,
        Action<int, int>? onSelectionChanged = null)
    {
        _onSelectionChanged = onSelectionChanged;
    }

    public void RevealSelection(int start, int length)
    {
        var text = _sourceBox.Text ?? string.Empty;
        var safeStart = Math.Clamp(start, 0, text.Length);
        var safeLength = Math.Clamp(length, 0, text.Length - safeStart);
        _syncing = true;
        try
        {
            _sourceBox.Select(safeStart, safeLength);
        }
        finally
        {
            _syncing = false;
        }
    }

    public bool FocusEditor() => _sourceBox.Focus(FocusState.Programmatic);
}

public sealed class JsonlViewerControl : UserControl, ITypicaItemViewerControl
{
    private readonly JsonlTableModel _model = new(pageSize: 50);
    private readonly ComboBox _modeCombo = new();
    private readonly TextBox _sourceBox = new() { AcceptsReturn = true, TextWrapping = TextWrapping.NoWrap };
    private readonly TextBox _filterFieldBox = new() { PlaceholderText = "Field", MinWidth = 100 };
    private readonly TextBox _filterValueBox = new() { PlaceholderText = "Value", MinWidth = 120 };
    private readonly TextBlock _pageLabel = new() { VerticalAlignment = VerticalAlignment.Center };
    private readonly ListView _rowsList = new();
    private readonly Button _prevBtn = new() { Content = "Prev" };
    private readonly Button _nextBtn = new() { Content = "Next" };
    private readonly ColumnDefinition _sourceColumn = new() { Width = new GridLength(0) };
    private readonly ColumnDefinition _tableColumn = new() { Width = new GridLength(1, GridUnitType.Star) };
    private Action<string>? _onDraftChanged;
    private Action<int, int>? _onSelectionChanged;
    private bool _syncing;
    private bool _isFileBacked;

    public JsonlViewerControl()
    {
        _modeCombo.Items.Add("Table");
        _modeCombo.Items.Add("Source");
        _modeCombo.Items.Add("Split");
        _modeCombo.SelectedIndex = 0;

        _modeCombo.SelectionChanged += (_, _) =>
        {
            _model.Mode = _modeCombo.SelectedIndex switch
            {
                1 => JsonlViewerMode.Source,
                2 => JsonlViewerMode.Split,
                _ => JsonlViewerMode.Table
            };
            ApplyModeVisibility();
        };

        _sourceBox.TextChanged += (_, _) =>
        {
            if (_syncing || _isFileBacked)
            {
                return;
            }
            var normalized = JsonlTableModel.NormalizeLineEndings(_sourceBox.Text);
            _model.LoadInline(normalized);
            RefreshRows();
            _onDraftChanged?.Invoke(normalized);
        };
        _sourceBox.SelectionChanged += (_, _) =>
        {
            if (!_syncing && !_isFileBacked)
            {
                var mapped = _model.MapViewerRangeToDraft(
                    _sourceBox.Text,
                    _sourceBox.SelectionStart,
                    _sourceBox.SelectionLength);
                _onSelectionChanged?.Invoke(mapped.Start, mapped.Length);
            }
        };
        _rowsList.SelectionChanged += (_, _) =>
        {
            if (_syncing || _isFileBacked)
            {
                return;
            }
            if (_rowsList.SelectedIndex >= 0
                && _rowsList.SelectedIndex < _model.Rows.Count
                && _model.TryGetSourceRangeForRow(_model.Rows[_rowsList.SelectedIndex].RowIndex, out var range))
            {
                var rawText = _sourceBox.Text ?? string.Empty;
                var rawRange = JsonlTableModel.MapLfRangeToRaw(rawText, range.Start, 0);
                _syncing = true;
                try
                {
                    _sourceBox.Select(rawRange.Start, 0);
                }
                finally
                {
                    _syncing = false;
                }
                var draftRange = _model.MapViewerRangeToDraft(rawText, rawRange.Start, 0);
                _onSelectionChanged?.Invoke(draftRange.Start, draftRange.Length);
            }
        };

        var applyBtn = new Button { Content = "Filter" };
        applyBtn.Click += (_, _) =>
        {
            _model.ApplyFilter(_filterFieldBox.Text, JsonlFilterOperator.Eq, _filterValueBox.Text);
            RefreshRows();
        };

        var clearBtn = new Button { Content = "Clear" };
        clearBtn.Click += (_, _) =>
        {
            _filterFieldBox.Text = string.Empty;
            _filterValueBox.Text = string.Empty;
            _model.ClearFilter();
            RefreshRows();
        };

        _prevBtn.Click += (_, _) =>
        {
            _model.PreviousPage();
            RefreshRows();
        };

        _nextBtn.Click += (_, _) =>
        {
            _model.NextPage();
            RefreshRows();
        };

        var bar = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        bar.Children.Add(_modeCombo);
        bar.Children.Add(_filterFieldBox);
        bar.Children.Add(_filterValueBox);
        bar.Children.Add(applyBtn);
        bar.Children.Add(clearBtn);
        bar.Children.Add(_prevBtn);
        bar.Children.Add(_nextBtn);
        bar.Children.Add(_pageLabel);

        var body = new Grid { ColumnSpacing = 8 };
        body.ColumnDefinitions.Add(_sourceColumn);
        body.ColumnDefinitions.Add(_tableColumn);
        Grid.SetColumn(_sourceBox, 0);
        Grid.SetColumn(_rowsList, 1);
        body.Children.Add(_sourceBox);
        body.Children.Add(_rowsList);

        var root = new Grid { RowSpacing = 8 };
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        Grid.SetRow(bar, 0);
        Grid.SetRow(body, 1);
        root.Children.Add(bar);
        root.Children.Add(body);
        Content = root;
        ApplyModeVisibility();
    }

    public void BindItem(FfiItemDetail detail, string draftContent, TypicaWorkspaceBridge bridge, Action<string>? onDraftChanged)
    {
        _onDraftChanged = onDraftChanged;
        _isFileBacked = !string.IsNullOrEmpty(detail.Item.BlobSha256);
        _syncing = true;
        try
        {
            _sourceBox.IsReadOnly = _isFileBacked;
            _modeCombo.IsEnabled = !_isFileBacked;
            if (_isFileBacked && _modeCombo.SelectedIndex != 0)
            {
                _modeCombo.SelectedIndex = 0;
            }
            var normalizedDraft = JsonlTableModel.NormalizeLineEndings(draftContent);
            var normalizedSource = JsonlTableModel.NormalizeLineEndings(_sourceBox.Text);
            if (!string.Equals(normalizedSource, normalizedDraft, StringComparison.Ordinal))
            {
                _sourceBox.Text = normalizedDraft;
            }
            _model.LoadInline(draftContent);
            RefreshRows();
        }
        finally
        {
            _syncing = false;
        }
    }

    public void ConfigureEditorHost(
        FfiResolvedTheme? theme,
        Action<string>? onWorkspaceCommand,
        Func<IntPtr>? hwndProvider,
        FfiKeymapMode keymapMode = FfiKeymapMode.Default,
        string? keymapOverridesJson = null,
        bool keymapOverridesLocallyApproved = true,
        EditorPresentationMode presentationMode = EditorPresentationMode.LivePreview,
        Action<EditorPresentationMode>? onPresentationModeChanged = null,
        Action<int, int>? onSelectionChanged = null)
    {
        _onSelectionChanged = onSelectionChanged;
    }

    public void RevealSelection(int start, int length)
    {
        if (_isFileBacked)
        {
            return;
        }
        if (_modeCombo.SelectedIndex == 0)
        {
            _modeCombo.SelectedIndex = 2;
        }
        var rawText = _sourceBox.Text ?? string.Empty;
        var rawRange = _model.MapDraftRangeToViewer(rawText, start, length);
        var matchedRow = _model.RevealDraftRange(start, length);
        _syncing = true;
        try
        {
            if (matchedRow is not null)
            {
                RefreshRows();
                for (var i = 0; i < _model.Rows.Count; i++)
                {
                    if (_model.Rows[i].RowIndex == matchedRow.RowIndex)
                    {
                        _rowsList.SelectedIndex = i;
                        if (_rowsList.SelectedItem is { } item)
                        {
                            _rowsList.ScrollIntoView(item);
                        }
                        break;
                    }
                }
            }
            _sourceBox.Select(rawRange.Start, rawRange.Length);
        }
        finally
        {
            _syncing = false;
        }
    }

    public void RestoreSelection(int start, int length)
    {
        if (_isFileBacked || (_modeCombo.SelectedIndex == 0 && start == 0 && length == 0))
        {
            return;
        }
        RevealSelection(start, length);
    }

    public bool FocusEditor()
    {
        if (_isFileBacked)
        {
            return _rowsList.Focus(FocusState.Programmatic);
        }
        if (_modeCombo.SelectedIndex == 0)
        {
            _modeCombo.SelectedIndex = 2;
        }
        return _sourceBox.Focus(FocusState.Programmatic);
    }

    private void ApplyModeVisibility()
    {
        var idx = _modeCombo.SelectedIndex;
        var showSource = idx != 0;
        var showTable = idx != 1;
        _sourceBox.Visibility = showSource ? Visibility.Visible : Visibility.Collapsed;
        _rowsList.Visibility = showTable ? Visibility.Visible : Visibility.Collapsed;
        _sourceColumn.Width = showSource ? new GridLength(1, GridUnitType.Star) : new GridLength(0);
        _tableColumn.Width = showTable ? new GridLength(1, GridUnitType.Star) : new GridLength(0);
    }

    private void RefreshRows()
    {
        _rowsList.Items.Clear();
        foreach (var row in _model.Rows)
        {
            var cols = string.Join(" | ", row.Cells.Select(kv => $"{kv.Key}={kv.Value}"));
            _rowsList.Items.Add($"#{row.RowIndex}: {cols}");
        }
        _prevBtn.IsEnabled = _model.CanGoPrevious;
        _nextBtn.IsEnabled = _model.CanGoNext;
        _pageLabel.Text = $"Page {_model.CurrentPage}/{_model.TotalPages} ({_model.MatchedRows} matched)";
    }
}

public sealed class XmlViewerControl : UserControl, ITypicaItemViewerControl
{
    private readonly XmlTreeModel _model = new();
    private readonly TreeView _treeView = new();
    private readonly TextBox _sourceBox = new() { AcceptsReturn = true, TextWrapping = TextWrapping.NoWrap };
    private readonly TextBox _xpathBox = new() { PlaceholderText = "XPath (e.g. //*)", Text = "//*" };
    private readonly TextBlock _xpathResultLabel = new() { TextWrapping = TextWrapping.Wrap };
    private readonly WebView2 _svgPreview = new() { Visibility = Visibility.Collapsed };
    private Action<string>? _onDraftChanged;
    private Action<int, int>? _onSelectionChanged;
    private bool _syncing;
    private bool _svgWebViewReady;

    public XmlViewerControl()
    {
        var queryBtn = new Button { Content = "Run XPath" };
        queryBtn.Click += (_, _) =>
        {
            _model.XPathQuery = _xpathBox.Text;
            _model.EvaluateXPath(_sourceBox.Text);
            _xpathResultLabel.Text = _model.XPathError ??
                string.Join("\n", _model.XPathResults.Select(n => $"<{n.Tag}>: {n.Text}"));
        };

        _sourceBox.TextChanged += async (_, _) =>
        {
            if (_syncing)
            {
                return;
            }
            _model.Load(_sourceBox.Text);
            RebuildTree();
            await UpdateSvgPreviewAsync();
            _onDraftChanged?.Invoke(_sourceBox.Text);
        };
        _sourceBox.SelectionChanged += (_, _) =>
        {
            if (!_syncing)
            {
                _onSelectionChanged?.Invoke(_sourceBox.SelectionStart, _sourceBox.SelectionLength);
            }
        };

        var toolbar = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        toolbar.Children.Add(_xpathBox);
        toolbar.Children.Add(queryBtn);

        var split = new Grid { ColumnSpacing = 8 };
        split.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        split.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        Grid.SetColumn(_sourceBox, 0);
        Grid.SetColumn(_treeView, 1);
        split.Children.Add(_sourceBox);
        split.Children.Add(_treeView);

        var root = new Grid { RowSpacing = 8 };
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        Grid.SetRow(toolbar, 0);
        Grid.SetRow(_xpathResultLabel, 1);
        Grid.SetRow(split, 2);
        Grid.SetRow(_svgPreview, 3);
        root.Children.Add(toolbar);
        root.Children.Add(_xpathResultLabel);
        root.Children.Add(split);
        root.Children.Add(_svgPreview);
        Content = root;
    }

    public async void BindItem(FfiItemDetail detail, string draftContent, TypicaWorkspaceBridge bridge, Action<string>? onDraftChanged)
    {
        _onDraftChanged = onDraftChanged;
        _syncing = true;
        try
        {
            _sourceBox.Text = draftContent;
            _model.Load(draftContent, detail.Item.MimeType);
            RebuildTree();
        }
        finally
        {
            _syncing = false;
        }
        await UpdateSvgPreviewAsync();
    }

    private void RebuildTree()
    {
        _treeView.RootNodes.Clear();
        if (_model.Root is not null)
        {
            _treeView.RootNodes.Add(BuildWinUiNode(_model.Root));
        }
    }

    private TreeViewNode BuildWinUiNode(XmlTreeNode node)
    {
        var label = string.IsNullOrEmpty(node.Text) ? $"<{node.Tag}>" : $"<{node.Tag}>: {node.Text}";
        var winNode = new TreeViewNode
        {
            Content = label,
            IsExpanded = _model.ExpandedIds.Contains(node.Id)
        };
        foreach (var child in node.Children)
        {
            winNode.Children.Add(BuildWinUiNode(child));
        }
        return winNode;
    }

    private async Task UpdateSvgPreviewAsync()
    {
        if (!_model.IsSvg)
        {
            _svgPreview.Visibility = Visibility.Collapsed;
            return;
        }

        _svgPreview.Visibility = Visibility.Visible;
        _svgPreview.Height = 220;
        try
        {
            if (!_svgWebViewReady)
            {
                await _svgPreview.EnsureCoreWebView2Async();
                _svgPreview.CoreWebView2.Settings.IsScriptEnabled = false;
                _svgWebViewReady = true;
            }
            _svgPreview.NavigateToString(_model.BuildSvgPreviewDocument());
        }
        catch
        {
        }
    }

    public void ConfigureEditorHost(
        FfiResolvedTheme? theme,
        Action<string>? onWorkspaceCommand,
        Func<IntPtr>? hwndProvider,
        FfiKeymapMode keymapMode = FfiKeymapMode.Default,
        string? keymapOverridesJson = null,
        bool keymapOverridesLocallyApproved = true,
        EditorPresentationMode presentationMode = EditorPresentationMode.LivePreview,
        Action<EditorPresentationMode>? onPresentationModeChanged = null,
        Action<int, int>? onSelectionChanged = null)
    {
        _onSelectionChanged = onSelectionChanged;
    }

    public void RevealSelection(int start, int length)
    {
        var text = _sourceBox.Text ?? string.Empty;
        var safeStart = Math.Clamp(start, 0, text.Length);
        var safeLength = Math.Clamp(length, 0, text.Length - safeStart);
        _syncing = true;
        try
        {
            _sourceBox.Select(safeStart, safeLength);
        }
        finally
        {
            _syncing = false;
        }
    }

    public bool FocusEditor() => _sourceBox.Focus(FocusState.Programmatic);
}

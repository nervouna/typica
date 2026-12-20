using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Typica.App.Editor;
using Typica.Core;
using Typica.Core.Editor;
using Typica.Core.Ffi;

namespace Typica.App.Viewers;

public interface ITypicaItemViewerControl
{
    void BindItem(FfiItemDetail detail, string draftContent, TypicaWorkspaceBridge bridge, Action<string>? onDraftChanged);

    void ConfigureEditorHost(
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
    }

    void SetTheme(FfiResolvedTheme theme)
    {
    }

    void SetKeymapConfig(FfiKeymapMode mode, string? overridesJson, bool locallyApproved = false)
    {
    }

    void SetPresentationMode(EditorPresentationMode mode)
    {
    }

    void RevealSelection(int start, int length)
    {
    }

    void RestoreSelection(int start, int length)
    {
        RevealSelection(start, length);
    }

    bool FocusEditor()
    {
        return false;
    }
}

public sealed class ViewerRegistry
{
    private readonly Dictionary<FfiItemKind, Func<ITypicaItemViewerControl>> _factories = new();

    public ViewerRegistry()
    {
        Register(FfiItemKind.Markdown, () => new MarkdownViewerAdapterControl());
        Register(FfiItemKind.Plaintext, () => new PlaintextViewerControl());
        Register(FfiItemKind.Link, () => new LinkViewerControl());
        Register(FfiItemKind.Html, () => new HtmlViewerControl());
        Register(FfiItemKind.Json, () => new JsonViewerControl());
        Register(FfiItemKind.Jsonl, () => new JsonlViewerControl());
        Register(FfiItemKind.Xml, () => new XmlViewerControl());
        Register(FfiItemKind.Image, () => new ImageViewerControl());
        Register(FfiItemKind.Audio, () => new MediaViewerControl(FfiItemKind.Audio));
        Register(FfiItemKind.Video, () => new MediaViewerControl(FfiItemKind.Video));
        Register(FfiItemKind.File, () => new FileViewerControl());
    }

    public void Register(FfiItemKind kind, Func<ITypicaItemViewerControl> factory)
    {
        _factories[kind] = factory ?? throw new ArgumentNullException(nameof(factory));
    }

    public ITypicaItemViewerControl CreateViewer(FfiItemKind kind)
    {
        if (_factories.TryGetValue(kind, out var factory))
        {
            return factory();
        }
        return new PlaintextViewerControl();
    }

    public IReadOnlyCollection<FfiItemKind> RegisteredKinds => _factories.Keys;
}

public sealed class MarkdownViewerAdapterControl : UserControl, ITypicaItemViewerControl, IDisposable
{
    private readonly MarkdownEditorControl _editor = new();
    private bool _attached;
    private FfiResolvedTheme? _theme;
    private Action<string>? _onWorkspaceCommand;
    private Func<IntPtr>? _hwndProvider;
    private FfiKeymapMode _keymapMode = FfiKeymapMode.Default;
    private string? _keymapOverridesJson;
    private bool _keymapOverridesLocallyApproved = true;
    private EditorPresentationMode _presentationMode = EditorPresentationMode.LivePreview;
    private Action<EditorPresentationMode>? _onPresentationModeChanged;
    private Action<int, int>? _onSelectionChanged;
    private Action<string>? _onDraftChanged;

    public MarkdownViewerAdapterControl()
    {
        Content = _editor;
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
        if (theme is not null)
        {
            _theme = theme;
        }
        _onWorkspaceCommand = onWorkspaceCommand;
        _hwndProvider = hwndProvider;
        _keymapMode = keymapMode;
        _keymapOverridesJson = keymapOverridesJson;
        _keymapOverridesLocallyApproved = keymapOverridesLocallyApproved;
        _presentationMode = presentationMode;
        _onPresentationModeChanged = onPresentationModeChanged;
        _onSelectionChanged = onSelectionChanged;

        if (_attached)
        {
            if (theme is not null)
            {
                _editor.UpdateTheme(theme);
            }
            _editor.UpdateKeymapConfig(keymapMode, keymapOverridesJson, keymapOverridesLocallyApproved);
            _editor.SetPresentationMode(presentationMode);
        }
    }

    public void SetTheme(FfiResolvedTheme theme)
    {
        _theme = theme ?? throw new ArgumentNullException(nameof(theme));
        if (_attached)
        {
            _editor.UpdateTheme(theme);
        }
    }

    public void SetKeymapConfig(FfiKeymapMode mode, string? overridesJson, bool locallyApproved = false)
    {
        _keymapMode = mode;
        _keymapOverridesJson = overridesJson;
        _keymapOverridesLocallyApproved = locallyApproved;
        if (_attached)
        {
            _editor.UpdateKeymapConfig(mode, overridesJson, locallyApproved);
        }
    }

    public void SetPresentationMode(EditorPresentationMode mode)
    {
        _presentationMode = mode;
        if (_attached)
        {
            _editor.SetPresentationMode(mode);
        }
    }

    public void RevealSelection(int start, int length)
    {
        _editor.RevealSelection(start, length);
    }

    public bool FocusEditor()
    {
        return _editor.FocusEditor();
    }

    public void BindItem(FfiItemDetail detail, string draftContent, TypicaWorkspaceBridge bridge, Action<string>? onDraftChanged)
    {
        _onDraftChanged = onDraftChanged;
        if (!_attached)
        {
            var theme = _theme ?? TypicaWorkspaceBridge.ResolveTheme("light");
            _editor.Attach(
                theme,
                _keymapMode,
                OnWorkspaceCommandInvoked,
                OnEditorTextCommitted,
                ResolveHwnd,
                _keymapOverridesJson,
                _keymapOverridesLocallyApproved,
                _presentationMode,
                mode =>
                {
                    _presentationMode = mode;
                    _onPresentationModeChanged?.Invoke(mode);
                },
                (start, length) => _onSelectionChanged?.Invoke(start, length));
            _attached = true;
        }
        else if (_editor.HasActivePreedit)
        {
            return;
        }

        var nextContent = draftContent ?? string.Empty;
        if (!string.Equals(_editor.CurrentText, nextContent, StringComparison.Ordinal))
        {
            _editor.SetText(nextContent);
        }
    }

    private void OnWorkspaceCommandInvoked(string commandId)
    {
        _onWorkspaceCommand?.Invoke(commandId);
    }

    private void OnEditorTextCommitted(string text)
    {
        _onDraftChanged?.Invoke(text);
    }

    private IntPtr ResolveHwnd() => _hwndProvider?.Invoke() ?? IntPtr.Zero;

    public void Dispose()
    {
        _editor.Dispose();
    }
}

public sealed class BacklinksRevisionsControl : UserControl
{
    private readonly ListView _outgoingList = new() { MaxHeight = 140 };
    private readonly ListView _backlinksList = new() { MaxHeight = 140 };
    private readonly ListView _revisionsList = new() { MaxHeight = 160 };
    private readonly Button _restoreButton = new() { Content = "Restore Selected Revision", IsEnabled = false };
    private EditorSessionCoordinator? _coordinator;

    public BacklinksRevisionsControl()
    {
        _revisionsList.SelectionChanged += (_, _) =>
        {
            _restoreButton.IsEnabled = _revisionsList.SelectedItem is RevisionRow;
        };

        _restoreButton.Click += (_, _) =>
        {
            if (_coordinator is not null && _revisionsList.SelectedItem is RevisionRow row)
            {
                _coordinator.RestoreRevision(row.Revision.Revision);
                Refresh();
            }
        };

        _outgoingList.SelectionChanged += (_, _) =>
        {
            if (_coordinator is not null && _outgoingList.SelectedItem is OutgoingLinkRow row)
            {
                _coordinator.NavigateToWikiLink(row.Link.TargetId);
            }
        };

        _backlinksList.SelectionChanged += (_, _) =>
        {
            if (_coordinator is not null && _backlinksList.SelectedItem is BacklinkRow row)
            {
                _coordinator.SelectItem(row.Neighbor.Item.Id);
            }
        };

        var root = new StackPanel { Spacing = 10 };
        root.Children.Add(new TextBlock { Text = "OUTGOING WIKI-LINKS & EMBEDS", FontSize = 11 });
        root.Children.Add(_outgoingList);
        root.Children.Add(new TextBlock { Text = "BACKLINKS", FontSize = 11 });
        root.Children.Add(_backlinksList);
        root.Children.Add(new TextBlock { Text = "REVISIONS", FontSize = 11 });
        root.Children.Add(_revisionsList);
        root.Children.Add(_restoreButton);

        Content = root;
    }

    public void AttachCoordinator(EditorSessionCoordinator coordinator)
    {
        _coordinator = coordinator ?? throw new ArgumentNullException(nameof(coordinator));
        Refresh();
    }

    public void Clear()
    {
        _outgoingList.Items.Clear();
        _backlinksList.Items.Clear();
        _revisionsList.Items.Clear();
        _restoreButton.IsEnabled = false;
    }

    public void Refresh()
    {
        _outgoingList.Items.Clear();
        _backlinksList.Items.Clear();
        _revisionsList.Items.Clear();
        _restoreButton.IsEnabled = false;

        if (_coordinator is null)
        {
            return;
        }

        foreach (var link in _coordinator.GetCurrentOutgoingLinks())
        {
            _outgoingList.Items.Add(new OutgoingLinkRow(link));
        }

        foreach (var bl in _coordinator.GetCurrentBacklinks())
        {
            _backlinksList.Items.Add(new BacklinkRow(bl));
        }

        foreach (var rev in _coordinator.GetCurrentRevisions())
        {
            _revisionsList.Items.Add(new RevisionRow(rev));
        }
    }

    private sealed record OutgoingLinkRow(FfiExtractedLink Link)
    {
        public override string ToString() => Link.LinkType == FfiLinkType.Embed
            ? $"![[{Link.TargetId}]]"
            : $"[[{Link.TargetId}]]";
    }

    private sealed record BacklinkRow(FfiItemLinkNeighbor Neighbor)
    {
        public override string ToString() => $"{Neighbor.Item.Title} ({Neighbor.LinkType})";
    }

    private sealed record RevisionRow(FfiItemRevision Revision)
    {
        public override string ToString() => $"v{Revision.Revision} · {Revision.Actor} · {Revision.Title}";
    }
}

public sealed class ViewerHostControl : UserControl
{
    private readonly ViewerRegistry _registry;
    private readonly ContentPresenter _presenter = new();
    private ITypicaItemViewerControl? _activeViewer;
    private string? _activeItemId;
    private FfiItemKind? _activeItemKind;
    private string? _activeContent;
    private FfiResolvedTheme? _activeTheme;
    private Action<string>? _onWorkspaceCommand;
    private Func<IntPtr>? _hwndProvider;
    private FfiKeymapMode _keymapMode = FfiKeymapMode.Default;
    private string? _keymapOverridesJson;
    private bool _keymapOverridesLocallyApproved = true;
    private EditorPresentationMode _presentationMode = EditorPresentationMode.LivePreview;
    private Action<EditorPresentationMode>? _onPresentationModeChanged;
    private Action<int, int>? _onSelectionChanged;
    private Action<string>? _onDraftChanged;

    public ViewerHostControl()
        : this(null)
    {
    }

    public ViewerHostControl(ViewerRegistry? registry)
    {
        _registry = registry ?? new ViewerRegistry();
        Content = _presenter;
    }

    public ViewerRegistry Registry => _registry;

    public bool IsDisplayingItem(string itemId, FfiItemKind kind) =>
        _activeViewer is not null
        && string.Equals(_activeItemId, itemId, StringComparison.Ordinal)
        && _activeItemKind == kind;

    public void ConfigureEditorHost(
        FfiResolvedTheme? theme = null,
        Action<string>? onWorkspaceCommand = null,
        Func<IntPtr>? hwndProvider = null,
        FfiKeymapMode keymapMode = FfiKeymapMode.Default,
        string? keymapOverridesJson = null,
        bool keymapOverridesLocallyApproved = true,
        EditorPresentationMode? presentationMode = null,
        Action<EditorPresentationMode>? onPresentationModeChanged = null,
        Action<int, int>? onSelectionChanged = null)
    {
        if (theme is not null)
        {
            _activeTheme = theme;
        }
        _onWorkspaceCommand = onWorkspaceCommand;
        _hwndProvider = hwndProvider;
        _keymapMode = keymapMode;
        _keymapOverridesJson = keymapOverridesJson;
        _keymapOverridesLocallyApproved = keymapOverridesLocallyApproved;
        if (presentationMode.HasValue)
        {
            _presentationMode = presentationMode.Value;
        }
        if (onPresentationModeChanged is not null)
        {
            _onPresentationModeChanged = onPresentationModeChanged;
        }
        if (onSelectionChanged is not null)
        {
            _onSelectionChanged = onSelectionChanged;
        }
        _activeViewer?.ConfigureEditorHost(
            _activeTheme,
            _onWorkspaceCommand,
            _hwndProvider,
            _keymapMode,
            _keymapOverridesJson,
            _keymapOverridesLocallyApproved,
            _presentationMode,
            _onPresentationModeChanged,
            _onSelectionChanged);
    }

    public void SetTheme(FfiResolvedTheme theme)
    {
        _activeTheme = theme ?? throw new ArgumentNullException(nameof(theme));
        _activeViewer?.SetTheme(theme);
    }

    public void SetKeymapConfig(FfiKeymapMode mode, string? overridesJson, bool locallyApproved = false)
    {
        _keymapMode = mode;
        _keymapOverridesJson = overridesJson;
        _keymapOverridesLocallyApproved = locallyApproved;
        _activeViewer?.SetKeymapConfig(mode, overridesJson, locallyApproved);
    }

    public void SetMarkdownPresentationMode(EditorPresentationMode mode)
    {
        _presentationMode = mode;
        _activeViewer?.SetPresentationMode(mode);
    }

    public void RevealSelection(int start, int length)
    {
        _activeViewer?.RevealSelection(start, length);
    }

    public void RestoreSelection(int start, int length)
    {
        _activeViewer?.RestoreSelection(start, length);
    }

    public bool FocusEditor()
    {
        if (_activeViewer is not null && _activeViewer.FocusEditor())
        {
            return true;
        }
        if (_activeViewer is Control control && control.IsEnabled)
        {
            return control.Focus(FocusState.Programmatic);
        }
        return false;
    }

    public void DisplayItem(
        FfiItemDetail detail,
        string draftContent,
        TypicaWorkspaceBridge bridge,
        Action<string>? onDraftChanged = null)
    {
        ArgumentNullException.ThrowIfNull(detail);
        ArgumentNullException.ThrowIfNull(bridge);

        var nextContent = draftContent ?? string.Empty;
        _onDraftChanged = onDraftChanged;

        if (IsDisplayingItem(detail.Item.Id, detail.Item.Kind) && _activeViewer is not null)
        {
            if (string.Equals(_activeContent, nextContent, StringComparison.Ordinal))
            {
                return;
            }

            _activeContent = nextContent;
            _activeViewer.BindItem(detail, nextContent, bridge, HandleViewerDraftChanged);
            return;
        }

        DisposeActiveViewer();
        var viewer = _registry.CreateViewer(detail.Item.Kind);
        viewer.ConfigureEditorHost(
            _activeTheme,
            _onWorkspaceCommand,
            _hwndProvider,
            _keymapMode,
            _keymapOverridesJson,
            _keymapOverridesLocallyApproved,
            _presentationMode,
            _onPresentationModeChanged,
            _onSelectionChanged);
        _activeViewer = viewer;
        _activeItemId = detail.Item.Id;
        _activeItemKind = detail.Item.Kind;
        _activeContent = nextContent;
        _presenter.Content = viewer as UIElement;
        viewer.BindItem(detail, nextContent, bridge, HandleViewerDraftChanged);
    }

    public void Clear()
    {
        DisposeActiveViewer();
        _activeViewer = null;
        _activeItemId = null;
        _activeItemKind = null;
        _activeContent = null;
        _onDraftChanged = null;
        _presenter.Content = null;
    }

    private void HandleViewerDraftChanged(string updatedContent)
    {
        _activeContent = updatedContent ?? string.Empty;
        _onDraftChanged?.Invoke(_activeContent);
    }

    private void DisposeActiveViewer()
    {
        if (_activeViewer is IDisposable disposable)
        {
            disposable.Dispose();
        }
    }
}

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

public sealed class MarkdownViewerAdapterControl : UserControl, ITypicaItemViewerControl
{
    private readonly MarkdownEditorControl _editor = new();
    private bool _attached;

    public MarkdownViewerAdapterControl()
    {
        Content = _editor;
    }

    public void BindItem(FfiItemDetail detail, string draftContent, TypicaWorkspaceBridge bridge, Action<string>? onDraftChanged)
    {
        if (!_attached)
        {
            var theme = TypicaWorkspaceBridge.ResolveTheme("light");
            _editor.Attach(theme, FfiKeymapMode.Default, onTextCommitted: onDraftChanged);
            _attached = true;
        }
        _editor.SetText(draftContent);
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

    public ViewerHostControl(ViewerRegistry? registry = null)
    {
        _registry = registry ?? new ViewerRegistry();
        Content = _presenter;
    }

    public ViewerRegistry Registry => _registry;

    public void DisplayItem(
        FfiItemDetail detail,
        string draftContent,
        TypicaWorkspaceBridge bridge,
        Action<string>? onDraftChanged = null)
    {
        var viewer = _registry.CreateViewer(detail.Item.Kind);
        _activeViewer = viewer;
        _presenter.Content = viewer as UIElement;
        viewer.BindItem(detail, draftContent, bridge, onDraftChanged);
    }

    public void Clear()
    {
        _activeViewer = null;
        _presenter.Content = null;
    }
}

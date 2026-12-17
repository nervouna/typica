using System.ComponentModel;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Typica.Core;
using Typica.Core.Ffi;

namespace Typica.App;

public sealed class KnowledgeGraphControl : UserControl
{
    private readonly WorkspaceStore _store;
    private readonly ComboBox _sourceCombo = new() { MinWidth = 140 };
    private readonly ComboBox _folderCombo = new() { MinWidth = 180 };
    private readonly CheckBox _includeVaultCheckBox = new() { Content = "Include Vault", VerticalAlignment = VerticalAlignment.Center };
    private readonly Button _refreshButton = new() { Content = "Refresh" };
    private readonly TextBlock _summaryText = new() { VerticalAlignment = VerticalAlignment.Center };
    private readonly TextBox _filterBox = new() { PlaceholderText = "Filter graph nodes..." };
    private readonly InfoBar _noticeInfoBar = new() { IsOpen = false, IsClosable = false, Severity = InfoBarSeverity.Informational };
    private readonly InfoBar _errorInfoBar = new() { IsOpen = false, IsClosable = false, Severity = InfoBarSeverity.Error };
    private readonly Canvas _graphCanvas = new() { Height = 240 };
    private readonly ListView _nodesList = new() { Height = 220, SelectionMode = ListViewSelectionMode.Single };
    private readonly TextBlock _focusedTitleText = new() { FontSize = 15, FontWeight = Microsoft.UI.Text.FontWeights.SemiBold, TextWrapping = TextWrapping.Wrap };
    private readonly TextBlock _focusedKindText = new();
    private readonly Button _openFocusedButton = new() { Content = "Open in Workspace", IsEnabled = false };
    private readonly ListView _outgoingList = new() { MaxHeight = 110, SelectionMode = ListViewSelectionMode.Single };
    private readonly ListView _incomingList = new() { MaxHeight = 110, SelectionMode = ListViewSelectionMode.Single };

    private bool _isSyncing;
    private string? _selectedFolderId;
    private string? _focusedNodeId;
    private bool _preferRemote;
    private bool _detached;

    public KnowledgeGraphControl(WorkspaceStore store)
    {
        _store = store ?? throw new ArgumentNullException(nameof(store));
        _focusedNodeId = _store.SelectedItemDetail?.Item.Id;

        _sourceCombo.Items.Add("Local SQLite");
        _sourceCombo.Items.Add("Remote");
        _sourceCombo.SelectedIndex = 0;

        _sourceCombo.SelectionChanged += async (_, _) =>
        {
            if (_isSyncing)
            {
                return;
            }
            _preferRemote = _sourceCombo.SelectedIndex == 1;
            SanitizeControlsForIsolation();
            await ReloadGraphAsync();
        };

        _folderCombo.SelectionChanged += async (_, _) =>
        {
            if (_isSyncing)
            {
                return;
            }
            _selectedFolderId = (_folderCombo.SelectedItem as FolderOption)?.FolderId;
            await ReloadGraphAsync();
        };

        _includeVaultCheckBox.Checked += async (_, _) =>
        {
            if (_isSyncing)
            {
                return;
            }
            await ReloadGraphAsync();
        };
        _includeVaultCheckBox.Unchecked += async (_, _) =>
        {
            if (_isSyncing)
            {
                return;
            }
            await ReloadGraphAsync();
        };

        _refreshButton.Click += async (_, _) => await ReloadGraphAsync();
        _filterBox.TextChanged += (_, _) => RenderNodeList();

        _nodesList.SelectionChanged += (_, _) =>
        {
            if (_isSyncing)
            {
                return;
            }
            if (_nodesList.SelectedItem is NodeRow row)
            {
                _focusedNodeId = row.Node.Id;
                RenderCanvas();
                RenderFocusedDetails();
            }
        };

        _openFocusedButton.Click += (_, _) =>
        {
            if (!string.IsNullOrWhiteSpace(_focusedNodeId))
            {
                NodeOpenRequested?.Invoke(this, _focusedNodeId);
            }
        };

        _outgoingList.SelectionChanged += (_, _) =>
        {
            if (_outgoingList.SelectedItem is EdgeTargetRow row)
            {
                FocusNode(row.NodeId);
            }
        };

        _incomingList.SelectionChanged += (_, _) =>
        {
            if (_incomingList.SelectedItem is EdgeTargetRow row)
            {
                FocusNode(row.NodeId);
            }
        };

        _graphCanvas.SizeChanged += (_, _) => RenderCanvas();

        var topRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        topRow.Children.Add(_sourceCombo);
        topRow.Children.Add(_folderCombo);
        topRow.Children.Add(_includeVaultCheckBox);
        topRow.Children.Add(_refreshButton);
        topRow.Children.Add(_summaryText);

        var canvasBorder = new Border
        {
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(6),
            BorderBrush = new SolidColorBrush(Colors.Gray),
            Child = _graphCanvas
        };

        var detailPanel = new StackPanel { Spacing = 6 };
        detailPanel.Children.Add(_focusedTitleText);
        detailPanel.Children.Add(_focusedKindText);
        detailPanel.Children.Add(_openFocusedButton);
        detailPanel.Children.Add(new TextBlock { Text = "OUTGOING LINKS", FontSize = 11 });
        detailPanel.Children.Add(_outgoingList);
        detailPanel.Children.Add(new TextBlock { Text = "BACKLINKS", FontSize = 11 });
        detailPanel.Children.Add(_incomingList);

        var splitGrid = new Grid { ColumnSpacing = 12 };
        splitGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        splitGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(260) });
        Grid.SetColumn(_nodesList, 0);
        Grid.SetColumn(detailPanel, 1);
        splitGrid.Children.Add(_nodesList);
        splitGrid.Children.Add(detailPanel);

        var root = new StackPanel { Spacing = 8, MinWidth = 700 };
        root.Children.Add(topRow);
        root.Children.Add(_filterBox);
        root.Children.Add(_noticeInfoBar);
        root.Children.Add(_errorInfoBar);
        root.Children.Add(canvasBorder);
        root.Children.Add(splitGrid);

        Content = new ScrollViewer { Content = root, MaxHeight = 620 };

        _store.PropertyChanged += OnStorePropertyChanged;
        PopulateFolderChoices();
        SanitizeControlsForIsolation();
        RenderAll();
        _ = ReloadGraphAsync();
    }

    public event EventHandler<string>? NodeOpenRequested;

    public void Detach()
    {
        if (_detached)
        {
            return;
        }
        _detached = true;
        _store.PropertyChanged -= OnStorePropertyChanged;
        _store.CancelGraphLoad();
    }

    private void OnStorePropertyChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (_detached)
        {
            return;
        }
        if (e.PropertyName is nameof(WorkspaceStore.GraphSnapshot)
            or nameof(WorkspaceStore.IsLoadingGraph)
            or nameof(WorkspaceStore.GraphNotice)
            or nameof(WorkspaceStore.GraphError)
            or nameof(WorkspaceStore.VaultUnlocked)
            or nameof(WorkspaceStore.Folders))
        {
            if (e.PropertyName is nameof(WorkspaceStore.VaultUnlocked) or nameof(WorkspaceStore.Folders))
            {
                PopulateFolderChoices();
                SanitizeControlsForIsolation();
            }
            RenderAll();
        }
    }

    private void PopulateFolderChoices()
    {
        _isSyncing = true;
        try
        {
            var prev = _selectedFolderId;
            _folderCombo.Items.Clear();
            var allOption = new FolderOption(null, "All Folders");
            _folderCombo.Items.Add(allOption);
            FolderOption? match = allOption;

            var allowVaultFolders = !_preferRemote && _store.VaultUnlocked;
            foreach (var folder in _store.Folders)
            {
                if (!allowVaultFolders && _store.IsVaultFolder(folder.Id))
                {
                    continue;
                }
                var opt = new FolderOption(folder.Id, folder.IsVault ? $"{folder.Name} [Vault]" : folder.Name);
                _folderCombo.Items.Add(opt);
                if (string.Equals(folder.Id, prev, StringComparison.Ordinal))
                {
                    match = opt;
                }
            }
            _selectedFolderId = match.FolderId;
            _folderCombo.SelectedItem = match;
        }
        finally
        {
            _isSyncing = false;
        }
    }

    private void SanitizeControlsForIsolation()
    {
        _isSyncing = true;
        try
        {
            var canIncludeVault = !_preferRemote && _store.VaultUnlocked;
            _includeVaultCheckBox.Visibility = canIncludeVault ? Visibility.Visible : Visibility.Collapsed;
            _includeVaultCheckBox.IsEnabled = canIncludeVault;
            if (!canIncludeVault)
            {
                _includeVaultCheckBox.IsChecked = false;
            }
            if (!canIncludeVault && _store.IsVaultFolder(_selectedFolderId))
            {
                _selectedFolderId = null;
                PopulateFolderChoices();
            }
        }
        finally
        {
            _isSyncing = false;
        }
    }

    private Task ReloadGraphAsync()
    {
        var includeVault = !_preferRemote && _store.VaultUnlocked && _includeVaultCheckBox.IsChecked == true;
        return _store.LoadGraphAsync(_selectedFolderId, includeVault, _preferRemote);
    }

    private void FocusNode(string nodeId)
    {
        _focusedNodeId = nodeId;
        RenderCanvas();
        RenderFocusedDetails();
        _isSyncing = true;
        try
        {
            foreach (var item in _nodesList.Items)
            {
                if (item is NodeRow row && string.Equals(row.Node.Id, nodeId, StringComparison.Ordinal))
                {
                    _nodesList.SelectedItem = row;
                    break;
                }
            }
        }
        finally
        {
            _isSyncing = false;
        }
    }

    private void RenderAll()
    {
        var snap = _store.GraphSnapshot;
        _refreshButton.IsEnabled = !_store.IsLoadingGraph;
        _summaryText.Text = _store.IsLoadingGraph
            ? "Loading graph..."
            : $"{snap.Nodes.Count} nodes · {snap.Edges.Count} links";

        if (!string.IsNullOrWhiteSpace(_store.GraphNotice))
        {
            _noticeInfoBar.Message = _store.GraphNotice;
            _noticeInfoBar.IsOpen = true;
        }
        else
        {
            _noticeInfoBar.IsOpen = false;
        }

        if (!string.IsNullOrWhiteSpace(_store.GraphError))
        {
            _errorInfoBar.Message = _store.GraphError;
            _errorInfoBar.IsOpen = true;
        }
        else
        {
            _errorInfoBar.IsOpen = false;
        }

        if (_focusedNodeId is null || !snap.Nodes.Any(n => string.Equals(n.Id, _focusedNodeId, StringComparison.Ordinal)))
        {
            _focusedNodeId = snap.Nodes.FirstOrDefault()?.Id;
        }

        RenderNodeList();
        RenderCanvas();
        RenderFocusedDetails();
    }

    private void RenderNodeList()
    {
        var snap = _store.GraphSnapshot;
        var needle = _filterBox.Text?.Trim() ?? string.Empty;
        var filtered = string.IsNullOrEmpty(needle)
            ? snap.Nodes
            : snap.Nodes.Where(n =>
                n.Title.Contains(needle, StringComparison.OrdinalIgnoreCase)
                || n.Id.Contains(needle, StringComparison.OrdinalIgnoreCase)).ToList();

        _isSyncing = true;
        try
        {
            _nodesList.Items.Clear();
            NodeRow? selectedRow = null;
            foreach (var node in filtered)
            {
                var incoming = snap.Edges.Count(e => string.Equals(e.Target, node.Id, StringComparison.Ordinal));
                var outgoing = snap.Edges.Count(e => string.Equals(e.Source, node.Id, StringComparison.Ordinal));
                var row = new NodeRow(node, incoming, outgoing);
                _nodesList.Items.Add(row);
                if (string.Equals(node.Id, _focusedNodeId, StringComparison.Ordinal))
                {
                    selectedRow = row;
                }
            }
            if (selectedRow is not null)
            {
                _nodesList.SelectedItem = selectedRow;
            }
        }
        finally
        {
            _isSyncing = false;
        }
    }

    private void RenderCanvas()
    {
        _graphCanvas.Children.Clear();
        var snap = _store.GraphSnapshot;
        var nodes = snap.Nodes.Take(24).ToList();
        if (nodes.Count == 0)
        {
            return;
        }

        var width = _graphCanvas.ActualWidth > 100 ? _graphCanvas.ActualWidth : 680;
        var height = _graphCanvas.ActualHeight > 80 ? _graphCanvas.ActualHeight : 240;
        var centerX = width / 2.0;
        var centerY = height / 2.0;

        var positions = new Dictionary<string, (double X, double Y)>(StringComparer.Ordinal);
        var ringNodes = new List<FfiGraphNode>();
        if (!string.IsNullOrWhiteSpace(_focusedNodeId) && nodes.Any(n => string.Equals(n.Id, _focusedNodeId, StringComparison.Ordinal)))
        {
            positions[_focusedNodeId] = (centerX, centerY);
            ringNodes.AddRange(nodes.Where(n => !string.Equals(n.Id, _focusedNodeId, StringComparison.Ordinal)));
        }
        else
        {
            ringNodes.AddRange(nodes);
        }

        if (ringNodes.Count > 0)
        {
            var radiusX = Math.Max(60.0, centerX - 95.0);
            var radiusY = Math.Max(40.0, centerY - 32.0);
            for (var i = 0; i < ringNodes.Count; i++)
            {
                var angle = (2.0 * Math.PI * i / ringNodes.Count) - (Math.PI / 2.0);
                var x = centerX + Math.Cos(angle) * radiusX;
                var y = centerY + Math.Sin(angle) * radiusY;
                positions[ringNodes[i].Id] = (x, y);
            }
        }

        foreach (var edge in snap.Edges)
        {
            if (!positions.TryGetValue(edge.Source, out var p1) || !positions.TryGetValue(edge.Target, out var p2))
            {
                continue;
            }
            var highlighted = string.Equals(edge.Source, _focusedNodeId, StringComparison.Ordinal)
                || string.Equals(edge.Target, _focusedNodeId, StringComparison.Ordinal);
            var line = new Line
            {
                X1 = p1.X,
                Y1 = p1.Y,
                X2 = p2.X,
                Y2 = p2.Y,
                Stroke = new SolidColorBrush(highlighted ? Colors.DodgerBlue : Colors.SlateGray),
                StrokeThickness = highlighted ? 2.0 : 1.0
            };
            if (edge.LinkType == FfiLinkType.Embed)
            {
                line.StrokeDashArray = new DoubleCollection { 4.0, 2.0 };
            }
            _graphCanvas.Children.Add(line);
        }

        foreach (var node in nodes)
        {
            if (!positions.TryGetValue(node.Id, out var pos))
            {
                continue;
            }
            var title = string.IsNullOrWhiteSpace(node.Title) ? "Untitled" : node.Title;
            if (title.Length > 18)
            {
                title = title[..17] + "…";
            }
            var label = node.FromVault ? $"[V] {title}" : title;
            var btn = new Button
            {
                Content = label,
                Padding = new Thickness(8, 4, 8, 4),
                FontSize = 12
            };
            if (string.Equals(node.Id, _focusedNodeId, StringComparison.Ordinal))
            {
                btn.BorderBrush = new SolidColorBrush(Colors.DodgerBlue);
                btn.BorderThickness = new Thickness(2);
            }
            var capturedId = node.Id;
            btn.Click += (_, _) => FocusNode(capturedId);
            Canvas.SetLeft(btn, Math.Max(4.0, pos.X - 55.0));
            Canvas.SetTop(btn, Math.Max(4.0, pos.Y - 14.0));
            _graphCanvas.Children.Add(btn);
        }
    }

    private void RenderFocusedDetails()
    {
        _outgoingList.Items.Clear();
        _incomingList.Items.Clear();

        var snap = _store.GraphSnapshot;
        var node = snap.Nodes.FirstOrDefault(n => string.Equals(n.Id, _focusedNodeId, StringComparison.Ordinal));
        if (node is null)
        {
            _focusedTitleText.Text = "Select a node";
            _focusedKindText.Text = string.Empty;
            _openFocusedButton.IsEnabled = false;
            return;
        }

        var nodeById = snap.Nodes.ToDictionary(n => n.Id, StringComparer.Ordinal);
        _focusedTitleText.Text = string.IsNullOrWhiteSpace(node.Title) ? "Untitled" : node.Title;
        _focusedKindText.Text = node.FromVault
            ? $"{ItemDisplayHelpers.GetKindLabel(node.Kind)} · Vault"
            : ItemDisplayHelpers.GetKindLabel(node.Kind);
        _openFocusedButton.IsEnabled = true;

        foreach (var edge in snap.Edges.Where(e => string.Equals(e.Source, node.Id, StringComparison.Ordinal)))
        {
            if (nodeById.TryGetValue(edge.Target, out var target))
            {
                var label = string.IsNullOrWhiteSpace(target.Title) ? target.Id : target.Title;
                _outgoingList.Items.Add(new EdgeTargetRow(target.Id, $"{label} ({edge.LinkType})"));
            }
        }

        foreach (var edge in snap.Edges.Where(e => string.Equals(e.Target, node.Id, StringComparison.Ordinal)))
        {
            if (nodeById.TryGetValue(edge.Source, out var source))
            {
                var label = string.IsNullOrWhiteSpace(source.Title) ? source.Id : source.Title;
                _incomingList.Items.Add(new EdgeTargetRow(source.Id, $"{label} ({edge.LinkType})"));
            }
        }
    }

    private sealed record FolderOption(string? FolderId, string Label)
    {
        public override string ToString() => Label;
    }

    private sealed record NodeRow(FfiGraphNode Node, int Incoming, int Outgoing)
    {
        public override string ToString()
        {
            var title = string.IsNullOrWhiteSpace(Node.Title) ? "Untitled" : Node.Title;
            var vaultBadge = Node.FromVault ? " [Vault]" : string.Empty;
            var kind = ItemDisplayHelpers.GetKindShortBadge(Node.Kind);
            return $"{title} [{kind}]{vaultBadge} — {Incoming} in · {Outgoing} out";
        }
    }

    private sealed record EdgeTargetRow(string NodeId, string Label)
    {
        public override string ToString() => Label;
    }
}

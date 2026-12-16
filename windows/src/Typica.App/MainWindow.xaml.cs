using System.ComponentModel;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Typica.Core;
using Typica.Core.Ffi;
using Windows.Graphics;
using Windows.System;

namespace Typica.App;

public sealed partial class MainWindow : Window
{
    private readonly TypicaWorkspaceBridge _bridge;
    private readonly WorkspaceStore _store;
    private readonly WorkspaceLayoutState _layout;
    private readonly SyncHubCoordinator _syncCoordinator;
    private readonly WorkspaceCommandDispatcher _dispatcher;
    private readonly IReadOnlyList<PaletteCommandEntry> _commandCatalog;

    private bool _isSyncingUi;
    private bool _isUpdatingDraftFromUi;
    private bool _dialogOpen;

    public MainWindow(
        TypicaWorkspaceBridge bridge,
        WorkspaceStore store,
        WorkspaceLayoutState layout,
        SyncHubCoordinator syncCoordinator)
    {
        _bridge = bridge ?? throw new ArgumentNullException(nameof(bridge));
        _store = store ?? throw new ArgumentNullException(nameof(store));
        _layout = layout ?? throw new ArgumentNullException(nameof(layout));
        _syncCoordinator = syncCoordinator ?? throw new ArgumentNullException(nameof(syncCoordinator));
        _commandCatalog = CommandPaletteEngine.BuildCatalog();
        _dispatcher = new WorkspaceCommandDispatcher(_store, _layout, FocusSearchBox);

        InitializeComponent();
        Title = "Typica";
        AppWindow.Resize(new SizeInt32(1320, 840));

        PopulateKindFilters();
        RegisterKeyboardAccelerators();

        _store.PropertyChanged += OnStorePropertyChanged;
        _store.FilterUpdated += OnStoreFilterUpdated;
        _layout.PropertyChanged += OnLayoutPropertyChanged;

        RefreshAllViews();
        ApplyLayoutVisibility();
    }

    private void PopulateKindFilters()
    {
        _isSyncingUi = true;
        try
        {
            KindFilterCombo.Items.Clear();
            KindFilterCombo.Items.Add(new KindChoice(null, "All Formats"));
            foreach (FfiItemKind kind in Enum.GetValues(typeof(FfiItemKind)))
            {
                KindFilterCombo.Items.Add(new KindChoice(kind, ItemDisplayHelpers.GetKindLabel(kind)));
            }
            KindFilterCombo.SelectedIndex = 0;
        }
        finally
        {
            _isSyncingUi = false;
        }
    }

    private void RegisterKeyboardAccelerators()
    {
        AddAccelerator(VirtualKey.K, VirtualKeyModifiers.Control, "nav.command_palette");
        AddAccelerator(VirtualKey.X, VirtualKeyModifiers.Menu, "emacs.execute_extended_command");
        AddAccelerator(VirtualKey.B, VirtualKeyModifiers.Control, "nav.toggle_sidebar");
        AddAccelerator(VirtualKey.I, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, "nav.toggle_inspector");
        AddAccelerator(VirtualKey.F, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, "nav.search");
        AddAccelerator(VirtualKey.N, VirtualKeyModifiers.Control, "item.new");
        AddAccelerator(VirtualKey.N, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, "item.quick_capture");
        AddAccelerator(VirtualKey.S, VirtualKeyModifiers.Control, "item.save");
        AddAccelerator(VirtualKey.M, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, "folder.new");
        AddAccelerator(VirtualKey.S, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, "sync.trigger");
    }

    private void AddAccelerator(VirtualKey key, VirtualKeyModifiers modifiers, string commandId)
    {
        var accelerator = new KeyboardAccelerator { Key = key, Modifiers = modifiers };
        accelerator.Invoked += (_, args) =>
        {
            args.Handled = _dispatcher.Execute(commandId);
        };
        RootGrid.KeyboardAccelerators.Add(accelerator);
    }

    private void FocusSearchBox()
    {
        SearchBox.Focus(FocusState.Programmatic);
    }

    private void OnRootSizeChanged(object sender, SizeChangedEventArgs e)
    {
        _layout.UpdateWindowWidth(e.NewSize.Width);
    }

    private void OnRootCharacterReceived(UIElement sender, CharacterReceivedRoutedEventArgs args)
    {
        if (args.Character != ':')
        {
            return;
        }

        var focused = FocusManager.GetFocusedElement(RootGrid.XamlRoot);
        if (focused is TextBox || focused is RichEditBox || focused is PasswordBox)
        {
            return;
        }

        _layout.OpenCommandPalette(":");
        args.Handled = true;
    }

    private void OnStorePropertyChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (!DispatcherQueue.HasThreadAccess)
        {
            DispatcherQueue.TryEnqueue(() => HandleStorePropertyChanged(e.PropertyName));
            return;
        }
        HandleStorePropertyChanged(e.PropertyName);
    }

    private void OnStoreFilterUpdated()
    {
        if (!DispatcherQueue.HasThreadAccess)
        {
            DispatcherQueue.TryEnqueue(RefreshAllViews);
            return;
        }
        RefreshAllViews();
    }

    private void HandleStorePropertyChanged(string? propertyName)
    {
        if (propertyName is nameof(WorkspaceStore.DraftTitle) or nameof(WorkspaceStore.DraftContent))
        {
            if (!_isUpdatingDraftFromUi)
            {
                _isSyncingUi = true;
                try
                {
                    if (!string.Equals(TitleTextBox.Text, _store.DraftTitle, StringComparison.Ordinal))
                    {
                        TitleTextBox.Text = _store.DraftTitle;
                    }
                    if (!string.Equals(ContentTextBox.Text, _store.DraftContent, StringComparison.Ordinal))
                    {
                        ContentTextBox.Text = _store.DraftContent;
                    }
                }
                finally
                {
                    _isSyncingUi = false;
                }
            }
            return;
        }

        if (propertyName == nameof(WorkspaceStore.HasUnsavedChanges))
        {
            SaveButton.Content = _store.HasUnsavedChanges ? "Save*" : "Save";
            return;
        }

        RefreshAllViews();
    }

    private async void OnLayoutPropertyChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName is nameof(WorkspaceLayoutState.IsSidebarVisible)
            or nameof(WorkspaceLayoutState.IsInspectorVisible)
            or nameof(WorkspaceLayoutState.Breakpoint))
        {
            ApplyLayoutVisibility();
            return;
        }

        if (e.PropertyName == nameof(WorkspaceLayoutState.IsCommandPaletteOpen) && _layout.IsCommandPaletteOpen)
        {
            await ShowCommandPaletteDialogAsync();
            return;
        }

        if (e.PropertyName == nameof(WorkspaceLayoutState.IsQuickCaptureOpen) && _layout.IsQuickCaptureOpen)
        {
            await ShowQuickCaptureDialogAsync();
            return;
        }

        if (e.PropertyName == nameof(WorkspaceLayoutState.IsNewFolderDialogOpen) && _layout.IsNewFolderDialogOpen)
        {
            await ShowNewFolderDialogAsync();
        }
    }

    private void ApplyLayoutVisibility()
    {
        if (_layout.Breakpoint == WorkspaceBreakpoint.Narrow)
        {
            var showSidebar = _layout.IsSidebarVisible;
            SidebarPanel.Visibility = showSidebar ? Visibility.Visible : Visibility.Collapsed;
            SidebarColumn.Width = showSidebar ? new GridLength(1, GridUnitType.Star) : new GridLength(0);
            ListColumn.Width = !showSidebar && _store.SelectedItemDetail is null
                ? new GridLength(1, GridUnitType.Star)
                : !showSidebar ? new GridLength(240) : new GridLength(0);
            EditorColumn.Width = !showSidebar ? new GridLength(1, GridUnitType.Star) : new GridLength(0);
            InspectorPanel.Visibility = Visibility.Collapsed;
            InspectorColumn.Width = new GridLength(0);
            return;
        }

        SidebarPanel.Visibility = _layout.IsSidebarVisible ? Visibility.Visible : Visibility.Collapsed;
        SidebarColumn.Width = _layout.IsSidebarVisible ? new GridLength(240) : new GridLength(0);
        ListColumn.Width = new GridLength(300);
        EditorColumn.Width = new GridLength(1, GridUnitType.Star);
        InspectorPanel.Visibility = _layout.IsInspectorVisible ? Visibility.Visible : Visibility.Collapsed;
        InspectorColumn.Width = _layout.IsInspectorVisible ? new GridLength(280) : new GridLength(0);
    }

    private void RefreshAllViews()
    {
        _isSyncingUi = true;
        try
        {
            RefreshSidebarCollections();
            RefreshItemLists();
            RefreshEditorAndInspector();
            RefreshStatusChrome();
        }
        finally
        {
            _isSyncingUi = false;
        }
    }

    private void RefreshSidebarCollections()
    {
        FoldersListView.Items.Clear();
        foreach (var folder in _store.Folders)
        {
            FoldersListView.Items.Add(new FolderRow(folder));
        }

        TagsListView.Items.Clear();
        foreach (var tag in _store.Tags)
        {
            TagsListView.Items.Add(new TagRow(tag));
        }
    }

    private void RefreshItemLists()
    {
        var isSearching = !string.IsNullOrWhiteSpace(_store.SearchQuery);
        ItemsListView.Visibility = isSearching ? Visibility.Collapsed : Visibility.Visible;
        SearchHitsListView.Visibility = isSearching ? Visibility.Visible : Visibility.Collapsed;

        ItemsListView.Items.Clear();
        foreach (var item in _store.Items)
        {
            ItemsListView.Items.Add(new ItemRow(item));
        }

        SearchHitsListView.Items.Clear();
        foreach (var hit in _store.SearchHits)
        {
            SearchHitsListView.Items.Add(new SearchHitRow(hit));
        }

        if (_store.SelectedItemDetail is { } detail)
        {
            foreach (var obj in ItemsListView.Items)
            {
                if (obj is ItemRow row && row.Item.Id == detail.Item.Id)
                {
                    ItemsListView.SelectedItem = row;
                    break;
                }
            }
        }
    }

    private void RefreshEditorAndInspector()
    {
        if (!string.Equals(TitleTextBox.Text, _store.DraftTitle, StringComparison.Ordinal))
        {
            TitleTextBox.Text = _store.DraftTitle;
        }
        if (!string.Equals(ContentTextBox.Text, _store.DraftContent, StringComparison.Ordinal))
        {
            ContentTextBox.Text = _store.DraftContent;
        }

        var hasItem = _store.SelectedItemDetail is not null;
        TitleTextBox.IsEnabled = hasItem;
        ContentTextBox.IsEnabled = hasItem;
        SaveButton.IsEnabled = hasItem;
        SaveButton.Content = _store.HasUnsavedChanges ? "Save*" : "Save";
        PinButton.IsEnabled = hasItem;
        DeleteButton.IsEnabled = hasItem;

        if (_store.SelectedItemDetail is { } detail)
        {
            PinButton.Content = detail.Item.Pinned ? "Unpin" : "Pin";
            InspectorKindText.Text = $"Kind: {ItemDisplayHelpers.GetKindLabel(detail.Item.Kind)}";
            InspectorRevisionText.Text = $"Revision: {detail.Item.Revision} ({_store.SelectedRevisions.Count} saved)";
            var tagText = detail.Tags.Count == 0
                ? "None"
                : string.Join(", ", detail.Tags.Select(t => $"#{t.Name}"));
            InspectorTagsText.Text = $"Tags: {tagText}";
            InspectorBacklinksText.Text = $"Backlinks: {detail.Backlinks.Count}";
        }
        else
        {
            PinButton.Content = "Pin";
            InspectorKindText.Text = "Kind: --";
            InspectorRevisionText.Text = "Revision: --";
            InspectorTagsText.Text = "Tags: --";
            InspectorBacklinksText.Text = "Backlinks: 0";
        }

        InspectorOutboxText.Text = $"Outbox pending: {_store.OutboxPendingCount}";

        if (_store.ActiveConflict is { } conflict)
        {
            ConflictInfoBar.Message = $"Local rev {conflict.LocalBaseRevision} vs stored rev {conflict.StoredRevision}. Draft preserved.";
            ConflictInfoBar.IsOpen = true;
        }
        else
        {
            ConflictInfoBar.IsOpen = false;
        }
    }

    private void RefreshStatusChrome()
    {
        ScopeHeaderText.Text = _store.FilterMode switch
        {
            SidebarFilterMode.Pinned => "Pinned",
            SidebarFilterMode.Tag => $"#{_store.SelectedTagName}",
            SidebarFilterMode.Folder => _store.Folders.FirstOrDefault(f => f.Id == _store.SelectedFolderId)?.Name ?? "Folder",
            _ => "All Items"
        };

        SyncStatusText.Text = _store.SyncStatusMessage ?? "Local ready";
        ColdStartText.Text = _store.LastColdStartMetrics is { } m
            ? $"Cold start: {m.ElapsedMs:F1} ms ({m.RecentItemCount} items)"
            : "Cold start: -- ms";
    }

    private void OnToggleSidebarClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("nav.toggle_sidebar");

    private void OnToggleInspectorClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("nav.toggle_inspector");

    private void OnNewNoteClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("item.new");

    private void OnQuickCaptureClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("item.quick_capture");

    private void OnNewFolderClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("folder.new");

    private void OnCommandPaletteClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("nav.command_palette");

    private void OnSyncClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("sync.trigger");

    private void OnSaveClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("item.save");

    private void OnPinClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("item.pin_toggle");

    private void OnDeleteClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("item.delete");

    private void OnKeepConflictDraftClick(object sender, RoutedEventArgs e) =>
        _store.ResolveConflictKeepLocalDraft();

    private void OnSelectAllItemsClick(object sender, RoutedEventArgs e)
    {
        _store.SelectAllItems();
    }

    private void OnSelectPinnedClick(object sender, RoutedEventArgs e)
    {
        _dispatcher.SelectPinnedFilter();
    }

    private void OnFolderSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_isSyncingUi)
        {
            return;
        }
        if (FoldersListView.SelectedItem is FolderRow row)
        {
            _dispatcher.SelectFolder(row.Folder.Id);
        }
    }

    private void OnTagSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_isSyncingUi)
        {
            return;
        }
        if (TagsListView.SelectedItem is TagRow row)
        {
            _dispatcher.SelectTag(row.Tag.Name);
        }
    }

    private void OnKindFilterChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_isSyncingUi)
        {
            return;
        }
        if (KindFilterCombo.SelectedItem is KindChoice choice)
        {
            _store.SelectKindFilter(choice.Kind);
        }
    }

    private void OnSearchTextChanged(object sender, TextChangedEventArgs e)
    {
        if (_isSyncingUi)
        {
            return;
        }
        _store.PerformSearch(SearchBox.Text);
    }

    private void OnItemSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_isSyncingUi)
        {
            return;
        }
        if (ItemsListView.SelectedItem is ItemRow row)
        {
            _store.SelectItem(row.Item.Id);
        }
    }

    private void OnSearchHitSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_isSyncingUi)
        {
            return;
        }
        if (SearchHitsListView.SelectedItem is SearchHitRow row)
        {
            _store.SelectItem(row.Hit.ItemId);
        }
    }

    private void OnDraftChanged(object sender, TextChangedEventArgs e)
    {
        if (_isSyncingUi)
        {
            return;
        }
        _isUpdatingDraftFromUi = true;
        try
        {
            _store.UpdateDraft(TitleTextBox.Text, ContentTextBox.Text);
        }
        finally
        {
            _isUpdatingDraftFromUi = false;
        }
    }

    private async Task ShowCommandPaletteDialogAsync()
    {
        if (_dialogOpen || RootGrid.XamlRoot is null)
        {
            return;
        }
        _dialogOpen = true;
        try
        {
            var queryBox = new TextBox
            {
                PlaceholderText = "Type a command...",
                Text = _layout.CommandPaletteQuery
            };
            var commandList = new ListView
            {
                Height = 280,
                SelectionMode = ListViewSelectionMode.Single
            };

            void ReloadList()
            {
                commandList.Items.Clear();
                foreach (var entry in CommandPaletteEngine.Filter(_commandCatalog, queryBox.Text))
                {
                    commandList.Items.Add(new CommandRow(entry));
                }
                if (commandList.Items.Count > 0)
                {
                    commandList.SelectedIndex = 0;
                }
            }

            queryBox.TextChanged += (_, _) => ReloadList();
            ReloadList();

            var panel = new StackPanel { Spacing = 8 };
            panel.Children.Add(queryBox);
            panel.Children.Add(commandList);

            var dialog = new ContentDialog
            {
                XamlRoot = RootGrid.XamlRoot,
                Title = "Command Palette",
                Content = panel,
                PrimaryButtonText = "Run",
                CloseButtonText = "Cancel",
                DefaultButton = ContentDialogButton.Primary
            };

            var result = await dialog.ShowAsync();
            if (result == ContentDialogResult.Primary && commandList.SelectedItem is CommandRow selected)
            {
                _layout.CloseCommandPalette();
                _dispatcher.Execute(selected.Entry.Id);
                return;
            }
            _layout.CloseCommandPalette();
        }
        finally
        {
            _dialogOpen = false;
        }
    }

    private async Task ShowQuickCaptureDialogAsync()
    {
        if (_dialogOpen || RootGrid.XamlRoot is null)
        {
            return;
        }
        _dialogOpen = true;
        try
        {
            var kindCombo = new ComboBox
            {
                HorizontalAlignment = HorizontalAlignment.Stretch
            };
            foreach (var option in ItemDisplayHelpers.DefaultCaptureKinds)
            {
                kindCombo.Items.Add(option);
            }
            kindCombo.SelectedIndex = 0;

            var inputBox = new TextBox
            {
                AcceptsReturn = true,
                TextWrapping = TextWrapping.Wrap,
                Height = 160,
                PlaceholderText = "First line becomes title..."
            };

            var panel = new StackPanel { Spacing = 8 };
            panel.Children.Add(kindCombo);
            panel.Children.Add(inputBox);

            var dialog = new ContentDialog
            {
                XamlRoot = RootGrid.XamlRoot,
                Title = "Quick Capture",
                Content = panel,
                PrimaryButtonText = "Capture",
                CloseButtonText = "Cancel",
                DefaultButton = ContentDialogButton.Primary
            };

            var result = await dialog.ShowAsync();
            if (result == ContentDialogResult.Primary && kindCombo.SelectedItem is CaptureKindOption selectedKind)
            {
                _dispatcher.SubmitQuickCapture(inputBox.Text, selectedKind.Kind);
            }
            _layout.CloseQuickCapture();
        }
        finally
        {
            _dialogOpen = false;
        }
    }

    private async Task ShowNewFolderDialogAsync()
    {
        if (_dialogOpen || RootGrid.XamlRoot is null)
        {
            return;
        }
        _dialogOpen = true;
        try
        {
            var nameBox = new TextBox
            {
                PlaceholderText = "Folder name"
            };
            var dialog = new ContentDialog
            {
                XamlRoot = RootGrid.XamlRoot,
                Title = "New Folder",
                Content = nameBox,
                PrimaryButtonText = "Create",
                CloseButtonText = "Cancel",
                DefaultButton = ContentDialogButton.Primary
            };

            var result = await dialog.ShowAsync();
            if (result == ContentDialogResult.Primary && !string.IsNullOrWhiteSpace(nameBox.Text))
            {
                _store.CreateFolder(nameBox.Text);
            }
            _layout.CloseNewFolderDialog();
        }
        finally
        {
            _dialogOpen = false;
        }
    }

    private sealed record KindChoice(FfiItemKind? Kind, string Label)
    {
        public override string ToString() => Label;
    }

    private sealed record FolderRow(FfiFolder Folder)
    {
        public override string ToString() => Folder.IsVault ? $"{Folder.Name} [Vault]" : Folder.Name;
    }

    private sealed record TagRow(FfiTag Tag)
    {
        public override string ToString() => $"#{Tag.Name}";
    }

    private sealed record ItemRow(FfiItem Item)
    {
        public override string ToString()
        {
            var pin = Item.Pinned ? "* " : string.Empty;
            var badge = ItemDisplayHelpers.GetKindShortBadge(Item.Kind);
            return $"{pin}{ItemDisplayHelpers.GetDisplayTitle(Item)} [{badge}]";
        }
    }

    private sealed record SearchHitRow(FfiSearchHit Hit)
    {
        public override string ToString() => $"{Hit.Title} — {Hit.Snippet}";
    }

    private sealed record CommandRow(PaletteCommandEntry Entry)
    {
        public override string ToString() => string.IsNullOrEmpty(Entry.ShortcutHint)
            ? $"{Entry.Title} ({Entry.Category})"
            : $"{Entry.Title} [{Entry.ShortcutHint}]";
    }
}

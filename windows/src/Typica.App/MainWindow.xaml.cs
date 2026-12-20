using System.ComponentModel;
using System.Runtime.InteropServices.WindowsRuntime;
using Microsoft.UI.Input;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Typica.App.Share;
using Typica.App.Theme;
using Typica.Core;
using Typica.Core.Editor;
using Typica.Core.Ffi;
using Typica.Core.Share;
using Windows.Graphics;
using Windows.Storage;
using Windows.Storage.Pickers;
using Windows.System;
using Windows.UI;
using Windows.UI.Core;
using WinRT.Interop;

namespace Typica.App;

public sealed partial class MainWindow : Window
{
    private readonly TypicaWorkspaceBridge _bridge;
    private readonly WorkspaceStore _store;
    private readonly WorkspaceLayoutState _layout;
    private readonly SyncHubCoordinator _syncCoordinator;
    private readonly WorkspaceCommandDispatcher _dispatcher;
    private readonly EditorSessionCoordinator _editorCoordinator;
    private readonly IReadOnlyList<PaletteCommandEntry> _commandCatalog;

    private ContentDialog? _activeModalDialog;
    private ContentDialog? _activeGraphDialog;
    private KnowledgeGraphControl? _activeGraphControl;
    private ContentDialog? _activeOrganizationDialog;
    private OrganizationControl? _activeOrganizationControl;
    private ContentDialog? _activeKeymapStudioDialog;
    private KeymapStudioControl? _activeKeymapStudioControl;
    private string? _lastAiInspectedItemId;
    private bool _lastAiInspectedSyncConfigured;
    private bool _lastAiInspectedGlobalPolicyEnabled = true;
    private bool _wasInspectorVisibleForAi;
    private bool _lastAiPolicySyncConfigured;
    private bool _wasInspectorVisibleForAiPolicy;
    private bool _isSyncingUi;
    private bool _isUpdatingDraftFromUi;
    private bool _isRevealingSelection;
    private bool _dialogOpen;
    private bool _isClosed;
    private Brush? _splitActiveBorderBrush;
    private Brush? _splitInactiveBorderBrush;

    public MainWindow(
        TypicaWorkspaceBridge bridge,
        WorkspaceStore store,
        WorkspaceLayoutState layout,
        SyncHubCoordinator syncCoordinator,
        string? securityConfigDirectory = null)
    {
        _bridge = bridge ?? throw new ArgumentNullException(nameof(bridge));
        _store = store ?? throw new ArgumentNullException(nameof(store));
        _layout = layout ?? throw new ArgumentNullException(nameof(layout));
        _syncCoordinator = syncCoordinator ?? throw new ArgumentNullException(nameof(syncCoordinator));
        _commandCatalog = CommandPaletteEngine.BuildCatalog();
        _editorCoordinator = new EditorSessionCoordinator(_bridge, _store);
        _dispatcher = new WorkspaceCommandDispatcher(
            _store,
            _layout,
            FocusSearchBox,
            () => _ = OpenThemeStudioAsync(),
            () => _ = OpenSecurityCenterAsync(),
            () => _securityCoordinator?.LockWorkspace(Typica.Core.Security.LockReason.UserInitiated),
            () => _securityCoordinator?.LockVault(),
            () => IsAppLocked);

        InitializeComponent();
        Title = "Typica";
        AppWindow.Resize(new SizeInt32(1320, 840));
        ContentViewerHost.ConfigureEditorHost(
            onWorkspaceCommand: commandId => _ = _dispatcher.Execute(commandId),
            hwndProvider: () => _isClosed ? IntPtr.Zero : WindowNative.GetWindowHandle(this),
            onSelectionChanged: OnViewerSelectionChanged);
        InactiveViewerHost.ConfigureEditorHost(
            onWorkspaceCommand: null,
            hwndProvider: () => _isClosed ? IntPtr.Zero : WindowNative.GetWindowHandle(this));
        BacklinksRevisionsPanel.AttachCoordinator(_editorCoordinator);

        PopulateKindFilters();
        PopulateSearchModes();
        RegisterKeyboardAccelerators();

        _store.SetUiDispatcher(DispatchToUiThread);
        _store.PropertyChanged += OnStorePropertyChanged;
        _store.FilterUpdated += OnStoreFilterUpdated;
        _store.KeymapChanged += OnStoreKeymapChanged;
        _layout.PropertyChanged += OnLayoutPropertyChanged;
        _layout.FindReplace.PropertyChanged += OnFindReplacePropertyChanged;
        Closed += OnWindowClosed;

        InitializeThemeSupport();
        InitializeSecuritySupport(securityConfigDirectory);
        ContentViewerHost.ConfigureEditorHost(
            onWorkspaceCommand: commandId => _ = _dispatcher.Execute(commandId),
            hwndProvider: () => _isClosed ? IntPtr.Zero : WindowNative.GetWindowHandle(this),
            keymapMode: _store.KeymapMode,
            keymapOverridesJson: _store.KeymapOverridesJson,
            keymapOverridesLocallyApproved: _store.IsActiveKeymapOverridesLocallyApproved,
            presentationMode: _layout.EditorPresentationMode,
            onPresentationModeChanged: mode => _layout.EditorPresentationMode = mode,
            onSelectionChanged: OnViewerSelectionChanged);
        InactiveViewerHost.ConfigureEditorHost(
            onWorkspaceCommand: null,
            hwndProvider: () => _isClosed ? IntPtr.Zero : WindowNative.GetWindowHandle(this),
            keymapMode: _store.KeymapMode,
            keymapOverridesJson: _store.KeymapOverridesJson,
            keymapOverridesLocallyApproved: _store.IsActiveKeymapOverridesLocallyApproved,
            presentationMode: _layout.EditorPresentationMode);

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

    private void PopulateSearchModes()
    {
        _isSyncingUi = true;
        try
        {
            SearchModeCombo.Items.Clear();
            SearchModeCombo.Items.Add(new SearchModeChoice(WorkspaceSearchMode.Local, "Local"));
            SearchModeCombo.Items.Add(new SearchModeChoice(WorkspaceSearchMode.Hybrid, "Hybrid"));
            SearchModeCombo.Items.Add(new SearchModeChoice(WorkspaceSearchMode.Semantic, "Semantic"));
            SearchModeCombo.SelectedIndex = 0;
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
        AddAccelerator(VirtualKey.Number1, VirtualKeyModifiers.Control, "nav.focus_sidebar");
        AddAccelerator(VirtualKey.Number2, VirtualKeyModifiers.Control, "nav.focus_list");
        AddAccelerator(VirtualKey.Number3, VirtualKeyModifiers.Control, "nav.focus_editor");
        AddAccelerator(VirtualKey.Number4, VirtualKeyModifiers.Control, "nav.focus_inspector");
        AddAccelerator(VirtualKey.Left, VirtualKeyModifiers.Menu, "nav.back");
        AddAccelerator(VirtualKey.Right, VirtualKeyModifiers.Menu, "nav.forward");
        AddAccelerator(VirtualKey.Tab, VirtualKeyModifiers.Control, "nav.next_tab");
        AddAccelerator(VirtualKey.Tab, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, "nav.prev_tab");
        AddAccelerator(VirtualKey.W, VirtualKeyModifiers.Control, "nav.close_tab");
        AddAccelerator(VirtualKey.F, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, "nav.search");
        AddAccelerator(VirtualKey.F, VirtualKeyModifiers.Control, "editor.find");
        AddAccelerator(VirtualKey.H, VirtualKeyModifiers.Control, "editor.replace");
        AddAccelerator(VirtualKey.F3, VirtualKeyModifiers.None, "editor.find_next");
        AddAccelerator(VirtualKey.F3, VirtualKeyModifiers.Shift, "editor.find_prev");
        AddAccelerator(VirtualKey.E, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, "editor.toggle_preview");
        AddAccelerator((VirtualKey)220, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, "editor.toggle_split");
        AddAccelerator(VirtualKey.H, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, "item.revisions");
        AddAccelerator(VirtualKey.G, VirtualKeyModifiers.Control, "graph.open");
        AddAccelerator(VirtualKey.N, VirtualKeyModifiers.Control, "item.new");
        AddAccelerator(VirtualKey.N, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, "item.quick_capture");
        AddAccelerator(VirtualKey.S, VirtualKeyModifiers.Control, "item.save");
        AddAccelerator(VirtualKey.R, VirtualKeyModifiers.Control, "emacs.isearch_backward");
        AddAccelerator(VirtualKey.M, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, "folder.new");
        AddAccelerator(VirtualKey.S, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, "sync.trigger");
        AddAccelerator(VirtualKey.T, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, "app.theme_studio");
        AddAccelerator(VirtualKey.U, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, "app.security_center");
        AddAccelerator(VirtualKey.L, VirtualKeyModifiers.Control | VirtualKeyModifiers.Shift, "app.lock_workspace");
    }

    private void AddAccelerator(VirtualKey key, VirtualKeyModifiers modifiers, string commandId)
    {
        var accelerator = new KeyboardAccelerator { Key = key, Modifiers = modifiers };
        accelerator.Invoked += (_, args) =>
        {
            var isRichEditFocused = RootGrid.XamlRoot is not null
                && FocusManager.GetFocusedElement(RootGrid.XamlRoot) is RichEditBox;
            var resolved = WorkspaceCommandDispatcher.ResolveAcceleratorCommand(
                commandId,
                _store.KeymapMode,
                isRichEditFocused,
                _dialogOpen);
            if (resolved is null)
            {
                args.Handled = false;
                return;
            }
            args.Handled = _dispatcher.Execute(resolved);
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
        if (IsAppLocked || args.Character != ':')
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

    private Task DispatchToUiThreadAsync(Action action)
    {
        if (_isClosed)
        {
            return Task.CompletedTask;
        }
        if (DispatcherQueue.HasThreadAccess)
        {
            action();
            return Task.CompletedTask;
        }
        var tcs = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        if (!DispatcherQueue.TryEnqueue(() =>
        {
            try
            {
                if (!_isClosed)
                {
                    action();
                }
                tcs.TrySetResult();
            }
            catch (Exception ex)
            {
                tcs.TrySetException(ex);
            }
        }))
        {
            tcs.TrySetResult();
        }
        return tcs.Task;
    }

    private void DispatchToUiThread(Action action)
    {
        if (_isClosed)
        {
            return;
        }
        if (DispatcherQueue.HasThreadAccess)
        {
            action();
            return;
        }
        DispatcherQueue.TryEnqueue(() =>
        {
            if (!_isClosed)
            {
                action();
            }
        });
    }

    private void OnWindowClosed(object sender, WindowEventArgs args)
    {
        _isClosed = true;
        _syncCoordinator.CancelWatchLoop();
        _store.KeymapChanged -= OnStoreKeymapChanged;
        _layout.PropertyChanged -= OnLayoutPropertyChanged;
        _layout.FindReplace.PropertyChanged -= OnFindReplacePropertyChanged;
        _store.SetUiDispatcher(null);
        ContentViewerHost.Clear();
        InactiveViewerHost.Clear();
    }

    private void OnStoreKeymapChanged(FfiKeymapMode mode, string? overridesJson)
    {
        var locallyApproved = _store.IsActiveKeymapOverridesLocallyApproved;
        DispatchToUiThread(() =>
        {
            ContentViewerHost.SetKeymapConfig(mode, overridesJson, locallyApproved);
            InactiveViewerHost.SetKeymapConfig(mode, overridesJson, locallyApproved);
        });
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
                    var nextTitle = IsContentProtected ? string.Empty : _store.DraftTitle;
                    var nextContent = IsContentProtected ? string.Empty : _store.DraftContent;
                    if (!string.Equals(TitleTextBox.Text, nextTitle, StringComparison.Ordinal))
                    {
                        TitleTextBox.Text = nextTitle;
                    }
                    if (IsContentProtected || _store.SelectedItemDetail is null)
                    {
                        ContentViewerHost.Clear();
                    }
                    else if (_store.SelectedItemDetail is { } detail)
                    {
                        ContentViewerHost.DisplayItem(detail, nextContent, _bridge, OnViewerDraftChanged);
                    }
                    if (_layout.IsSplitActive)
                    {
                        RefreshSplitPanes();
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

        if (propertyName is nameof(WorkspaceStore.SearchHits)
            or nameof(WorkspaceStore.SearchQuery)
            or nameof(WorkspaceStore.SearchMode)
            or nameof(WorkspaceStore.IsSearching)
            or nameof(WorkspaceStore.SearchNotice)
            or nameof(WorkspaceStore.SearchUsedModeLabel))
        {
            RefreshSearchListSafe();
            return;
        }

        if (propertyName is nameof(WorkspaceStore.AiGlobalPolicy)
            or nameof(WorkspaceStore.IsAiGlobalEnabled))
        {
            RefreshAiInspectorSafe();
            MaybeAutoRefreshAiStatus();
            return;
        }

        if (propertyName is nameof(WorkspaceStore.AiIndexStatus)
            or nameof(WorkspaceStore.IsLoadingAiStatus)
            or nameof(WorkspaceStore.IsReindexingAi)
            or nameof(WorkspaceStore.AiStatusMessage)
            or nameof(WorkspaceStore.AiStatusError)
            or nameof(WorkspaceStore.IsLoadingAiGlobalPolicy)
            or nameof(WorkspaceStore.IsUpdatingAiGlobalPolicy)
            or nameof(WorkspaceStore.AiGlobalPolicyMessage)
            or nameof(WorkspaceStore.AiGlobalPolicyError)
            or nameof(WorkspaceStore.AiGlobalPolicyConflict))
        {
            RefreshAiInspectorSafe();
            return;
        }

        if (propertyName == nameof(WorkspaceStore.LastError))
        {
            RefreshErrorBanner();
            return;
        }

        if (propertyName == nameof(WorkspaceStore.PendingRemoteKeymapOverrides))
        {
            RefreshRemoteKeymapApprovalBanner();
            RefreshExportButtonState();
            return;
        }

        if (propertyName == nameof(WorkspaceStore.SelectedRevisions))
        {
            if (!IsContentProtected && _store.SelectedItemDetail is { } revDetail)
            {
                InspectorRevisionText.Text = $"Revision: {revDetail.Item.Revision} ({_store.SelectedRevisions.Count} saved)";
                BacklinksRevisionsPanel.Refresh();
            }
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
            if (e.PropertyName == nameof(WorkspaceLayoutState.IsInspectorVisible))
            {
                MaybeAutoRefreshAiStatus();
            }
            return;
        }

        if (e.PropertyName is nameof(WorkspaceLayoutState.CanNavigateBack)
            or nameof(WorkspaceLayoutState.CanNavigateForward))
        {
            RefreshNavigationButtons();
            return;
        }

        if (e.PropertyName is nameof(WorkspaceLayoutState.OpenTabItemIds)
            or nameof(WorkspaceLayoutState.TabTitlesByItemId)
            or nameof(WorkspaceLayoutState.SelectedItemId))
        {
            RefreshWorkspaceTabs();
            return;
        }

        if (e.PropertyName is nameof(WorkspaceLayoutState.FocusRequestToken)
            or nameof(WorkspaceLayoutState.FocusedPane))
        {
            ApplyPaneFocus();
            return;
        }

        if (e.PropertyName == nameof(WorkspaceLayoutState.SelectionRestoreToken))
        {
            ApplyRestoredEditorSelection();
            return;
        }

        if (e.PropertyName is nameof(WorkspaceLayoutState.EditorPresentationMode))
        {
            ContentViewerHost.SetMarkdownPresentationMode(_layout.EditorPresentationMode);
            InactiveViewerHost.SetMarkdownPresentationMode(_layout.EditorPresentationMode);
            RefreshMarkdownModeBar();
            return;
        }

        if (e.PropertyName is nameof(WorkspaceLayoutState.SplitOrientation)
            or nameof(WorkspaceLayoutState.ActiveSplitPaneIndex)
            or nameof(WorkspaceLayoutState.PrimaryPaneItemId)
            or nameof(WorkspaceLayoutState.SecondaryPaneItemId))
        {
            RefreshSplitPanes();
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
            return;
        }

        if (e.PropertyName == nameof(WorkspaceLayoutState.IsShareDialogOpen) && _layout.IsShareDialogOpen)
        {
            await ShowPublicShareDialogAsync();
            return;
        }

        if (e.PropertyName == nameof(WorkspaceLayoutState.IsExportDialogOpen) && _layout.IsExportDialogOpen)
        {
            await ShowItemExportDialogAsync();
            return;
        }

        if (e.PropertyName == nameof(WorkspaceLayoutState.IsGraphDialogOpen) && _layout.IsGraphDialogOpen)
        {
            await ShowKnowledgeGraphDialogAsync();
            return;
        }

        if (e.PropertyName == nameof(WorkspaceLayoutState.IsOrganizationDialogOpen) && _layout.IsOrganizationDialogOpen)
        {
            await ShowOrganizationDialogAsync();
            return;
        }

        if (e.PropertyName == nameof(WorkspaceLayoutState.IsKeymapStudioDialogOpen) && _layout.IsKeymapStudioDialogOpen)
        {
            await ShowKeymapStudioDialogAsync();
        }
    }

    private void ApplyLayoutVisibility()
    {
        if (_layout.Breakpoint == WorkspaceBreakpoint.Narrow)
        {
            var showSidebar = _layout.IsSidebarVisible;
            var showInspector = !showSidebar && _layout.IsInspectorVisible;
            SidebarPanel.Visibility = showSidebar ? Visibility.Visible : Visibility.Collapsed;
            SidebarColumn.Width = showSidebar ? new GridLength(1, GridUnitType.Star) : new GridLength(0);
            ListColumn.Width = !showSidebar && !showInspector && _store.SelectedItemDetail is null
                ? new GridLength(1, GridUnitType.Star)
                : !showSidebar && !showInspector ? new GridLength(240) : new GridLength(0);
            EditorColumn.Width = !showSidebar && !showInspector ? new GridLength(1, GridUnitType.Star) : new GridLength(0);
            InspectorPanel.Visibility = showInspector ? Visibility.Visible : Visibility.Collapsed;
            InspectorColumn.Width = showInspector ? new GridLength(1, GridUnitType.Star) : new GridLength(0);
            return;
        }

        SidebarPanel.Visibility = _layout.IsSidebarVisible ? Visibility.Visible : Visibility.Collapsed;
        SidebarColumn.Width = _layout.IsSidebarVisible ? new GridLength(240) : new GridLength(0);
        ListColumn.Width = new GridLength(300);
        EditorColumn.Width = new GridLength(1, GridUnitType.Star);
        InspectorPanel.Visibility = _layout.IsInspectorVisible ? Visibility.Visible : Visibility.Collapsed;
        InspectorColumn.Width = _layout.IsInspectorVisible ? new GridLength(280) : new GridLength(0);
    }

    private void ApplyPaneFocus()
    {
        if (IsContentProtected || _layout.FocusedPane is not { } pane)
        {
            return;
        }

        ApplyLayoutVisibility();

        switch (pane)
        {
            case WorkspacePaneFocus.Sidebar:
                if (FoldersListView.Items.Count > 0)
                {
                    FoldersListView.Focus(FocusState.Programmatic);
                }
                else
                {
                    AllNotesFilterButton.Focus(FocusState.Programmatic);
                }
                break;

            case WorkspacePaneFocus.List:
                if (_layout.IsSearchFocused)
                {
                    SearchBox.Focus(FocusState.Programmatic);
                }
                else if (SearchHitsListView.Visibility == Visibility.Visible)
                {
                    SearchHitsListView.Focus(FocusState.Programmatic);
                }
                else if (ItemsListView.Items.Count > 0)
                {
                    ItemsListView.Focus(FocusState.Programmatic);
                }
                else
                {
                    KindFilterCombo.Focus(FocusState.Programmatic);
                }
                break;

            case WorkspacePaneFocus.Editor:
                if (_layout.IsEditorFocused
                    && _store.SelectedItemDetail is { } detail
                    && !detail.Item.DecryptionLocked
                    && detail.Item.DeletedAt is null)
                {
                    if (!ContentViewerHost.FocusEditor())
                    {
                        TitleTextBox.Focus(FocusState.Programmatic);
                    }
                }
                else if (TitleTextBox.IsEnabled)
                {
                    TitleTextBox.Focus(FocusState.Programmatic);
                }
                break;

            case WorkspacePaneFocus.Inspector:
                if (InspectorFolderCombo.IsEnabled)
                {
                    InspectorFolderCombo.Focus(FocusState.Programmatic);
                }
                else
                {
                    GlobalAiIndexingToggle.Focus(FocusState.Programmatic);
                }
                break;
        }
    }

    private bool IsContentProtected => IsAppLocked || _store.IsVaultLockedScreenActive;

    private void RefreshAllViews()
    {
        _isSyncingUi = true;
        try
        {
            var isAppLocked = IsAppLocked;
            var isVaultLocked = !isAppLocked && _store.IsVaultLockedScreenActive;
            var isLocked = IsContentProtected;
            VaultLockedOverlay.Visibility = isVaultLocked ? Visibility.Visible : Visibility.Collapsed;
            WorkspaceContentGrid.Visibility = isLocked ? Visibility.Collapsed : Visibility.Visible;
            SearchBox.IsEnabled = !isLocked;
            SearchModeCombo.IsEnabled = !isLocked;
            NewNoteButton.IsEnabled = !isLocked;
            QuickCaptureButton.IsEnabled = !isLocked;
            ImportFileButton.IsEnabled = !isLocked;
            NewFolderButton.IsEnabled = !isLocked;
            OrganizeButton.IsEnabled = !isLocked;
            TrashFilterButton.IsEnabled = !isLocked;
            GraphButton.IsEnabled = !isLocked;
            CommandPaletteButton.IsEnabled = !isAppLocked;
            WatchButton.IsEnabled = !isAppLocked
                && !_store.IsWatching
                && _store.SyncStatus != SyncStatusState.Syncing
                && _syncCoordinator.CurrentConfiguration is not null;
            SyncButton.IsEnabled = !isAppLocked;
            ThemeStudioButton.IsEnabled = !isAppLocked;
            KeymapStudioButton.IsEnabled = !isAppLocked;
            SecurityCenterButton.IsEnabled = !isAppLocked;
            LockWorkspaceButton.IsEnabled = !isAppLocked;

            if (!isVaultLocked)
            {
                VaultUnlockPasswordBox.Password = string.Empty;
                VaultUnlockErrorText.Text = string.Empty;
                VaultUnlockErrorText.Visibility = Visibility.Collapsed;
            }

            RefreshSidebarCollections();
            RefreshItemLists();
            RefreshEditorAndInspector();
            RefreshNavigationButtons();
            RefreshWorkspaceTabs();
            RefreshSplitPanes();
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
        TagsListView.Items.Clear();
        if (IsContentProtected)
        {
            return;
        }

        foreach (var folder in _store.Folders)
        {
            FoldersListView.Items.Add(new FolderRow(folder));
        }

        foreach (var tag in _store.Tags)
        {
            TagsListView.Items.Add(new TagRow(tag));
        }

        if (_store.TrashOnlyFilter)
        {
            TrashSummaryText.Text =
                $"Trash: {_store.Items.Count} item(s), {_store.DeletedFolders.Count} folder(s), {_store.DeletedTags.Count} tag(s)";
            TrashSummaryBar.Visibility = Visibility.Visible;
            PurgeTrashButton.IsEnabled = _store.Items.Count > 0
                || _store.DeletedFolders.Count > 0
                || _store.DeletedTags.Count > 0;
        }
        else
        {
            TrashSummaryBar.Visibility = Visibility.Collapsed;
            TrashSummaryText.Text = string.Empty;
        }
    }

    private void RefreshItemLists()
    {
        ItemsListView.Items.Clear();
        if (IsContentProtected)
        {
            SearchHitsListView.Items.Clear();
            ItemsListView.Visibility = Visibility.Collapsed;
            SearchHitsListView.Visibility = Visibility.Collapsed;
            return;
        }

        foreach (var item in _store.Items)
        {
            ItemsListView.Items.Add(new ItemRow(item));
        }

        RefreshSearchList();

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

    private void RefreshSearchListSafe()
    {
        _isSyncingUi = true;
        try
        {
            RefreshSearchList();
        }
        finally
        {
            _isSyncingUi = false;
        }
    }

    private void RefreshSearchList()
    {
        SearchModeCombo.SelectedIndex = _store.SearchMode switch
        {
            WorkspaceSearchMode.Hybrid => 1,
            WorkspaceSearchMode.Semantic => 2,
            _ => 0
        };
        SearchBox.PlaceholderText = _store.SearchMode switch
        {
            WorkspaceSearchMode.Hybrid => "Search Hybrid (FTS5 + Semantic)...",
            WorkspaceSearchMode.Semantic => "Search Semantic Vectors...",
            _ => "Search Local FTS5 & Vault..."
        };

        if (IsContentProtected)
        {
            SearchHitsListView.Items.Clear();
            ItemsListView.Visibility = Visibility.Collapsed;
            SearchHitsListView.Visibility = Visibility.Collapsed;
            SearchNoticeText.Visibility = Visibility.Collapsed;
            SearchNoticeText.Text = string.Empty;
            return;
        }

        var isSearching = !string.IsNullOrWhiteSpace(_store.SearchQuery);
        if (!isSearching && !string.IsNullOrEmpty(SearchBox.Text))
        {
            SearchBox.Text = string.Empty;
        }
        ItemsListView.Visibility = isSearching ? Visibility.Collapsed : Visibility.Visible;
        SearchHitsListView.Visibility = isSearching ? Visibility.Visible : Visibility.Collapsed;

        if (_store.IsSearching)
        {
            SearchNoticeText.Text = "Searching remote index...";
            SearchNoticeText.Visibility = Visibility.Visible;
        }
        else if (!string.IsNullOrWhiteSpace(_store.SearchNotice))
        {
            SearchNoticeText.Text = _store.SearchNotice;
            SearchNoticeText.Visibility = Visibility.Visible;
        }
        else
        {
            SearchNoticeText.Text = string.Empty;
            SearchNoticeText.Visibility = Visibility.Collapsed;
        }

        SearchHitsListView.Items.Clear();
        foreach (var hit in _store.SearchHits)
        {
            SearchHitsListView.Items.Add(new SearchHitRow(hit));
        }
    }

    private void RefreshEditorAndInspector()
    {
        if (IsContentProtected)
        {
            _layout.FindReplace.Clear(closeBar: true, clearQueries: IsAppLocked);
            TitleTextBox.Text = string.Empty;
            TitleTextBox.IsEnabled = false;
            ContentViewerHost.Clear();
            ContentViewerHost.IsEnabled = false;
            MarkdownModeBar.Visibility = Visibility.Collapsed;
            EditorFindReplaceBar.Visibility = Visibility.Collapsed;
            EditorReplaceRow.Visibility = Visibility.Collapsed;
            TrashItemBanner.Visibility = Visibility.Collapsed;
            SaveButton.IsEnabled = false;
            SaveButton.Content = "Save";
            PinButton.IsEnabled = false;
            PinButton.Content = "Pin";
            ShareButton.IsEnabled = false;
            ExportButton.IsEnabled = false;
            DeleteButton.IsEnabled = false;
            DeleteButton.Content = "Delete";
            InspectorKindText.Text = "Kind: --";
            InspectorRevisionText.Text = "Revision: --";
            InspectorFolderCombo.Items.Clear();
            InspectorFolderCombo.IsEnabled = false;
            InspectorTagsText.Text = "Tags: --";
            InspectorTagChipsPanel.Children.Clear();
            InspectorAddTagBox.Text = string.Empty;
            InspectorAddTagBox.IsEnabled = false;
            InspectorAddTagButton.IsEnabled = false;
            InspectorBacklinksText.Text = "Backlinks: 0";
            InspectorOutboxText.Text = "Outbox pending: --";
            ConflictInfoBar.IsOpen = false;
            StatusErrorInfoBar.IsOpen = false;
            RemoteKeymapApprovalBanner.Visibility = Visibility.Collapsed;
            BacklinksRevisionsPanel.Clear();
            BacklinksRevisionsPanel.Visibility = Visibility.Collapsed;
            RefreshAiInspector();
            return;
        }

        if (!_isUpdatingDraftFromUi && !string.Equals(TitleTextBox.Text, _store.DraftTitle, StringComparison.Ordinal))
        {
            TitleTextBox.Text = _store.DraftTitle;
        }

        var hasItem = _store.SelectedItemDetail is not null;
        var isTrashedItem = _store.SelectedItemDetail?.Item.DeletedAt is not null;
        TitleTextBox.IsEnabled = hasItem && !isTrashedItem;
        ContentViewerHost.IsEnabled = hasItem && !isTrashedItem;
        TrashItemBanner.Visibility = isTrashedItem ? Visibility.Visible : Visibility.Collapsed;
        SaveButton.IsEnabled = hasItem && !isTrashedItem;
        SaveButton.Content = _store.HasUnsavedChanges ? "Save*" : "Save";
        PinButton.IsEnabled = hasItem && !isTrashedItem;
        ShareButton.IsEnabled = hasItem && !isTrashedItem && _store.SelectedItemDetail?.Item.DecryptionLocked != true;
        RefreshExportButtonState();
        DeleteButton.IsEnabled = hasItem;
        DeleteButton.Content = isTrashedItem ? "Purge" : "Delete";

        PopulateInspectorFolderCombo(_store.SelectedItemDetail, isTrashedItem);

        if (_store.SelectedItemDetail is { } detail)
        {
            if (!_isUpdatingDraftFromUi || !ContentViewerHost.IsDisplayingItem(detail.Item.Id, detail.Item.Kind))
            {
                ContentViewerHost.DisplayItem(detail, _store.DraftContent, _bridge, OnViewerDraftChanged);
            }
            PinButton.Content = detail.Item.Pinned ? "Unpin" : "Pin";
            InspectorKindText.Text = $"Kind: {ItemDisplayHelpers.GetKindLabel(detail.Item.Kind)}";
            InspectorRevisionText.Text = $"Revision: {detail.Item.Revision} ({_store.SelectedRevisions.Count} saved)";
            var tagText = detail.Tags.Count == 0
                ? "None"
                : string.Join(", ", detail.Tags.Select(t => $"#{t.Name}"));
            InspectorTagsText.Text = $"Tags: {tagText}";
            RebuildInspectorTagChips(detail, isTrashedItem);
            InspectorAddTagBox.IsEnabled = !isTrashedItem;
            InspectorAddTagButton.IsEnabled = !isTrashedItem;
            InspectorBacklinksText.Text = $"Backlinks: {detail.Backlinks.Count}";
            BacklinksRevisionsPanel.Visibility = Visibility.Visible;
            BacklinksRevisionsPanel.Refresh();
        }
        else
        {
            ContentViewerHost.Clear();
            PinButton.Content = "Pin";
            InspectorKindText.Text = "Kind: --";
            InspectorRevisionText.Text = "Revision: --";
            InspectorTagsText.Text = "Tags: --";
            InspectorTagChipsPanel.Children.Clear();
            InspectorAddTagBox.IsEnabled = false;
            InspectorAddTagButton.IsEnabled = false;
            InspectorBacklinksText.Text = "Backlinks: 0";
            BacklinksRevisionsPanel.Clear();
            BacklinksRevisionsPanel.Visibility = Visibility.Collapsed;
        }

        InspectorOutboxText.Text = $"Outbox pending: {_store.OutboxPendingCount}";
        RefreshAiInspector();
        RefreshErrorBanner();
        RefreshRemoteKeymapApprovalBanner();
        RefreshMarkdownModeBar();
        RefreshFindReplaceBar();
        MaybeAutoRefreshAiStatus();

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
        if (IsAppLocked)
        {
            ScopeHeaderText.Text = "Locked";
        }
        else if (_store.IsVaultLockedScreenActive)
        {
            ScopeHeaderText.Text = "Vault Locked";
        }
        else
        {
            ScopeHeaderText.Text = _store.FilterMode switch
            {
                SidebarFilterMode.Trash => "Trash",
                SidebarFilterMode.Pinned => "Pinned",
                SidebarFilterMode.Tag => $"#{_store.SelectedTagName}",
                SidebarFilterMode.Folder => _store.Folders.FirstOrDefault(f => f.Id == _store.SelectedFolderId)?.Name ?? "Folder",
                _ => "All Items"
            };
        }

        SyncStatusText.Text = _store.IsWatching
            ? "Watching live sync..."
            : _store.SyncStatusMessage ?? "Local ready";
        ColdStartText.Text = _store.LastColdStartMetrics is { } m
            ? $"Cold start: {m.ElapsedMs:F1} ms ({m.RecentItemCount} items)"
            : "Cold start: -- ms";
    }

    private void OnToggleSidebarClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("nav.toggle_sidebar");

    private void OnToggleInspectorClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("nav.toggle_inspector");

    private void OnNavBackClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("nav.back");

    private void OnNavForwardClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("nav.forward");

    private void OnPrevTabClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("nav.prev_tab");

    private void OnNextTabClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("nav.next_tab");

    private void OnCloseTabClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("nav.close_tab");

    private void OnActiveSplitPaneFocusClick(object sender, RoutedEventArgs e) =>
        _dispatcher.FocusSplitPane(_layout.ActiveSplitPaneIndex);

    private void OnInactiveSplitPaneFocusClick(object sender, RoutedEventArgs e) =>
        _dispatcher.FocusSplitPane(_layout.ActiveSplitPaneIndex == 0 ? 1 : 0);

    private void OnInactiveSplitPanePointerPressed(object sender, PointerRoutedEventArgs e)
    {
        var inactiveIndex = _layout.ActiveSplitPaneIndex == 0 ? 1 : 0;
        if (_dispatcher.FocusSplitPane(inactiveIndex))
        {
            e.Handled = true;
        }
    }

    private void OnCollapseSplitClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("emacs.delete_other_windows");

    private void OnCloseActiveSplitPaneClick(object sender, RoutedEventArgs e) =>
        _dispatcher.CloseSplitPane(_layout.ActiveSplitPaneIndex);

    private void OnCloseInactiveSplitPaneClick(object sender, RoutedEventArgs e) =>
        _dispatcher.CloseSplitPane(_layout.ActiveSplitPaneIndex == 0 ? 1 : 0);

    internal void UpdateSplitPaneThemeBrushes(FfiResolvedTheme theme)
    {
        _splitActiveBorderBrush = WinUiThemeResourceManager.CreateBrush(
            theme.Tokens.Accent,
            Color.FromArgb(255, 37, 99, 235));
        _splitInactiveBorderBrush = WinUiThemeResourceManager.CreateBrush(
            theme.Tokens.Border,
            Color.FromArgb(255, 228, 228, 231));
        ActiveSplitPaneBadge.Background = _splitActiveBorderBrush;
        ActiveSplitPaneBadge.BorderBrush = _splitActiveBorderBrush;
        ActiveSplitPaneBadgeText.Foreground = WinUiThemeResourceManager.CreateBrush(
            theme.Tokens.AccentFg,
            Color.FromArgb(255, 255, 255, 255));
        RefreshSplitPanes();
    }

    private void RefreshSplitPanes()
    {
        InactiveViewerHost.IsEnabled = false;
        InactiveViewerHost.IsTabStop = false;
        InactiveViewerHost.IsHitTestVisible = false;

        if (IsContentProtected || _layout.SplitOrientation == WorkspaceSplitOrientation.None)
        {
            InactiveViewerHost.Clear();
            InactiveSplitPaneBorder.Visibility = Visibility.Collapsed;
            ActiveSplitPaneHeader.Visibility = Visibility.Collapsed;
            ActiveSplitPaneBorder.BorderThickness = new Thickness(0);
            ActiveSplitPaneBorder.Padding = new Thickness(0);
            EditorSplitGrid.ColumnSpacing = 0;
            EditorSplitGrid.RowSpacing = 0;
            EditorSplitCol0.Width = new GridLength(1, GridUnitType.Star);
            EditorSplitCol1.Width = new GridLength(0);
            EditorSplitRow0.Height = new GridLength(1, GridUnitType.Star);
            EditorSplitRow1.Height = new GridLength(0);
            Grid.SetRow(ActiveSplitPaneBorder, 0);
            Grid.SetColumn(ActiveSplitPaneBorder, 0);
            return;
        }

        var isHorizontal = _layout.SplitOrientation == WorkspaceSplitOrientation.Right;
        EditorSplitGrid.ColumnSpacing = isHorizontal ? 8 : 0;
        EditorSplitGrid.RowSpacing = isHorizontal ? 0 : 8;
        EditorSplitCol0.Width = new GridLength(1, GridUnitType.Star);
        EditorSplitCol1.Width = isHorizontal ? new GridLength(1, GridUnitType.Star) : new GridLength(0);
        EditorSplitRow0.Height = new GridLength(1, GridUnitType.Star);
        EditorSplitRow1.Height = isHorizontal ? new GridLength(0) : new GridLength(1, GridUnitType.Star);

        var activeIndex = _layout.ActiveSplitPaneIndex == 1 ? 1 : 0;
        var inactiveIndex = activeIndex == 0 ? 1 : 0;

        Grid.SetRow(ActiveSplitPaneBorder, isHorizontal ? 0 : activeIndex);
        Grid.SetColumn(ActiveSplitPaneBorder, isHorizontal ? activeIndex : 0);
        Grid.SetRow(InactiveSplitPaneBorder, isHorizontal ? 0 : inactiveIndex);
        Grid.SetColumn(InactiveSplitPaneBorder, isHorizontal ? inactiveIndex : 0);

        ActiveSplitPaneHeader.Visibility = Visibility.Visible;
        ActiveSplitPaneBorder.BorderThickness = new Thickness(1.5);
        ActiveSplitPaneBorder.CornerRadius = new CornerRadius(6);
        ActiveSplitPaneBorder.Padding = new Thickness(4);
        ActiveSplitPaneBorder.BorderBrush = _splitActiveBorderBrush ?? new SolidColorBrush(Color.FromArgb(255, 37, 99, 235));

        InactiveSplitPaneBorder.Visibility = Visibility.Visible;
        InactiveSplitPaneBorder.BorderThickness = new Thickness(1);
        InactiveSplitPaneBorder.CornerRadius = new CornerRadius(6);
        InactiveSplitPaneBorder.Padding = new Thickness(4);
        if (_splitInactiveBorderBrush is not null)
        {
            InactiveSplitPaneBorder.BorderBrush = _splitInactiveBorderBrush;
        }

        ActiveSplitPaneTitleText.Text = $"Pane {activeIndex + 1}: {_layout.GetSplitPaneTitle(activeIndex)}";
        InactiveSplitPaneTitleText.Text = $"Pane {inactiveIndex + 1}: {_layout.GetSplitPaneTitle(inactiveIndex)}";

        var inactiveItemId = _layout.InactiveSplitPaneItemId;
        if (string.IsNullOrWhiteSpace(inactiveItemId))
        {
            InactiveViewerHost.Clear();
            InactiveViewerHost.Visibility = Visibility.Collapsed;
            InactivePaneEmptyText.Text = "Click this pane and select an item to view it here.";
            InactivePaneEmptyText.Visibility = Visibility.Visible;
            return;
        }

        var detail = ResolveSplitPaneItemDetail(inactiveItemId);
        if (detail is null)
        {
            InactiveViewerHost.Clear();
            InactiveViewerHost.Visibility = Visibility.Collapsed;
            InactivePaneEmptyText.Text = "Click this pane and select an item to view it here.";
            InactivePaneEmptyText.Visibility = Visibility.Visible;
            return;
        }

        if (detail.Item.DecryptionLocked || (_store.IsVaultProtectedItem(detail.Item) && !_store.IsVaultCurrentlyUnlocked))
        {
            InactiveViewerHost.Clear();
            InactiveViewerHost.Visibility = Visibility.Collapsed;
            InactivePaneEmptyText.Text = "Item is locked. Unlock Privacy Vault to view.";
            InactivePaneEmptyText.Visibility = Visibility.Visible;
            return;
        }

        InactivePaneEmptyText.Visibility = Visibility.Collapsed;
        InactiveViewerHost.Visibility = Visibility.Visible;
        var content = string.Equals(detail.Item.Id, _layout.SelectedItemId, StringComparison.Ordinal)
            ? _store.DraftContent
            : (detail.Item.ContentInline ?? string.Empty);
        InactiveViewerHost.DisplayItem(detail, content, _bridge, null);
    }

    private FfiItemDetail? ResolveSplitPaneItemDetail(string itemId)
    {
        if (_store.SelectedItemDetail is { } selected && string.Equals(selected.Item.Id, itemId, StringComparison.Ordinal))
        {
            return selected;
        }
        try
        {
            var detail = _bridge.GetItem(itemId);
            if (detail is null || (detail.Item.DeletedAt is not null && !_store.TrashOnlyFilter))
            {
                return null;
            }
            return detail;
        }
        catch
        {
            return null;
        }
    }

    private void RefreshNavigationButtons()
    {
        var enabled = !IsContentProtected;
        NavBackButton.IsEnabled = enabled && _layout.CanNavigateBack;
        NavForwardButton.IsEnabled = enabled && _layout.CanNavigateForward;
    }

    private void RefreshWorkspaceTabs()
    {
        WorkspaceTabsPanel.Children.Clear();
        if (IsContentProtected || _layout.OpenTabItemIds.Count == 0)
        {
            WorkspaceTabsBar.Visibility = Visibility.Collapsed;
            PrevTabButton.IsEnabled = false;
            NextTabButton.IsEnabled = false;
            CloseTabButton.IsEnabled = false;
            return;
        }

        WorkspaceTabsBar.Visibility = Visibility.Visible;
        var hasMultiple = _layout.OpenTabItemIds.Count > 1;
        PrevTabButton.IsEnabled = hasMultiple;
        NextTabButton.IsEnabled = hasMultiple;
        CloseTabButton.IsEnabled = _layout.SelectedItemId is not null;

        foreach (var tabId in _layout.OpenTabItemIds)
        {
            var isActive = string.Equals(tabId, _layout.SelectedItemId, StringComparison.Ordinal);
            var tabButton = new ToggleButton
            {
                Content = _layout.GetTabTitle(tabId),
                IsChecked = isActive,
                Padding = new Thickness(10, 4, 10, 4),
                FontSize = 12,
                FontWeight = isActive ? FontWeights.SemiBold : FontWeights.Normal
            };
            var capturedId = tabId;
            tabButton.Click += (_, _) =>
            {
                if (!IsContentProtected)
                {
                    if (!_dispatcher.SelectTab(capturedId))
                    {
                        RefreshAllViews();
                    }
                    else
                    {
                        RefreshWorkspaceTabs();
                    }
                }
            };

            var closeButton = new Button
            {
                Content = "×",
                Padding = new Thickness(6, 4, 6, 4),
                FontSize = 12
            };
            closeButton.Click += (_, _) =>
            {
                if (!IsContentProtected)
                {
                    _dispatcher.CloseTab(capturedId);
                }
            };

            var group = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 2
            };
            group.Children.Add(tabButton);
            group.Children.Add(closeButton);
            WorkspaceTabsPanel.Children.Add(group);
        }
    }

    private void OnNewNoteClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("item.new");

    private void OnQuickCaptureClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("item.quick_capture");

    private void OnNewFolderClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("folder.new");

    private void OnOrganizeClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("folder.manage");

    private void OnKeymapStudioClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("studio.keymap");

    private void OnFindReplacePropertyChanged(object? sender, PropertyChangedEventArgs e)
    {
        DispatchToUiThread(() =>
        {
            RefreshFindReplaceBar();
            if (e.PropertyName == nameof(EditorFindReplaceState.FocusToken) && _layout.FindReplace.IsVisible)
            {
                EditorFindTextBox.Focus(FocusState.Programmatic);
                EditorFindTextBox.SelectAll();
            }
            if (e.PropertyName == nameof(EditorFindReplaceState.RevealToken)
                && !IsContentProtected
                && _layout.CanUseInEditorFind)
            {
                _isRevealingSelection = true;
                try
                {
                    ContentViewerHost.RevealSelection(_layout.EditorSelectionStart, _layout.EditorSelectionLength);
                }
                finally
                {
                    _isRevealingSelection = false;
                }
            }
        });
    }

    private void ApplyRestoredEditorSelection()
    {
        if (IsContentProtected || _store.SelectedItemDetail is not { } detail)
        {
            return;
        }

        if (detail.Item.DeletedAt is not null || detail.Item.DecryptionLocked)
        {
            return;
        }

        if (!ContentViewerHost.IsDisplayingItem(detail.Item.Id, detail.Item.Kind))
        {
            var wasSyncing = _isSyncingUi;
            _isSyncingUi = true;
            try
            {
                ContentViewerHost.DisplayItem(detail, _store.DraftContent, _bridge, OnViewerDraftChanged);
            }
            finally
            {
                _isSyncingUi = wasSyncing;
            }
        }

        _isRevealingSelection = true;
        try
        {
            ContentViewerHost.RestoreSelection(_layout.EditorSelectionStart, _layout.EditorSelectionLength);
        }
        finally
        {
            _isRevealingSelection = false;
        }
    }

    private void OnViewerSelectionChanged(int start, int length)
    {
        if (_isSyncingUi || _isRevealingSelection)
        {
            return;
        }
        _layout.SetEditorSelection(start, length);
    }

    private void RefreshMarkdownModeBar()
    {
        var show = !IsContentProtected
            && _store.SelectedItemDetail is { } detail
            && detail.Item.DeletedAt is null
            && !detail.Item.DecryptionLocked
            && detail.Item.Kind == FfiItemKind.Markdown;

        MarkdownModeBar.Visibility = show ? Visibility.Visible : Visibility.Collapsed;
        if (!show)
        {
            return;
        }

        var mode = _layout.EditorPresentationMode;
        MarkdownLiveModeButton.IsChecked = mode == EditorPresentationMode.LivePreview;
        MarkdownSourceModeButton.IsChecked = mode == EditorPresentationMode.Source;
        MarkdownSplitModeButton.IsChecked = mode == EditorPresentationMode.Split;
    }

    private void RefreshFindReplaceBar()
    {
        var wasSyncing = _isSyncingUi;
        _isSyncingUi = true;
        try
        {
            var canShow = !IsContentProtected
                && _layout.FindReplace.IsVisible
                && _layout.CanUseInEditorFind;

            EditorFindReplaceBar.Visibility = canShow ? Visibility.Visible : Visibility.Collapsed;
            if (!canShow)
            {
                EditorReplaceRow.Visibility = Visibility.Collapsed;
                return;
            }

            if (!string.Equals(EditorFindTextBox.Text, _layout.FindReplace.FindText, StringComparison.Ordinal))
            {
                EditorFindTextBox.Text = _layout.FindReplace.FindText;
            }
            if (!string.Equals(EditorReplaceTextBox.Text, _layout.FindReplace.ReplaceText, StringComparison.Ordinal))
            {
                EditorReplaceTextBox.Text = _layout.FindReplace.ReplaceText;
            }

            EditorFindCaseButton.IsChecked = _layout.FindReplace.IsCaseSensitive;
            EditorToggleReplaceButton.IsChecked = _layout.FindReplace.IsReplaceVisible;
            EditorReplaceRow.Visibility = _layout.FindReplace.IsReplaceVisible ? Visibility.Visible : Visibility.Collapsed;
            EditorFindMatchCountText.Text = _layout.FindReplace.MatchBadgeText;

            var hasMatches = _layout.FindReplace.MatchCount > 0;
            EditorFindPrevButton.IsEnabled = hasMatches;
            EditorFindNextButton.IsEnabled = hasMatches;
            EditorReplaceOneButton.IsEnabled = hasMatches;
            EditorReplaceAllButton.IsEnabled = hasMatches;
        }
        finally
        {
            _isSyncingUi = wasSyncing;
        }
    }

    private void OnMarkdownLiveModeClick(object sender, RoutedEventArgs e)
    {
        _layout.EditorPresentationMode = EditorPresentationMode.LivePreview;
        RefreshMarkdownModeBar();
    }

    private void OnMarkdownSourceModeClick(object sender, RoutedEventArgs e)
    {
        _layout.EditorPresentationMode = EditorPresentationMode.Source;
        RefreshMarkdownModeBar();
    }

    private void OnMarkdownSplitModeClick(object sender, RoutedEventArgs e)
    {
        _layout.EditorPresentationMode = EditorPresentationMode.Split;
        RefreshMarkdownModeBar();
    }

    private void OnEditorFindTextChanged(object sender, TextChangedEventArgs e)
    {
        if (_isSyncingUi)
        {
            return;
        }
        _layout.FindReplace.SetFindText(EditorFindTextBox.Text);
    }

    private void OnEditorReplaceTextChanged(object sender, TextChangedEventArgs e)
    {
        if (_isSyncingUi)
        {
            return;
        }
        _layout.FindReplace.SetReplaceText(EditorReplaceTextBox.Text);
    }

    private void OnEditorFindCaseClick(object sender, RoutedEventArgs e) =>
        _layout.FindReplace.SetCaseSensitive(EditorFindCaseButton.IsChecked == true);

    private void OnEditorFindPrevClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("editor.find_prev");

    private void OnEditorFindNextClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("editor.find_next");

    private void OnEditorToggleReplaceClick(object sender, RoutedEventArgs e) =>
        _layout.FindReplace.IsReplaceVisible = EditorToggleReplaceButton.IsChecked == true;

    private void OnEditorFindCloseClick(object sender, RoutedEventArgs e) =>
        _layout.FindReplace.Close();

    private void OnEditorReplaceOneClick(object sender, RoutedEventArgs e) =>
        _layout.FindReplace.ReplaceCurrent();

    private void OnEditorReplaceAllClick(object sender, RoutedEventArgs e) =>
        _layout.FindReplace.ReplaceAll();

    private void OnEditorFindTextBoxKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Enter)
        {
            var shiftDown = (InputKeyboardSource.GetKeyStateForCurrentThread(VirtualKey.Shift) & CoreVirtualKeyStates.Down) == CoreVirtualKeyStates.Down;
            _dispatcher.Execute(shiftDown ? "editor.find_prev" : "editor.find_next");
            e.Handled = true;
        }
        else if (e.Key == VirtualKey.Escape)
        {
            _layout.FindReplace.Close();
            e.Handled = true;
        }
    }

    private void OnEditorReplaceTextBoxKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Enter)
        {
            _layout.FindReplace.ReplaceCurrent();
            e.Handled = true;
        }
        else if (e.Key == VirtualKey.Escape)
        {
            _layout.FindReplace.Close();
            e.Handled = true;
        }
    }

    private void OnGraphClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("graph.open");

    private void OnAiReindexClick(object sender, RoutedEventArgs e)
    {
        if (!IsContentProtected && _store.SelectedItemDetail is { } detail)
        {
            _ = _store.TriggerAiReindexAsync(detail.Item.Id);
        }
    }

    private void OnAiRefreshStatusClick(object sender, RoutedEventArgs e)
    {
        if (!IsContentProtected && _store.SelectedItemDetail is { } detail)
        {
            _ = _store.RefreshAiIndexStatusAsync(detail.Item.Id);
        }
    }

    private void OnGlobalAiIndexingToggled(object sender, RoutedEventArgs e)
    {
        if (_isSyncingUi || IsContentProtected || _store.IsUpdatingAiGlobalPolicy || _store.IsLoadingAiGlobalPolicy)
        {
            return;
        }
        _ = _store.SetAiGlobalEnabledAsync(GlobalAiIndexingToggle.IsOn);
    }

    private void OnErrorInfoBarClosed(InfoBar sender, InfoBarClosedEventArgs args)
    {
        _store.ClearError();
    }

    private void OnCommandPaletteClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("nav.command_palette");

    private void OnSyncClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("sync.trigger");

    private void OnWatchClick(object sender, RoutedEventArgs e)
    {
        if (!IsAppLocked)
        {
            _ = _store.WatchSyncOnceAsync(maxEvents: 10, timeoutSecs: 15, pullOnly: false);
        }
    }

    private async void OnImportFileClick(object sender, RoutedEventArgs e)
    {
        if (_isClosed || IsContentProtected)
        {
            return;
        }
        try
        {
            var hwnd = WindowNative.GetWindowHandle(this);
            if (hwnd == IntPtr.Zero)
            {
                return;
            }
            var picker = new FileOpenPicker();
            picker.FileTypeFilter.Add("*");
            InitializeWithWindow.Initialize(picker, hwnd);
            var file = await picker.PickSingleFileAsync();
            if (file is null || _isClosed || IsContentProtected)
            {
                return;
            }

            var buffer = await FileIO.ReadBufferAsync(file);
            var bytes = buffer.ToArray();
            var kind = SharePayloadClassifier.ClassifyKind(file.ContentType, file.Name);
            var mime = string.IsNullOrWhiteSpace(file.ContentType)
                ? SharePayloadClassifier.DefaultMimeType(kind)
                : file.ContentType;
            GeneratedThumbnail? thumb = null;
            if (kind is FfiItemKind.Image or FfiItemKind.Video)
            {
                var thumbGen = new WinRtShareThumbnailGenerator();
                thumb = kind == FfiItemKind.Image
                    ? thumbGen.GenerateImageThumbnail(bytes, mime)
                    : thumbGen.GenerateVideoPoster(file.Path, mime);
            }
            IReadOnlyList<string> tags = string.IsNullOrWhiteSpace(_store.SelectedTagName)
                ? []
                : [_store.SelectedTagName];
            var imported = await _store.ImportFileAsync(
                filename: file.Name,
                mimeType: mime,
                bytes: bytes,
                title: file.Name,
                folderId: _store.SelectedFolderId,
                tagNames: tags,
                pinned: false,
                thumbnailBytes: thumb?.Bytes,
                thumbnailMimeType: thumb?.MimeType ?? "image/png");
            if (imported is null && !string.IsNullOrWhiteSpace(_store.LastError))
            {
                SyncStatusText.Text = _store.LastError;
            }
        }
        catch (Exception ex)
        {
            SyncStatusText.Text = ex.Message;
        }
    }

    private void OnThemeStudioClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("app.theme_studio");

    private void OnSecurityCenterClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("app.security_center");

    private void OnLockWorkspaceClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("app.lock_workspace");

    private void OnSaveClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("item.save");

    private void OnPinClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("item.pin_toggle");

    private void OnShareClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("item.share");

    private void OnExportClick(object sender, RoutedEventArgs e) =>
        _dispatcher.Execute("item.export");

    private void RefreshExportButtonState()
    {
        var detail = _store.SelectedItemDetail;
        ExportButton.IsEnabled = !IsContentProtected
            && detail is not null
            && detail.Item.DeletedAt is null
            && !detail.Item.DecryptionLocked
            && _store.PendingRemoteKeymapOverrides is null;
    }

    private void OnDeleteClick(object sender, RoutedEventArgs e)
    {
        if (_store.SelectedItemDetail?.Item.DeletedAt is not null)
        {
            _store.DeleteSelectedItem(permanent: true);
            return;
        }
        _dispatcher.Execute("item.delete");
    }

    private void OnRestoreItemClick(object sender, RoutedEventArgs e)
    {
        if (!IsContentProtected && _store.SelectedItemDetail is { } detail)
        {
            _dispatcher.RestoreTrashedItem(detail.Item.Id);
        }
    }

    private void OnPermanentDeleteItemClick(object sender, RoutedEventArgs e)
    {
        if (!IsContentProtected && _store.SelectedItemDetail is { } detail)
        {
            _store.DeleteItem(detail.Item.Id, permanent: true);
        }
    }

    private void OnPurgeTrashClick(object sender, RoutedEventArgs e)
    {
        if (!IsContentProtected)
        {
            _store.PurgeTrash();
        }
    }

    private void OnInspectorFolderChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_isSyncingUi || IsContentProtected)
        {
            return;
        }
        if (InspectorFolderCombo.SelectedItem is InspectorFolderChoice choice)
        {
            _store.MoveSelectedItemToFolder(choice.FolderId);
        }
    }

    private void OnAddItemTagClick(object sender, RoutedEventArgs e)
    {
        if (IsContentProtected)
        {
            return;
        }
        var rawTag = InspectorAddTagBox.Text?.Trim() ?? string.Empty;
        if (string.IsNullOrEmpty(rawTag))
        {
            return;
        }
        if (_store.AddTagToSelectedItem(rawTag))
        {
            InspectorAddTagBox.Text = string.Empty;
        }
    }

    private void OnKeepConflictDraftClick(object sender, RoutedEventArgs e) =>
        _store.ResolveConflictKeepLocalDraft();

    private void OnUnlockVaultClick(object sender, RoutedEventArgs e)
    {
        if (IsAppLocked)
        {
            VaultUnlockPasswordBox.Password = string.Empty;
            VaultUnlockErrorText.Text = string.Empty;
            VaultUnlockErrorText.Visibility = Visibility.Collapsed;
            return;
        }

        var passphrase = VaultUnlockPasswordBox.Password;
        if (string.IsNullOrEmpty(passphrase))
        {
            VaultUnlockErrorText.Text = "Enter your vault passphrase.";
            VaultUnlockErrorText.Visibility = Visibility.Visible;
            return;
        }

        var unlocked = _securityCoordinator is not null
            ? _securityCoordinator.UnlockVaultWithPassphrase(passphrase)
            : _store.UnlockVault(passphrase);

        if (unlocked)
        {
            VaultUnlockPasswordBox.Password = string.Empty;
            VaultUnlockErrorText.Text = string.Empty;
            VaultUnlockErrorText.Visibility = Visibility.Collapsed;
            RefreshAllViews();
        }
        else
        {
            VaultUnlockErrorText.Text = _store.LastError ?? "Invalid vault passphrase.";
            VaultUnlockErrorText.Visibility = Visibility.Visible;
        }
    }

    private void OnSelectAllItemsClick(object sender, RoutedEventArgs e)
    {
        _store.SelectAllItems();
    }

    private void OnSelectPinnedClick(object sender, RoutedEventArgs e)
    {
        _dispatcher.SelectPinnedFilter();
    }

    private void OnSelectTrashClick(object sender, RoutedEventArgs e)
    {
        _dispatcher.SelectTrashFilter();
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

    private void OnSearchModeChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_isSyncingUi)
        {
            return;
        }
        if (SearchModeCombo.SelectedItem is SearchModeChoice choice)
        {
            _store.SetSearchMode(choice.Mode);
        }
    }

    private void OnItemSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_isSyncingUi)
        {
            return;
        }
        if (ItemsListView.SelectedItem is ItemRow row)
        {
            var outcome = _editorCoordinator.SelectItem(row.Item.Id);
            if (outcome is SelectItemOutcome.AbortedConflict or SelectItemOutcome.AbortedSaveError)
            {
                RefreshAllViews();
            }
        }
    }

    private async void OnSearchHitSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_isSyncingUi)
        {
            return;
        }
        if (SearchHitsListView.SelectedItem is SearchHitRow row)
        {
            await OpenSearchOrGraphItemAsync(row.Hit.ItemId);
        }
    }

    private async Task<bool> OpenSearchOrGraphItemAsync(string itemId)
    {
        var outcome = await _editorCoordinator.SelectItemAsync(itemId);
        if (outcome is SelectItemOutcome.AbortedConflict
            or SelectItemOutcome.AbortedSaveError
            or SelectItemOutcome.NotFound)
        {
            RefreshErrorBanner();
            if (outcome is SelectItemOutcome.AbortedConflict or SelectItemOutcome.AbortedSaveError)
            {
                RefreshAllViews();
            }
            return false;
        }
        return true;
    }

    private void RefreshErrorBanner()
    {
        if (!IsContentProtected && !string.IsNullOrWhiteSpace(_store.LastError))
        {
            StatusErrorInfoBar.Message = _store.LastError;
            StatusErrorInfoBar.IsOpen = true;
        }
        else
        {
            StatusErrorInfoBar.IsOpen = false;
        }
    }

    private void RefreshRemoteKeymapApprovalBanner()
    {
        if (!IsContentProtected && _store.PendingRemoteKeymapOverrides is { } pending)
        {
            RemoteKeymapApprovalTitleText.Text = $"Remote keymap.overrides requires approval (rev {pending.Revision})";
            RemoteKeymapApprovalCommandsText.Text = pending.SensitiveCommands.Count > 0
                ? $"Sensitive commands: {string.Join(", ", pending.SensitiveCommands)}"
                : "This synced keymap update binds sensitive commands and is held pending approval.";
            RemoteKeymapApprovalBanner.Visibility = Visibility.Visible;
        }
        else
        {
            RemoteKeymapApprovalBanner.Visibility = Visibility.Collapsed;
        }
    }

    private void OnApproveRemoteKeymapClick(object sender, RoutedEventArgs e)
    {
        if (IsContentProtected)
        {
            return;
        }
        _ = _store.ApprovePendingRemoteKeymapOverrides();
        RefreshRemoteKeymapApprovalBanner();
        RefreshErrorBanner();
    }

    private void OnRejectRemoteKeymapClick(object sender, RoutedEventArgs e)
    {
        if (IsContentProtected)
        {
            return;
        }
        _ = _store.RejectPendingRemoteKeymapOverrides();
        RefreshRemoteKeymapApprovalBanner();
        RefreshErrorBanner();
    }

    private void RefreshAiInspectorSafe()
    {
        var wasSyncing = _isSyncingUi;
        _isSyncingUi = true;
        try
        {
            RefreshAiInspector();
        }
        finally
        {
            _isSyncingUi = wasSyncing;
        }
    }

    private void RefreshAiInspector()
    {
        if (IsContentProtected)
        {
            GlobalAiIndexingToggle.IsOn = true;
            GlobalAiIndexingToggle.IsEnabled = false;
            GlobalAiPolicyStatusText.Text = string.Empty;
            GlobalAiPolicyStatusText.Visibility = Visibility.Collapsed;
            GlobalAiPolicyErrorText.Text = string.Empty;
            GlobalAiPolicyErrorText.Visibility = Visibility.Collapsed;
            InspectorAiVaultBlockedText.Visibility = Visibility.Collapsed;
            InspectorAiGlobalDisabledText.Visibility = Visibility.Collapsed;
            InspectorAiStatusText.Text = "Status: --";
            InspectorAiStatusText.Visibility = Visibility.Visible;
            InspectorAiReasonText.Text = string.Empty;
            InspectorAiReasonText.Visibility = Visibility.Collapsed;
            AiReindexButton.IsEnabled = false;
            AiReindexButton.Content = "Reindex";
            AiRefreshStatusButton.IsEnabled = false;
            return;
        }

        GlobalAiIndexingToggle.IsOn = _store.IsAiGlobalEnabled;
        GlobalAiIndexingToggle.IsEnabled = !_store.IsUpdatingAiGlobalPolicy && !_store.IsLoadingAiGlobalPolicy;

        var policyStatus = _store.IsUpdatingAiGlobalPolicy
            ? "Updating workspace AI policy..."
            : _store.IsLoadingAiGlobalPolicy
                ? "Loading workspace AI policy..."
                : !string.IsNullOrWhiteSpace(_store.AiGlobalPolicyMessage)
                    ? _store.AiGlobalPolicyMessage
                    : _store.AiGlobalPolicy.Configured && _store.AiGlobalPolicy.Revision is { } rev
                        ? $"Synced policy (rev {rev})"
                        : _store.IsSyncConfigured
                            ? "Default policy (enabled)"
                            : "Offline cached policy";
        GlobalAiPolicyStatusText.Text = policyStatus ?? string.Empty;
        GlobalAiPolicyStatusText.Visibility = string.IsNullOrWhiteSpace(policyStatus)
            ? Visibility.Collapsed
            : Visibility.Visible;

        var policyError = _store.AiGlobalPolicyConflict is { } cfgConflict
            ? $"Revision conflict on {cfgConflict.Key} (base rev {cfgConflict.LocalBaseRevision?.ToString() ?? "none"} vs server rev {cfgConflict.ServerRevision?.ToString() ?? "unknown"}). Latest policy loaded; toggle again to apply."
            : _store.AiGlobalPolicyError;
        if (!string.IsNullOrWhiteSpace(policyError))
        {
            GlobalAiPolicyErrorText.Text = policyError;
            GlobalAiPolicyErrorText.Visibility = Visibility.Visible;
        }
        else
        {
            GlobalAiPolicyErrorText.Text = string.Empty;
            GlobalAiPolicyErrorText.Visibility = Visibility.Collapsed;
        }

        if (_store.SelectedItemDetail is not { } detail)
        {
            InspectorAiVaultBlockedText.Visibility = Visibility.Collapsed;
            InspectorAiGlobalDisabledText.Visibility = !_store.IsAiGlobalEnabled ? Visibility.Visible : Visibility.Collapsed;
            InspectorAiStatusText.Text = "Status: --";
            InspectorAiStatusText.Visibility = Visibility.Visible;
            InspectorAiReasonText.Text = string.Empty;
            InspectorAiReasonText.Visibility = Visibility.Collapsed;
            AiReindexButton.IsEnabled = false;
            AiReindexButton.Content = "Reindex";
            AiRefreshStatusButton.IsEnabled = false;
            return;
        }

        if (_store.IsVaultProtectedItem(detail.Item))
        {
            InspectorAiVaultBlockedText.Visibility = Visibility.Visible;
            InspectorAiGlobalDisabledText.Visibility = Visibility.Collapsed;
            InspectorAiStatusText.Visibility = Visibility.Collapsed;
            InspectorAiReasonText.Text = string.Empty;
            InspectorAiReasonText.Visibility = Visibility.Collapsed;
            AiReindexButton.IsEnabled = false;
            AiReindexButton.Content = "Reindex";
            AiRefreshStatusButton.IsEnabled = false;
            return;
        }

        InspectorAiVaultBlockedText.Visibility = Visibility.Collapsed;
        var isPolicyDisabled = !_store.IsAiGlobalEnabled
            || (_store.AiIndexStatus is { } s && !s.AiEnabled && string.Equals(s.PolicyReason, "global_disabled", StringComparison.Ordinal));
        InspectorAiGlobalDisabledText.Visibility = isPolicyDisabled ? Visibility.Visible : Visibility.Collapsed;
        InspectorAiStatusText.Visibility = Visibility.Visible;

        if (_store.AiIndexStatus is { } status && string.Equals(status.ItemId, detail.Item.Id, StringComparison.Ordinal))
        {
            InspectorAiStatusText.Text = $"Status: {status.AiIndexStatus}";
        }
        else if (_store.IsLoadingAiStatus)
        {
            InspectorAiStatusText.Text = "Status: Checking...";
        }
        else if (!_store.IsSyncConfigured)
        {
            InspectorAiStatusText.Text = "Status: Sync not configured";
        }
        else
        {
            InspectorAiStatusText.Text = "Status: Unknown";
        }

        var detailText = !string.IsNullOrWhiteSpace(_store.AiStatusError)
            ? _store.AiStatusError
            : !string.IsNullOrWhiteSpace(_store.AiStatusMessage)
                ? _store.AiStatusMessage
                : _store.AiIndexStatus?.PolicyReason;
        if (!string.IsNullOrWhiteSpace(detailText))
        {
            InspectorAiReasonText.Text = detailText;
            InspectorAiReasonText.Visibility = Visibility.Visible;
        }
        else
        {
            InspectorAiReasonText.Text = string.Empty;
            InspectorAiReasonText.Visibility = Visibility.Collapsed;
        }

        AiReindexButton.Content = _store.IsReindexingAi ? "Reindexing..." : "Reindex";
        AiReindexButton.IsEnabled = _store.IsSyncConfigured && !_store.IsReindexingAi && _store.IsAiGlobalEnabled;
        AiRefreshStatusButton.IsEnabled = _store.IsSyncConfigured && !_store.IsLoadingAiStatus;
    }

    private void MaybeAutoRefreshAiGlobalPolicy()
    {
        if (IsContentProtected || !_layout.IsInspectorVisible)
        {
            _wasInspectorVisibleForAiPolicy = false;
            return;
        }

        var syncChanged = _lastAiPolicySyncConfigured != _store.IsSyncConfigured;
        var reopened = !_wasInspectorVisibleForAiPolicy;
        _lastAiPolicySyncConfigured = _store.IsSyncConfigured;
        _wasInspectorVisibleForAiPolicy = true;

        if (syncChanged || reopened)
        {
            _ = _store.RefreshAiGlobalPolicyAsync();
        }
    }

    private void MaybeAutoRefreshAiStatus()
    {
        MaybeAutoRefreshAiGlobalPolicy();

        if (IsContentProtected || !_layout.IsInspectorVisible || _store.SelectedItemDetail is not { } detail)
        {
            _wasInspectorVisibleForAi = false;
            return;
        }

        if (_store.IsVaultProtectedItem(detail.Item))
        {
            _lastAiInspectedItemId = detail.Item.Id;
            _lastAiInspectedSyncConfigured = _store.IsSyncConfigured;
            _lastAiInspectedGlobalPolicyEnabled = _store.IsAiGlobalEnabled;
            _wasInspectorVisibleForAi = true;
            return;
        }

        var itemChanged = !string.Equals(_lastAiInspectedItemId, detail.Item.Id, StringComparison.Ordinal);
        var syncChanged = _lastAiInspectedSyncConfigured != _store.IsSyncConfigured;
        var policyChanged = _lastAiInspectedGlobalPolicyEnabled != _store.IsAiGlobalEnabled;
        var reopened = !_wasInspectorVisibleForAi;
        _lastAiInspectedItemId = detail.Item.Id;
        _lastAiInspectedSyncConfigured = _store.IsSyncConfigured;
        _lastAiInspectedGlobalPolicyEnabled = _store.IsAiGlobalEnabled;
        _wasInspectorVisibleForAi = true;

        if (itemChanged || syncChanged || reopened || (policyChanged && _store.IsSyncConfigured))
        {
            _ = _store.RefreshAiIndexStatusAsync(detail.Item.Id);
        }
    }

    private async Task ShowKnowledgeGraphDialogAsync()
    {
        if (_dialogOpen || _isClosed || IsContentProtected || RootGrid.XamlRoot is null)
        {
            _layout.CloseGraphDialog();
            return;
        }

        _dialogOpen = true;
        KnowledgeGraphControl? control = null;
        try
        {
            control = new KnowledgeGraphControl(_store);
            var dialog = new ContentDialog
            {
                XamlRoot = RootGrid.XamlRoot,
                Title = "Knowledge Graph",
                Content = control,
                CloseButtonText = "Close"
            };
            control.NodeOpenRequested += async (_, itemId) =>
            {
                TryHideDialog(dialog);
                await OpenSearchOrGraphItemAsync(itemId);
            };
            _activeGraphControl = control;
            _activeGraphDialog = dialog;
            await dialog.ShowAsync();
        }
        finally
        {
            control?.Detach();
            _activeGraphControl = null;
            _activeGraphDialog = null;
            _layout.CloseGraphDialog();
            _dialogOpen = false;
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
            _store.UpdateDraft(TitleTextBox.Text, _store.DraftContent);
            RefreshWorkspaceTabs();
            if (_layout.IsSplitActive)
            {
                RefreshSplitPanes();
            }
        }
        finally
        {
            _isUpdatingDraftFromUi = false;
        }
    }

    private void OnViewerDraftChanged(string nextContent)
    {
        if (_isSyncingUi)
        {
            return;
        }
        _isUpdatingDraftFromUi = true;
        try
        {
            _store.UpdateDraft(TitleTextBox.Text, nextContent);
            if (_layout.IsSplitActive
                && string.Equals(_layout.InactiveSplitPaneItemId, _layout.SelectedItemId, StringComparison.Ordinal))
            {
                RefreshSplitPanes();
            }
        }
        finally
        {
            _isUpdatingDraftFromUi = false;
        }
    }

    private async Task ShowCommandPaletteDialogAsync()
    {
        if (_dialogOpen || _isClosed || IsAppLocked || RootGrid.XamlRoot is null)
        {
            _layout.CloseCommandPalette();
            return;
        }

        string? selectedCommandId = null;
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

            _activeModalDialog = dialog;
            var result = await dialog.ShowAsync();
            if (!IsAppLocked && result == ContentDialogResult.Primary && commandList.SelectedItem is CommandRow selected)
            {
                selectedCommandId = selected.Entry.Id;
            }
        }
        finally
        {
            _activeModalDialog = null;
            _layout.CloseCommandPalette();
            _dialogOpen = false;
        }

        if (selectedCommandId is not null && !IsAppLocked)
        {
            DispatcherQueue.TryEnqueue(() => _dispatcher.Execute(selectedCommandId));
        }
    }

    private async Task ShowQuickCaptureDialogAsync()
    {
        if (_dialogOpen || _isClosed || IsAppLocked || RootGrid.XamlRoot is null)
        {
            _layout.CloseQuickCapture();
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

            _activeModalDialog = dialog;
            var result = await dialog.ShowAsync();
            if (!IsAppLocked && result == ContentDialogResult.Primary && kindCombo.SelectedItem is CaptureKindOption selectedKind)
            {
                _dispatcher.SubmitQuickCapture(inputBox.Text, selectedKind.Kind);
            }
        }
        finally
        {
            _activeModalDialog = null;
            _layout.CloseQuickCapture();
            _dialogOpen = false;
        }
    }

    private async Task ShowNewFolderDialogAsync()
    {
        if (_dialogOpen || _isClosed || IsAppLocked || RootGrid.XamlRoot is null)
        {
            _layout.CloseNewFolderDialog();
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

            _activeModalDialog = dialog;
            var result = await dialog.ShowAsync();
            if (!IsAppLocked && result == ContentDialogResult.Primary && !string.IsNullOrWhiteSpace(nameBox.Text))
            {
                _store.CreateFolder(nameBox.Text);
            }
        }
        finally
        {
            _activeModalDialog = null;
            _layout.CloseNewFolderDialog();
            _dialogOpen = false;
        }
    }

    private async Task ShowOrganizationDialogAsync()
    {
        if (_dialogOpen || _isClosed || IsContentProtected || RootGrid.XamlRoot is null)
        {
            _layout.CloseOrganizationDialog();
            return;
        }

        _dialogOpen = true;
        OrganizationControl? control = null;
        try
        {
            control = new OrganizationControl(_store);
            var dialog = new ContentDialog
            {
                XamlRoot = RootGrid.XamlRoot,
                Title = "Manage Folders & Tags",
                Content = control,
                CloseButtonText = "Done"
            };
            _activeOrganizationControl = control;
            _activeOrganizationDialog = dialog;
            await dialog.ShowAsync();
        }
        finally
        {
            control?.Detach();
            _activeOrganizationControl = null;
            _activeOrganizationDialog = null;
            _layout.CloseOrganizationDialog();
            _dialogOpen = false;
            RefreshAllViews();
        }
    }

    private async Task ShowKeymapStudioDialogAsync()
    {
        if (_dialogOpen || _isClosed || IsAppLocked || RootGrid.XamlRoot is null)
        {
            _layout.CloseKeymapStudioDialog();
            return;
        }

        _dialogOpen = true;
        KeymapStudioControl? control = null;
        try
        {
            control = new KeymapStudioControl(_store);
            var dialog = new ContentDialog
            {
                XamlRoot = RootGrid.XamlRoot,
                Title = "Keymap & Overrides Studio",
                Content = control,
                CloseButtonText = "Done"
            };
            _activeKeymapStudioControl = control;
            _activeKeymapStudioDialog = dialog;
            _ = _store.RefreshKeymapConfigAsync();
            await dialog.ShowAsync();
        }
        finally
        {
            control?.Detach();
            _activeKeymapStudioControl = null;
            _activeKeymapStudioDialog = null;
            _layout.CloseKeymapStudioDialog();
            _dialogOpen = false;
        }
    }

    private void PopulateInspectorFolderCombo(FfiItemDetail? detail, bool isTrashedItem)
    {
        InspectorFolderCombo.Items.Clear();
        InspectorFolderCombo.Items.Add(new InspectorFolderChoice(null, "(No Folder)"));

        var selectedIdx = 0;
        var currentFolderId = detail?.Item.FolderId;
        foreach (var folder in _store.Folders)
        {
            var label = folder.IsVault ? $"{folder.Name} [Vault]" : folder.Name;
            InspectorFolderCombo.Items.Add(new InspectorFolderChoice(folder.Id, label));
            if (currentFolderId is not null && string.Equals(folder.Id, currentFolderId, StringComparison.Ordinal))
            {
                selectedIdx = InspectorFolderCombo.Items.Count - 1;
            }
        }

        InspectorFolderCombo.SelectedIndex = selectedIdx;
        InspectorFolderCombo.IsEnabled = detail is not null && !isTrashedItem;
    }

    private void RebuildInspectorTagChips(FfiItemDetail detail, bool isTrashedItem)
    {
        InspectorTagChipsPanel.Children.Clear();
        if (detail.Tags.Count == 0)
        {
            return;
        }

        StackPanel? currentRow = null;
        var countInRow = 0;
        foreach (var tag in detail.Tags)
        {
            if (currentRow is null || countInRow >= 3)
            {
                currentRow = new StackPanel
                {
                    Orientation = Orientation.Horizontal,
                    Spacing = 4
                };
                InspectorTagChipsPanel.Children.Add(currentRow);
                countInRow = 0;
            }

            var tagName = tag.Name;
            var chipButton = new Button
            {
                Content = isTrashedItem ? $"#{tagName}" : $"#{tagName} ×",
                Padding = new Thickness(8, 3, 8, 3),
                FontSize = 12,
                IsEnabled = !isTrashedItem
            };
            chipButton.Click += (_, _) =>
            {
                if (!IsContentProtected)
                {
                    _store.RemoveTagFromSelectedItem(tagName);
                }
            };
            currentRow.Children.Add(chipButton);
            countInRow++;
        }
    }

    private sealed record InspectorFolderChoice(string? FolderId, string Label)
    {
        public override string ToString() => Label;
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

    private sealed record SearchModeChoice(WorkspaceSearchMode Mode, string Label)
    {
        public override string ToString() => Label;
    }

    private sealed record SearchHitRow(WorkspaceSearchHit Hit)
    {
        public override string ToString()
        {
            var prefix = Hit.IsRemote ? "[Remote] " : Hit.FromVault ? "[Vault] " : string.Empty;
            var title = string.IsNullOrWhiteSpace(Hit.Title) ? "Untitled" : Hit.Title;
            return $"{prefix}{title} — {Hit.Snippet}";
        }
    }

    private sealed record CommandRow(PaletteCommandEntry Entry)
    {
        public override string ToString() => string.IsNullOrEmpty(Entry.ShortcutHint)
            ? $"{Entry.Title} ({Entry.Category})"
            : $"{Entry.Title} [{Entry.ShortcutHint}]";
    }
}

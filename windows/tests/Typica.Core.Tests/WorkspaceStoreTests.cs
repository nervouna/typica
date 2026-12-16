using System.ComponentModel;
using Typica.Core;
using Typica.Core.Ffi;
using Xunit;

namespace Typica.Core.Tests;

public sealed class WorkspaceStoreTests : IDisposable
{
    private readonly string _tempRoot;
    private readonly TypicaWorkspaceBridge _bridge;
    private readonly WorkspaceStore _store;
    private readonly WorkspaceLayoutState _layout;
    private readonly WorkspaceCommandDispatcher _dispatcher;

    public WorkspaceStoreTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-store-{Guid.NewGuid():N}");
        var dbPath = Path.Combine(_tempRoot, "workspace.db");
        var blobsDir = Path.Combine(_tempRoot, "blobs");
        _bridge = TypicaWorkspaceBridge.Open(dbPath, blobsDir);
        _store = new WorkspaceStore(_bridge);
        _store.BootstrapColdStart();
        _layout = new WorkspaceLayoutState(1280);
        _dispatcher = new WorkspaceCommandDispatcher(_store, _layout);
    }

    public void Dispose()
    {
        _bridge.Dispose();
        if (Directory.Exists(_tempRoot))
        {
            Directory.Delete(_tempRoot, recursive: true);
        }
    }

    [Fact]
    public async Task OfflineOutboxCrudAndDraftConflictPreservation()
    {
        var folder = _store.CreateFolder("Inbox");
        Assert.NotNull(folder);

        var created = _store.CreateItem(
            title: "Offline Note",
            content: "Initial offline body",
            kind: FfiItemKind.Markdown,
            folderId: folder.Id,
            tagNames: ["offline"]);
        Assert.NotNull(created);
        Assert.True(_store.OutboxPendingCount >= 2);
        Assert.Equal("Offline Note", _store.DraftTitle);

        _store.UpdateDraft("Offline Note Edited", "Local draft text");
        Assert.True(_store.HasUnsavedChanges);
        Assert.True(_store.SaveDraft());
        Assert.False(_store.HasUnsavedChanges);
        Assert.Equal("Local draft text", _store.SelectedItemDetail?.Item.ContentInline);

        var revBeforeExternal = _store.SelectedItemDetail!.Item.Revision;
        _bridge.PatchItem(created.Item.Id, new FfiItemPatch(
            Title: "External Revision",
            ContentInline: "Remote conflict payload",
            ClearContent: false,
            FolderId: null,
            ClearFolder: false,
            Pinned: null,
            Archived: null,
            TagNames: null,
            BaseRevision: revBeforeExternal));

        _store.UpdateDraft("My Dirty Title", "My unsaved buffer MUST stay intact");
        var saveResult = _store.SaveDraft();

        Assert.False(saveResult);
        Assert.NotNull(_store.ActiveConflict);
        Assert.True(_store.HasUnsavedChanges);
        Assert.Equal("My Dirty Title", _store.DraftTitle);
        Assert.Equal("My unsaved buffer MUST stay intact", _store.DraftContent);

        Assert.True(_store.ResolveConflictKeepLocalDraft());
        Assert.Null(_store.ActiveConflict);
        Assert.Equal("My unsaved buffer MUST stay intact", _store.SelectedItemDetail?.Item.ContentInline);

        Assert.True(_store.TogglePinSelectedItem());
        Assert.True(_store.SelectedItemDetail?.Item.Pinned);

        await _store.TriggerBackgroundSyncAsync();
        Assert.Equal(SyncStatusState.Offline, _store.SyncStatus);

        Assert.True(_store.DeleteSelectedItem());
        Assert.DoesNotContain(_store.Items, i => i.Id == created.Item.Id);
    }

    [Fact]
    public void FilteringBeyond200ItemsByTagAndFolderAndScopedSearch()
    {
        var folderAlpha = _store.CreateFolder("Alpha");
        var folderBeta = _store.CreateFolder("Beta");
        Assert.NotNull(folderAlpha);
        Assert.NotNull(folderBeta);

        var beyondTagIds = new List<string>();
        for (var i = 0; i < 5; i++)
        {
            var detail = _bridge.CreateItem(new FfiItemCreate(
                Id: null,
                Kind: FfiItemKind.Markdown,
                Title: $"Target Nebula {i}",
                ContentInline: $"nebula observation target {i}",
                FolderId: folderAlpha.Id,
                TagNames: ["beyond"],
                Pinned: false,
                Encrypt: false));
            beyondTagIds.Add(detail.Item.Id);
        }

        for (var i = 0; i < 205; i++)
        {
            _bridge.CreateItem(new FfiItemCreate(
                Id: null,
                Kind: FfiItemKind.Markdown,
                Title: $"Filler Beta {i}",
                ContentInline: $"unrelated filler {i}",
                FolderId: folderBeta.Id,
                TagNames: ["other"],
                Pinned: true,
                Encrypt: false));
        }

        var first200 = _bridge.ListItems(new FfiItemFilter(null, null, false, null, false, 200, 0));
        Assert.Equal(200, first200.Count);
        Assert.DoesNotContain(first200, item => beyondTagIds.Contains(item.Id));

        _dispatcher.SelectFolder(folderAlpha.Id);
        Assert.Equal(folderAlpha.Id, _store.SelectedFolderId);
        Assert.Equal(folderAlpha.Id, _layout.SelectedFolderId);
        Assert.Equal(beyondTagIds.ToHashSet(), _store.Items.Select(i => i.Id).ToHashSet());

        _store.PerformSearch("nebula");
        Assert.Equal(5, _store.SearchHits.Count);

        _store.SelectFolder(folderBeta.Id);
        Assert.Empty(_store.SearchHits);

        _store.PerformSearch(string.Empty);
        _store.SelectTag("beyond");
        Assert.Null(_store.SelectedFolderId);
        Assert.Null(_layout.SelectedFolderId);
        Assert.Equal(beyondTagIds.ToHashSet(), _store.Items.Select(i => i.Id).ToHashSet());

        for (var i = 0; i < 210; i++)
        {
            _bridge.CreateItem(new FfiItemCreate(
                Id: null,
                Kind: FfiItemKind.Plaintext,
                Title: $"Dense Tag {i}",
                ContentInline: $"dense item {i}",
                FolderId: null,
                TagNames: ["dense"],
                Pinned: false,
                Encrypt: false));
        }

        _store.SelectTag("dense");
        Assert.Equal(WorkspaceStore.DefaultDisplayLimit, _store.Items.Count);
    }

    [Fact]
    public void CommandPaletteQuickCaptureAndResponsiveBreakpoints()
    {
        var catalog = CommandPaletteEngine.BuildCatalog();
        Assert.NotEmpty(catalog);

        var filtered = CommandPaletteEngine.Filter(catalog, ":save");
        Assert.Contains(filtered, c => c.Id == "item.save" || c.Id == "emacs.save_buffer");

        Assert.Equal(WorkspaceBreakpoint.Wide, _layout.Breakpoint);
        Assert.True(_layout.IsSidebarVisible);
        Assert.True(_layout.IsInspectorVisible);

        _layout.UpdateWindowWidth(820);
        Assert.Equal(WorkspaceBreakpoint.Medium, _layout.Breakpoint);
        Assert.True(_layout.IsSidebarVisible);

        _layout.UpdateWindowWidth(520);
        Assert.Equal(WorkspaceBreakpoint.Narrow, _layout.Breakpoint);
        Assert.False(_layout.IsSidebarVisible);
        Assert.False(_layout.IsInspectorVisible);

        Assert.True(_dispatcher.Execute("nav.command_palette"));
        Assert.True(_layout.IsCommandPaletteOpen);
        _layout.CloseCommandPalette();

        Assert.True(_dispatcher.Execute("item.quick_capture"));
        Assert.True(_layout.IsQuickCaptureOpen);
        Assert.True(_dispatcher.SubmitQuickCapture("Captured Heading\nCaptured content line."));
        Assert.False(_layout.IsQuickCaptureOpen);
        Assert.Equal("Captured Heading", _store.SelectedItemDetail?.Item.Title);
    }

    [Fact]
    public void LockVaultClearsDecryptedStateSearchHitsAndItems()
    {
        _bridge.SetupVault("vault-pass-123");
        _store.BootstrapColdStart();

        var created = _store.CreateItem(
            title: "Vault Secret",
            content: "Top secret payload",
            kind: FfiItemKind.Markdown,
            encrypt: true);
        Assert.NotNull(created);
        Assert.True(_store.VaultConfigured);
        Assert.True(_store.VaultUnlocked);

        _bridge.PatchItem(created.Item.Id, new FfiItemPatch(
            Title: "Vault Secret Remote",
            ContentInline: "Updated secret body",
            ClearContent: false,
            FolderId: null,
            ClearFolder: false,
            Pinned: null,
            Archived: null,
            TagNames: null,
            BaseRevision: created.Item.Revision));

        _store.UpdateDraft("Unsaved Secret Title", "Unsaved secret draft");
        Assert.False(_store.SaveDraft());
        Assert.NotNull(_store.ActiveConflict);
        Assert.True(_store.HasUnsavedChanges);

        _store.PerformSearch("Vault");
        Assert.NotEmpty(_store.SearchHits);
        Assert.NotEmpty(_store.Items);
        Assert.NotEmpty(_store.SelectedRevisions);

        var observedLockedWithoutLeaks = false;
        var changedProperties = new List<string>();
        void OnChanged(object? _, PropertyChangedEventArgs e)
        {
            if (e.PropertyName is not null)
            {
                changedProperties.Add(e.PropertyName);
            }
            if (e.PropertyName == nameof(WorkspaceStore.IsVaultLockedScreenActive) && _store.IsVaultLockedScreenActive)
            {
                observedLockedWithoutLeaks =
                    _store.SelectedItemDetail is null &&
                    _store.SelectedRevisions.Count == 0 &&
                    _store.DraftTitle.Length == 0 &&
                    _store.DraftContent.Length == 0 &&
                    !_store.HasUnsavedChanges &&
                    _store.ActiveConflict is null &&
                    _store.Items.Count == 0 &&
                    _store.SearchHits.Count == 0;
            }
        }

        _store.PropertyChanged += OnChanged;
        try
        {
            _store.LockVault();
        }
        finally
        {
            _store.PropertyChanged -= OnChanged;
        }

        Assert.True(observedLockedWithoutLeaks);
        Assert.False(_store.VaultUnlocked);
        Assert.True(_store.IsVaultLockedScreenActive);
        Assert.Null(_store.SelectedItemDetail);
        Assert.Empty(_store.SelectedRevisions);
        Assert.Equal(string.Empty, _store.DraftTitle);
        Assert.Equal(string.Empty, _store.DraftContent);
        Assert.False(_store.HasUnsavedChanges);
        Assert.Null(_store.ActiveConflict);
        Assert.Empty(_store.Items);
        Assert.Empty(_store.SearchHits);
        Assert.Contains(nameof(WorkspaceStore.SearchHits), changedProperties);

        Assert.True(_store.UnlockVault("vault-pass-123"));
        Assert.False(_store.IsVaultLockedScreenActive);
        Assert.NotEmpty(_store.Items);
        Assert.NotEmpty(_store.SearchHits);
    }

    [Fact]
    public void PerformSearchNotifiesSearchHitsAfterPopulatingResults()
    {
        _store.CreateItem("Alpha Beacon", "unique beacon payload");
        _store.CreateItem("Beta Note", "unrelated archive text");

        var events = new List<(string PropertyName, int HitCount, IReadOnlyList<string> Titles)>();
        void OnChanged(object? _, PropertyChangedEventArgs e)
        {
            if (e.PropertyName is nameof(WorkspaceStore.SearchHits) or nameof(WorkspaceStore.SearchQuery))
            {
                events.Add((
                    e.PropertyName,
                    _store.SearchHits.Count,
                    _store.SearchHits.Select(h => h.Title).ToList()));
            }
        }

        _store.PropertyChanged += OnChanged;
        try
        {
            _store.PerformSearch("beacon");
            var beaconHitsEvent = Assert.Single(events, ev => ev.PropertyName == nameof(WorkspaceStore.SearchHits));
            Assert.Equal(1, beaconHitsEvent.HitCount);
            Assert.Equal(["Alpha Beacon"], beaconHitsEvent.Titles);
            var beaconQueryEvent = Assert.Single(events, ev => ev.PropertyName == nameof(WorkspaceStore.SearchQuery));
            Assert.Equal(1, beaconQueryEvent.HitCount);

            events.Clear();
            _store.PerformSearch("unrelated");
            var unrelatedHitsEvent = Assert.Single(events, ev => ev.PropertyName == nameof(WorkspaceStore.SearchHits));
            Assert.Equal(1, unrelatedHitsEvent.HitCount);
            Assert.Equal(["Beta Note"], unrelatedHitsEvent.Titles);

            events.Clear();
            _store.PerformSearch(string.Empty);
            var clearedHitsEvent = Assert.Single(events, ev => ev.PropertyName == nameof(WorkspaceStore.SearchHits));
            Assert.Equal(0, clearedHitsEvent.HitCount);
        }
        finally
        {
            _store.PropertyChanged -= OnChanged;
        }
    }

    [Fact]
    public async Task SyncHubCoordinatorCompletionAndFailureRefreshStoreViaMarshaler()
    {
        var shouldFail = false;
        var marshaledActions = new List<Action>();
        await using var coordinator = new SyncHubCoordinator(
            _bridge,
            () =>
            {
                if (shouldFail)
                {
                    throw new InvalidOperationException("remote sync unavailable");
                }

                _bridge.CreateItem(new FfiItemCreate(
                    Id: null,
                    Kind: FfiItemKind.Markdown,
                    Title: "Remote Synced Note",
                    ContentInline: "Delivered over WebSocket sync",
                    FolderId: null,
                    TagNames: [],
                    Pinned: false,
                    Encrypt: false));

                return new FfiSyncReport(
                    PulledChanges: 1,
                    PushedAcked: 0,
                    PushedRejected: 0,
                    LastSyncedSeq: 77,
                    OutboxPending: 0);
            });

        var marshaledStore = new WorkspaceStore(_bridge, coordinator, action => marshaledActions.Add(action));
        marshaledStore.BootstrapColdStart();
        marshaledStore.ConfigureSync(new WorkspaceSyncConfiguration("http://127.0.0.1:8787"));

        var report = await coordinator.TriggerSyncAsync();
        Assert.Equal(77UL, report.LastSyncedSeq);
        Assert.Single(marshaledActions);
        Assert.DoesNotContain(marshaledStore.Items, i => i.Title == "Remote Synced Note");

        marshaledActions[0]();
        Assert.Equal(SyncStatusState.Synced, marshaledStore.SyncStatus);
        Assert.Equal(77UL, marshaledStore.LastSyncedSeq);
        Assert.Equal("Synced #77", marshaledStore.SyncStatusMessage);
        Assert.Null(marshaledStore.LastError);
        Assert.Contains(marshaledStore.Items, i => i.Title == "Remote Synced Note");

        shouldFail = true;
        await Assert.ThrowsAsync<InvalidOperationException>(() => coordinator.TriggerSyncAsync());
        Assert.Equal(2, marshaledActions.Count);

        marshaledActions[1]();
        Assert.Equal(SyncStatusState.Error, marshaledStore.SyncStatus);
        Assert.Equal("remote sync unavailable", marshaledStore.LastError);
        Assert.Equal("remote sync unavailable", marshaledStore.SyncStatusMessage);

        shouldFail = false;
        marshaledStore.AttachSyncCoordinator(null);
        var inlineStore = new WorkspaceStore(_bridge, coordinator);
        inlineStore.BootstrapColdStart();
        await coordinator.TriggerSyncAsync();
        Assert.Equal(SyncStatusState.Synced, inlineStore.SyncStatus);
        Assert.Equal(77UL, inlineStore.LastSyncedSeq);
        Assert.Contains(inlineStore.Items, i => i.Title == "Remote Synced Note");
    }

    [Fact]
    public void CommandDispatcherExposesThemeAndSecurityCommandsAndRespectsAppLock()
    {
        var themeOpened = 0;
        var securityOpened = 0;
        var workspaceLocked = 0;
        var vaultLocked = 0;
        var appLocked = false;

        var dispatcher = new WorkspaceCommandDispatcher(
            _store,
            _layout,
            onFocusSearch: null,
            onOpenThemeStudio: () => themeOpened++,
            onOpenSecurityCenter: () => securityOpened++,
            onLockWorkspace: () => workspaceLocked++,
            onLockVault: () => vaultLocked++,
            isAppLocked: () => appLocked);

        var catalog = CommandPaletteEngine.BuildCatalog();
        Assert.Contains(catalog, c => c.Id == "app.theme_studio");
        Assert.Contains(catalog, c => c.Id == "app.security_center");
        Assert.Contains(catalog, c => c.Id == "app.lock_workspace");
        Assert.Contains(catalog, c => c.Id == "app.lock_vault");

        Assert.True(dispatcher.Execute("app.theme_studio"));
        Assert.Equal(1, themeOpened);
        Assert.True(dispatcher.Execute("app.security_center"));
        Assert.Equal(1, securityOpened);
        Assert.True(dispatcher.Execute("app.settings"));
        Assert.Equal(2, securityOpened);
        Assert.True(dispatcher.Execute("app.lock_workspace"));
        Assert.Equal(1, workspaceLocked);
        Assert.True(dispatcher.Execute("app.lock_vault"));
        Assert.Equal(1, vaultLocked);

        appLocked = true;
        Assert.False(dispatcher.Execute("app.theme_studio"));
        Assert.False(dispatcher.Execute("app.security_center"));
        Assert.False(dispatcher.Execute("nav.command_palette"));
        Assert.False(dispatcher.Execute("item.new"));
        Assert.Null(dispatcher.CreateEmptyItemInActiveScope());
        Assert.False(dispatcher.SubmitQuickCapture("Blocked while locked"));
        Assert.Equal(1, themeOpened);
        Assert.Equal(2, securityOpened);
    }
}

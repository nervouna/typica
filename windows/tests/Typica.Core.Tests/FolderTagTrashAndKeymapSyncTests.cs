using System.ComponentModel;
using Typica.Core;
using Typica.Core.Editor;
using Typica.Core.Ffi;
using Xunit;

namespace Typica.Core.Tests;

public sealed class FolderTagTrashAndKeymapSyncTests : IDisposable
{
    private readonly string _tempRoot;

    public FolderTagTrashAndKeymapSyncTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-m18-{Guid.NewGuid():N}");
        Directory.CreateDirectory(_tempRoot);
    }

    public void Dispose()
    {
        if (Directory.Exists(_tempRoot))
        {
            Directory.Delete(_tempRoot, recursive: true);
        }
    }

    private (TypicaWorkspaceBridge Bridge, WorkspaceStore Store, WorkspaceLayoutState Layout, WorkspaceCommandDispatcher Dispatcher) CreateWorkspace(string name)
    {
        var root = Path.Combine(_tempRoot, name);
        var dbPath = Path.Combine(root, "workspace.db");
        var blobsDir = Path.Combine(root, "blobs");
        var bridge = TypicaWorkspaceBridge.Open(dbPath, blobsDir);
        var store = new WorkspaceStore(bridge);
        store.BootstrapColdStart();
        var layout = new WorkspaceLayoutState(1280);
        var dispatcher = new WorkspaceCommandDispatcher(store, layout);
        return (bridge, store, layout, dispatcher);
    }

    [Fact]
    public void FolderUpdateMoveAiPolicyVaultIsolationAndDelete()
    {
        var (bridge, store, _, _) = CreateWorkspace("folders");
        using var _b = bridge;
        using var _s = store;

        var root = store.CreateFolder("Root", parentId: null, isVault: false)!;
        var child = store.CreateFolder("Notes", parentId: root.Id, isVault: false)!;
        var secondParent = store.CreateFolder("Archive", parentId: null, isVault: false)!;
        Assert.Equal(FfiFolderAiPolicy.Inherit, child.AiIndexPolicy);

        var renamed = store.UpdateFolder(
            child.Id,
            new FfiFolderPatch(
                Name: "Research Notes",
                ParentId: secondParent.Id,
                ClearParent: false,
                Icon: "book",
                ClearIcon: false,
                SortOrder: 42,
                AiIndexPolicy: FfiFolderAiPolicy.Enabled));
        Assert.NotNull(renamed);
        Assert.Equal("Research Notes", renamed.Name);
        Assert.Equal(secondParent.Id, renamed.ParentId);
        Assert.Equal("book", renamed.Icon);
        Assert.Equal(42L, renamed.SortOrder);
        Assert.Equal(FfiFolderAiPolicy.Enabled, renamed.AiIndexPolicy);
        Assert.Contains(store.Folders, f => f.Id == child.Id && f.Name == "Research Notes" && f.AiIndexPolicy == FfiFolderAiPolicy.Enabled);

        var cleared = store.UpdateFolder(
            child.Id,
            new FfiFolderPatch(
                Name: null,
                ParentId: null,
                ClearParent: true,
                Icon: null,
                ClearIcon: true,
                SortOrder: null,
                AiIndexPolicy: FfiFolderAiPolicy.Disabled));
        Assert.NotNull(cleared);
        Assert.Null(cleared.ParentId);
        Assert.Null(cleared.Icon);
        Assert.Equal(FfiFolderAiPolicy.Disabled, cleared.AiIndexPolicy);

        var grandChild = store.CreateFolder("Sub", parentId: root.Id, isVault: false)!;
        var validParentsForRoot = store.GetValidParentFolders(root.Id);
        Assert.DoesNotContain(validParentsForRoot, f => f.Id == root.Id || f.Id == grandChild.Id);
        Assert.Contains(validParentsForRoot, f => f.Id == secondParent.Id);

        bridge.SetupVault("vault-pass-123");
        var vaultFolder = store.CreateFolder("Vault", parentId: null, isVault: true)!;
        var plainParent = store.CreateFolder("PlainParent", parentId: null, isVault: false)!;
        _ = store.CreateItem("Plain Note", "unencrypted", folderId: plainParent.Id)!;

        Assert.Throws<FfiException.InvalidInput>(() =>
            bridge.UpdateFolder(
                plainParent.Id,
                new FfiFolderPatch(
                    Name: null,
                    ParentId: vaultFolder.Id,
                    ClearParent: false,
                    Icon: null,
                    ClearIcon: false,
                    SortOrder: null,
                    AiIndexPolicy: null)));

        var failedVaultMove = store.UpdateFolder(
            plainParent.Id,
            new FfiFolderPatch(
                Name: null,
                ParentId: vaultFolder.Id,
                ClearParent: false,
                Icon: null,
                ClearIcon: false,
                SortOrder: null,
                AiIndexPolicy: null));
        Assert.Null(failedVaultMove);
        Assert.NotNull(store.LastError);

        store.SelectFolder(child.Id);
        Assert.Equal(child.Id, store.SelectedFolderId);
        Assert.True(store.DeleteFolder(child.Id, permanent: false));
        Assert.Null(store.SelectedFolderId);
        Assert.DoesNotContain(store.Folders, f => f.Id == child.Id);
        var deletedFolders = bridge.ListFolders(includeDeleted: true).Where(f => f.DeletedAt is not null).ToList();
        Assert.Contains(deletedFolders, f => f.Id == child.Id);

        Assert.True(store.DeleteFolder(child.Id, permanent: true));
        Assert.DoesNotContain(bridge.ListFolders(includeDeleted: true), f => f.Id == child.Id);
    }

    [Fact]
    public void TagCreateDeleteItemAssignmentAndDraftPreservation()
    {
        var (bridge, store, _, _) = CreateWorkspace("tags");
        using var _b = bridge;
        using var _s = store;

        var alphaTag = store.CreateTag("alpha", "#2563EB")!;
        var betaTag = store.CreateTag("beta", "#15803D")!;
        var workFolder = store.CreateFolder("Work")!;
        Assert.Equal(new[] { "alpha", "beta" }.ToHashSet(), store.Tags.Select(t => t.Name).ToHashSet());

        var note = store.CreateItem("Tagged Note", "Body", tagNames: ["alpha"])!;
        Assert.Equal(["alpha"], note.Tags.Select(t => t.Name).ToArray());

        store.UpdateDraft("Dirty Title Preserved", "Dirty Content Preserved");
        Assert.True(store.HasUnsavedChanges);
        Assert.False(store.AddTagToSelectedItem("   "));
        Assert.True(store.HasUnsavedChanges);
        Assert.Equal("Dirty Title Preserved", store.DraftTitle);
        Assert.Equal("Dirty Content Preserved", store.DraftContent);

        Assert.True(store.AddTagToSelectedItem("beta"));
        Assert.False(store.HasUnsavedChanges);
        Assert.Equal("Dirty Title Preserved", store.SelectedItemDetail?.Item.Title);
        Assert.Equal("Dirty Content Preserved", store.SelectedItemDetail?.Item.ContentInline);
        Assert.Equal(new[] { "alpha", "beta" }.ToHashSet(), store.SelectedItemDetail!.Tags.Select(t => t.Name).ToHashSet());

        store.UpdateDraft("Moved Title", "Moved Content");
        Assert.True(store.MoveSelectedItemToFolder(workFolder.Id));
        Assert.False(store.HasUnsavedChanges);
        Assert.Equal(workFolder.Id, store.SelectedItemDetail?.Item.FolderId);
        Assert.Equal("Moved Title", store.SelectedItemDetail?.Item.Title);
        Assert.Equal("Moved Content", store.SelectedItemDetail?.Item.ContentInline);

        store.SelectTag("beta");
        Assert.Equal([note.Item.Id], store.Items.Select(i => i.Id).ToArray());

        Assert.True(store.RemoveTagFromSelectedItem("beta"));
        Assert.Equal(["alpha"], store.SelectedItemDetail?.Tags.Select(t => t.Name).ToArray());
        Assert.Empty(store.Items);

        store.SelectTag("alpha");
        Assert.Equal("alpha", store.SelectedTagName);
        store.UpdateDraft("Still Editing", "Keep this unsaved content");
        Assert.True(store.DeleteTag(alphaTag.Id, permanent: false));
        Assert.Null(store.SelectedTagName);
        Assert.DoesNotContain(store.Tags, t => t.Id == alphaTag.Id);
        Assert.DoesNotContain(store.SelectedItemDetail!.Tags, t => t.Id == alphaTag.Id);
        Assert.True(store.HasUnsavedChanges);
        Assert.Equal("Keep this unsaved content", store.DraftContent);
        Assert.Contains(bridge.ListTags(includeDeleted: true), t => t.Id == alphaTag.Id && t.DeletedAt is not null);

        Assert.True(store.DeleteTag(betaTag.Id, permanent: true));
        Assert.DoesNotContain(bridge.ListTags(includeDeleted: true), t => t.Id == betaTag.Id);
    }

    [Fact]
    public void DistinctCaseTagsArePreservedWhenAddingSettingAndRemoving()
    {
        var (bridge, store, _, _) = CreateWorkspace("distinct-case-tags");
        using var _b = bridge;
        using var _s = store;

        var upperWork = store.CreateTag("Work")!;
        var lowerWork = store.CreateTag("work")!;
        Assert.NotEqual(upperWork.Id, lowerWork.Id);

        var note = store.CreateItem("Case Note", "Body", tagNames: ["Work"])!;
        Assert.Equal(["Work"], note.Tags.Select(t => t.Name).ToArray());

        Assert.True(store.AddTagToSelectedItem("work"));
        Assert.Equal(
            ["Work", "work"],
            store.SelectedItemDetail!.Tags.Select(t => t.Name).OrderBy(n => n, StringComparer.Ordinal).ToArray());

        Assert.False(store.RemoveTagFromSelectedItem("WORK"));
        Assert.Equal(
            ["Work", "work"],
            store.SelectedItemDetail!.Tags.Select(t => t.Name).OrderBy(n => n, StringComparer.Ordinal).ToArray());

        Assert.True(store.RemoveTagFromSelectedItem("Work"));
        Assert.Equal(["work"], store.SelectedItemDetail!.Tags.Select(t => t.Name).ToArray());

        Assert.True(store.SetSelectedItemTags(["Work", "work", "Work"]));
        Assert.Equal(
            ["Work", "work"],
            store.SelectedItemDetail!.Tags.Select(t => t.Name).OrderBy(n => n, StringComparer.Ordinal).ToArray());
    }

    [Fact]
    public void TrashListingBeyond200ActiveItemsRestoreAndPermanentPurge()
    {
        var (bridge, store, _, dispatcher) = CreateWorkspace("trash");
        using var _b = bridge;
        using var _s = store;

        var trashedOld = bridge.CreateItem(new FfiItemCreate(null, FfiItemKind.Markdown, "Old Trashed", "trash 1", null, [], false, false));
        var trashedSecond = bridge.CreateItem(new FfiItemCreate(null, FfiItemKind.Markdown, "Second Trashed", "trash 2", null, [], false, false));
        bridge.DeleteItem(trashedOld.Item.Id, permanent: false);
        bridge.DeleteItem(trashedSecond.Item.Id, permanent: false);

        for (var i = 0; i < 205; i++)
        {
            bridge.CreateItem(new FfiItemCreate(null, FfiItemKind.Markdown, $"Active Note {i}", $"active {i}", null, [], false, false));
        }

        var trashedFolder = store.CreateFolder("Old Folder")!;
        Assert.True(store.DeleteFolder(trashedFolder.Id, permanent: false));
        var trashedTag = store.CreateTag("old-tag")!;
        Assert.True(store.DeleteTag(trashedTag.Id, permanent: false));

        store.PerformSearch("Active");
        Assert.NotEmpty(store.SearchHits);

        dispatcher.SelectTrashFilter();
        Assert.True(store.TrashOnlyFilter);
        Assert.Equal(SidebarFilterMode.Trash, store.FilterMode);
        Assert.Equal(string.Empty, store.SearchQuery);
        Assert.Empty(store.SearchHits);
        Assert.False(store.IsSearching);
        Assert.Equal(new[] { trashedOld.Item.Id, trashedSecond.Item.Id }.ToHashSet(), store.Items.Select(i => i.Id).ToHashSet());
        Assert.All(store.Items, item => Assert.NotNull(item.DeletedAt));
        Assert.Contains(store.DeletedFolders, f => f.Id == trashedFolder.Id);
        Assert.Contains(store.DeletedTags, t => t.Id == trashedTag.Id);

        store.SelectItem(trashedOld.Item.Id);
        Assert.Equal(trashedOld.Item.Id, store.SelectedItemDetail?.Item.Id);
        Assert.NotNull(store.SelectedItemDetail?.Item.DeletedAt);

        var restoredSelected = dispatcher.RestoreTrashedItem(trashedOld.Item.Id);
        Assert.NotNull(restoredSelected);
        Assert.Null(restoredSelected.Item.DeletedAt);
        Assert.Equal(trashedOld.Item.Id, store.SelectedItemDetail?.Item.Id);
        Assert.Null(store.SelectedItemDetail?.Item.DeletedAt);

        store.SelectAllItems();
        var activeNote = store.CreateItem("Active Editable", "Original body")!;
        store.SelectItem(activeNote.Item.Id);
        store.UpdateDraft("Unsaved Active Title", "Unsaved Active Body");
        Assert.True(store.HasUnsavedChanges);

        store.SelectTrashFilter();
        var restoredOther = store.RestoreTrashedItem(trashedSecond.Item.Id);
        Assert.NotNull(restoredOther);
        Assert.Null(restoredOther.Item.DeletedAt);
        Assert.Equal(activeNote.Item.Id, store.SelectedItemDetail?.Item.Id);
        Assert.True(store.HasUnsavedChanges);
        Assert.Equal("Unsaved Active Title", store.DraftTitle);
        Assert.Equal("Unsaved Active Body", store.DraftContent);
        Assert.True(store.SaveDraft());

        store.SelectItem(trashedOld.Item.Id);
        store.UpdateDraft("Edited Before Trash", "Saved via flush on delete");
        Assert.True(store.DeleteSelectedItem(permanent: false));
        var restoredFlushed = store.RestoreTrashedItem(trashedOld.Item.Id);
        Assert.Equal("Edited Before Trash", restoredFlushed?.Item.Title);
        Assert.Equal("Saved via flush on delete", restoredFlushed?.Item.ContentInline);

        Assert.True(store.DeleteItem(trashedOld.Item.Id, permanent: false));
        Assert.True(store.DeleteItem(trashedSecond.Item.Id, permanent: false));
        store.SelectTrashFilter();
        Assert.True(store.DeleteItem(trashedOld.Item.Id, permanent: true));
        Assert.DoesNotContain(bridge.ListItems(new FfiItemFilter(null, null, false, null, true, 300, 0)), i => i.Id == trashedOld.Item.Id);

        Assert.True(store.PurgeTrash());
        Assert.Empty(store.Items);
        Assert.Empty(store.DeletedFolders);
        Assert.Empty(store.DeletedTags);
        Assert.DoesNotContain(bridge.ListItems(new FfiItemFilter(null, null, false, null, true, 300, 0)), i => i.Id == trashedSecond.Item.Id);
    }

    [Fact]
    public async Task RestoreTrashedItemRejectsSyncedItemWithoutMatchingLocalRevision()
    {
        using var server = new MockSyncHttpAndWsServer("pat_m18_trash_guard");
        var (bridge, store, _, _) = CreateWorkspace("trash-sync-guard");
        await using var syncCoordinator = new SyncHubCoordinator(bridge);
        store.AttachSyncCoordinator(syncCoordinator);
        using var _b = bridge;
        using var _s = store;

        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m18_trash_guard", "win-trash-guard"));

        var localCreated = store.CreateItem("Local Original", "Original local content")!;
        Assert.NotNull(await store.TriggerBackgroundSyncAsync());

        const long remoteDeletedAt = 1700000005000L;
        server.UpsertRemoteItem(
            localCreated.Item.Id,
            "markdown",
            "text/markdown",
            "Remote Edited Title",
            "Remote newer body",
            revision: 3,
            deletedAt: remoteDeletedAt);
        Assert.NotNull(await store.TriggerBackgroundSyncAsync());

        var syncedDetail = bridge.GetItem(localCreated.Item.Id);
        Assert.NotNull(syncedDetail);
        Assert.Equal("Remote Edited Title", syncedDetail.Item.Title);
        Assert.Equal("Remote newer body", syncedDetail.Item.ContentInline);
        Assert.Equal(3UL, syncedDetail.Item.Revision);
        Assert.Equal(remoteDeletedAt, syncedDetail.Item.DeletedAt);

        var outboxBeforeRestore = store.OutboxPendingCount;
        var restoreResult = store.RestoreTrashedItem(localCreated.Item.Id);
        Assert.Null(restoreResult);
        Assert.Equal("Cannot restore trashed item because no local revision matches its current synced state.", store.LastError);
        Assert.Equal(outboxBeforeRestore, store.OutboxPendingCount);

        var afterFailedRestore = bridge.GetItem(localCreated.Item.Id);
        Assert.NotNull(afterFailedRestore);
        Assert.Equal("Remote Edited Title", afterFailedRestore.Item.Title);
        Assert.Equal("Remote newer body", afterFailedRestore.Item.ContentInline);
        Assert.Equal(3UL, afterFailedRestore.Item.Revision);
        Assert.Equal(remoteDeletedAt, afterFailedRestore.Item.DeletedAt);
    }

    [Fact]
    public async Task KeymapValidationSyncConflictOfflineFallbackAndLiveControllerReload()
    {
        const string validOverrides =
            "{\"version\":1,\"imeAutoSwitch\":true,\"disabled\":[],\"global\":[{\"keys\":\"Ctrl+Alt+t\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"Typica\",\"url\":\"https://typica.dev\"}}],\"presets\":{\"default\":{\"bindings\":[]},\"vim\":{\"normal\":[]},\"emacs\":{\"bindings\":[]}}}";
        TypicaWorkspaceBridge.ValidateKeymapOverridesJson(validOverrides);
        Assert.Throws<FfiException.InvalidInput>(() => TypicaWorkspaceBridge.ValidateKeymapOverridesJson("{not-json"));
        Assert.Throws<FfiException.InvalidInput>(() =>
            TypicaWorkspaceBridge.ValidateKeymapOverridesJson("{\"version\":1,\"global\":[{\"keys\":\"Ctrl+k\",\"command\":\"unknown.cmd\"}]}"));

        using var server = new MockSyncHttpAndWsServer("pat_m18_keymap");
        var (bridge, store, _, _) = CreateWorkspace("keymap-sync");
        await using var syncCoordinator = new SyncHubCoordinator(bridge);
        store.AttachSyncCoordinator(syncCoordinator);
        using var _b = bridge;
        using var _s = store;

        using var controller = new TypicaKeymapController(FfiKeymapMode.Default, new TsfImeCoordinator(new NoOpTsfInputMethodSwitcher()));
        controller.BindToStore(store);
        var executor = new TypicaEditingCommandExecutor();
        var buffer = new TestableTextBuffer(string.Empty);

        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m18_keymap", "win-keymap-test"));

        var savedMode = await store.SaveKeymapModeAsync(FfiKeymapMode.Vim);
        Assert.Equal(FfiKeymapMode.Vim, savedMode);
        Assert.Equal(FfiKeymapMode.Vim, store.KeymapMode);
        Assert.Equal(FfiKeymapMode.Vim, controller.Mode);
        Assert.False(store.KeymapConfigIsCachedFallback);

        var savedOverrides = await store.SaveKeymapOverridesAsync(validOverrides);
        Assert.NotNull(savedOverrides);
        Assert.Equal(1UL, savedOverrides.Revision);
        Assert.Equal(store.KeymapOverridesJson, controller.OverridesJson);

        var configReqs = server.RecordedConfigRequests();
        Assert.Contains(configReqs, r => r.Method == "PUT" && r.Key == WorkspaceStore.KeymapModeConfigKey);
        Assert.Contains(configReqs, r => r.Method == "PUT" && r.Key == WorkspaceStore.KeymapOverridesConfigKey);

        _ = executor.HandleKey(new KeyInputEvent("t", Ctrl: true, Alt: true), controller, buffer);
        Assert.Equal("[Typica](https://typica.dev)", buffer.BufferText);

        var invalidSave = await store.SaveKeymapOverridesAsync("{\"version\":1,\"global\":[{\"keys\":\"Ctrl+k\",\"command\":\"unknown.cmd\"}]}");
        Assert.Null(invalidSave);
        Assert.NotNull(store.KeymapConfigError);

        server.SetConfigEntry(
            WorkspaceStore.KeymapOverridesConfigKey,
            "{\"version\":1,\"imeAutoSwitch\":true,\"disabled\":[],\"global\":[{\"keys\":\"Ctrl+Alt+t\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"RemoteV5\",\"url\":\"https://example.org\"}}],\"presets\":{}}",
            revision: 5,
            updatedAt: 5000);

        var conflictResult = await store.SaveKeymapOverridesAsync(validOverrides, baseRevision: 1);
        Assert.Null(conflictResult);
        Assert.NotNull(store.KeymapConfigConflict);
        Assert.Equal(WorkspaceStore.KeymapOverridesConfigKey, store.KeymapConfigConflict.Key);
        Assert.Equal(1UL, store.KeymapConfigConflict.LocalBaseRevision);
        Assert.Equal(5UL, store.KeymapConfigConflict.ServerRevision);
        Assert.NotNull(store.KeymapConfigError);
        Assert.Equal(5UL, store.KeymapOverridesEntry?.Revision);
        Assert.Equal(store.KeymapOverridesJson, controller.OverridesJson);

        buffer.Reset(string.Empty);
        _ = executor.HandleKey(new KeyInputEvent("t", Ctrl: true, Alt: true), controller, buffer);
        Assert.Equal("[RemoteV5](https://example.org)", buffer.BufferText);

        server.SeedConfigDelta(WorkspaceStore.KeymapModeConfigKey, "\"emacs\"", revision: 2, updatedAt: 6000);
        server.SeedConfigDelta(
            WorkspaceStore.KeymapOverridesConfigKey,
            "{\"version\":1,\"imeAutoSwitch\":true,\"disabled\":[],\"global\":[{\"keys\":\"Ctrl+Alt+t\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"SyncedV6\",\"url\":\"https://sync.example\"}}],\"presets\":{}}",
            revision: 6,
            updatedAt: 6100);
        var syncReport = await store.TriggerBackgroundSyncAsync();
        Assert.NotNull(syncReport);
        Assert.Equal(FfiKeymapMode.Emacs, store.KeymapMode);
        Assert.Equal(FfiKeymapMode.Emacs, controller.Mode);
        Assert.Equal(6UL, store.KeymapOverridesEntry?.Revision);

        buffer.Reset(string.Empty);
        _ = executor.HandleKey(new KeyInputEvent("t", Ctrl: true, Alt: true), controller, buffer);
        Assert.Equal("[SyncedV6](https://sync.example)", buffer.BufferText);

        var deltaCountBeforeWatch = server.RequestCount("GET", "/v1/sync/delta");
        var watchTask = store.WatchSyncOnceAsync(maxEvents: 1, timeoutSecs: 5, pullOnly: true);
        Assert.True(await server.WaitForWebSocketClientAsync(TimeSpan.FromSeconds(5)));

        var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(5);
        while (DateTime.UtcNow < deadline && server.RequestCount("GET", "/v1/sync/delta") <= deltaCountBeforeWatch)
        {
            await Task.Delay(15);
        }

        var modeWatchDelta = server.SeedConfigDelta(WorkspaceStore.KeymapModeConfigKey, "\"default\"", revision: 3, updatedAt: 7000);
        server.BroadcastConfigEvent(modeWatchDelta);
        var watchReport = await watchTask;
        Assert.NotNull(watchReport);
        Assert.Equal(FfiKeymapMode.Default, store.KeymapMode);
        Assert.Equal(FfiKeymapMode.Default, controller.Mode);

        store.ClearSyncConfiguration();
        await store.RefreshKeymapConfigAsync();
        Assert.True(store.KeymapConfigIsCachedFallback);
        Assert.Null(store.KeymapConfigError);

        var outboxBeforeOffline = store.OutboxPendingCount;
        var offlineMode = await store.SaveKeymapModeAsync(FfiKeymapMode.Vim);
        Assert.Equal(FfiKeymapMode.Vim, offlineMode);
        Assert.Equal(FfiKeymapMode.Vim, controller.Mode);
        Assert.True(store.OutboxPendingCount > outboxBeforeOffline);

        var offlineOverrides = await store.SaveKeymapOverridesAsync(validOverrides);
        Assert.NotNull(offlineOverrides);
        Assert.Equal(7UL, offlineOverrides.Revision);
        Assert.True(store.KeymapConfigIsCachedFallback);
        Assert.Null(store.KeymapConfigError);

        buffer.Reset(string.Empty);
        _ = executor.HandleKey(new KeyInputEvent("t", Ctrl: true, Alt: true), controller, buffer);
        Assert.Equal("[Typica](https://typica.dev)", buffer.BufferText);

        var startupRoot = Path.Combine(_tempRoot, "startup-reload");
        using (var initialBridge = TypicaWorkspaceBridge.Open(Path.Combine(startupRoot, "workspace.db"), Path.Combine(startupRoot, "blobs")))
        {
            initialBridge.SetConfig(WorkspaceStore.KeymapModeConfigKey, "\"emacs\"");
            initialBridge.SetConfig(WorkspaceStore.KeymapOverridesConfigKey, validOverrides);
        }

        using var reopenedBridge = TypicaWorkspaceBridge.Open(Path.Combine(startupRoot, "workspace.db"), Path.Combine(startupRoot, "blobs"));
        using var reopenedStore = new WorkspaceStore(reopenedBridge);
        reopenedStore.BootstrapColdStart();
        using var reopenedController = new TypicaKeymapController(FfiKeymapMode.Default);
        reopenedController.BindToStore(reopenedStore);
        Assert.Equal(FfiKeymapMode.Emacs, reopenedStore.KeymapMode);
        Assert.Equal(FfiKeymapMode.Emacs, reopenedController.Mode);
        var expectedCanonicalOverrides = TypicaWorkspaceBridge.FormatJson(validOverrides, pretty: false);
        Assert.Equal(expectedCanonicalOverrides, reopenedStore.KeymapOverridesJson);
        Assert.Equal(reopenedStore.KeymapOverridesJson, reopenedController.OverridesJson);

        var reopenedBuffer = new TestableTextBuffer(string.Empty);
        _ = executor.HandleKey(new KeyInputEvent("t", Ctrl: true, Alt: true), reopenedController, reopenedBuffer);
        Assert.Equal("[Typica](https://typica.dev)", reopenedBuffer.BufferText);
    }

    [Fact]
    public void DispatcherExposesOrganizationAndKeymapCommands()
    {
        var (bridge, store, layout, dispatcher) = CreateWorkspace("dispatcher");
        using var _b = bridge;
        using var _s = store;

        var catalog = CommandPaletteEngine.BuildCatalog();
        Assert.Contains(catalog, c => c.Id == "folder.manage");
        Assert.Contains(catalog, c => c.Id == "trash.open");
        Assert.Contains(catalog, c => c.Id == "studio.keymap");

        Assert.True(dispatcher.Execute("folder.manage"));
        Assert.True(layout.IsOrganizationDialogOpen);
        layout.CloseOrganizationDialog();

        Assert.True(dispatcher.Execute("studio.keymap"));
        Assert.True(layout.IsKeymapStudioDialogOpen);
        layout.CloseKeymapStudioDialog();

        Assert.True(dispatcher.Execute("trash.open"));
        Assert.True(store.TrashOnlyFilter);
    }

    [Fact]
    public async Task RemoteSensitiveKeymapOverridesRequireLocalApprovalAcrossFetchSyncWatchLockAndRestart()
    {
        using var server = new MockSyncHttpAndWsServer("pat_remote_keymap_approval");
        var root = Path.Combine(_tempRoot, "keymap-remote-approval");
        var dbPath = Path.Combine(root, "workspace.db");
        var blobsDir = Path.Combine(root, "blobs");

        var bridge = TypicaWorkspaceBridge.Open(dbPath, blobsDir);
        await using var syncCoordinator = new SyncHubCoordinator(bridge);
        var store = new WorkspaceStore(bridge, syncCoordinator);
        store.BootstrapColdStart();

        var dispatchedCommands = new List<string>();
        var executor = new TypicaEditingCommandExecutor(cmd => dispatchedCommands.Add(cmd));
        var buffer = new TestableTextBuffer(string.Empty);
        var controller = new TypicaKeymapController(
            FfiKeymapMode.Default,
            new TsfImeCoordinator(new NoOpTsfInputMethodSwitcher()));
        controller.BindToStore(store);

        const string localBaselineJson =
            "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+b\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"Local\",\"url\":\"https://local.example\"}},{\"keys\":\"Ctrl+Alt+s\",\"command\":\"item.save\"}]}";

        try
        {
            store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_remote_keymap_approval", "win-approval-test"));

            var savedLocal = await store.SaveKeymapOverridesAsync(localBaselineJson);
            Assert.NotNull(savedLocal);
            Assert.Null(store.PendingRemoteKeymapOverrides);
            Assert.Equal(savedLocal.ValueJson, store.KeymapOverridesJson);
            Assert.True(store.IsActiveKeymapOverridesLocallyApproved);
            Assert.Equal(store.KeymapOverridesJson, controller.OverridesJson);

            _ = executor.HandleKey(new KeyInputEvent("s", Ctrl: true, Alt: true), controller, buffer);
            Assert.Contains("item.save", dispatchedCommands);

            const string remoteSensitiveV5 =
                "{\"version\":1,\"imeAutoSwitch\":true,\"disabled\":[],\"global\":[{\"keys\":\"Ctrl+Alt+d\",\"command\":\"item.delete\"},{\"keys\":\"Ctrl+Alt+l\",\"command\":\"app.lock_vault\"}],\"presets\":{}}";
            server.SetConfigEntry(WorkspaceStore.KeymapOverridesConfigKey, remoteSensitiveV5, revision: 5, updatedAt: 5000);

            await store.RefreshKeymapConfigAsync();
            Assert.Equal(5UL, store.KeymapOverridesEntry?.Revision);
            Assert.Equal(5UL, store.PendingRemoteKeymapOverrides?.Revision);
            Assert.Equal(
                new[] { "item.delete", "app.lock_vault" },
                store.PendingRemoteKeymapOverrides?.SensitiveCommands);
            Assert.Equal(savedLocal.ValueJson, store.KeymapOverridesJson);
            Assert.Equal(savedLocal.ValueJson, controller.OverridesJson);
            Assert.True(store.IsActiveKeymapOverridesLocallyApproved);

            dispatchedCommands.Clear();
            var unapprovedResult = executor.HandleKey(new KeyInputEvent("d", Ctrl: true, Alt: true), controller, buffer);
            Assert.DoesNotContain("item.delete", unapprovedResult.Commands);
            Assert.DoesNotContain("item.delete", dispatchedCommands);

            buffer.Reset(string.Empty);
            _ = executor.HandleKey(new KeyInputEvent("b", Ctrl: true, Alt: true), controller, buffer);
            Assert.Equal("[Local](https://local.example)", buffer.BufferText);

            bridge.SetupVault("vault-approval-pass");
            store.LockVault();
            Assert.Null(store.PendingRemoteKeymapOverrides);
            Assert.Null(store.KeymapOverridesJson);

            Assert.True(store.UnlockVault("vault-approval-pass"));
            Assert.Equal(5UL, store.PendingRemoteKeymapOverrides?.Revision);
            Assert.Equal(
                new[] { "item.delete", "app.lock_vault" },
                store.PendingRemoteKeymapOverrides?.SensitiveCommands);
            Assert.Equal(savedLocal.ValueJson, store.KeymapOverridesJson);
            Assert.Equal(savedLocal.ValueJson, controller.OverridesJson);
        }
        finally
        {
            controller.Dispose();
            await store.DisposeAsync();
            bridge.Dispose();
        }

        using (var reopenedBridge = TypicaWorkspaceBridge.Open(dbPath, blobsDir))
        await using (var reopenedSync = new SyncHubCoordinator(reopenedBridge))
        await using (var reopenedStore = new WorkspaceStore(reopenedBridge, reopenedSync))
        using (var reopenedController = new TypicaKeymapController(FfiKeymapMode.Default))
        {
            reopenedStore.BootstrapColdStart();
            Assert.True(reopenedStore.UnlockVault("vault-approval-pass"));
            reopenedController.BindToStore(reopenedStore);
            reopenedStore.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_remote_keymap_approval", "win-approval-test"));

            Assert.Equal(5UL, reopenedStore.PendingRemoteKeymapOverrides?.Revision);
            Assert.Equal(
                new[] { "item.delete", "app.lock_vault" },
                reopenedStore.PendingRemoteKeymapOverrides?.SensitiveCommands);
            Assert.Equal(TypicaWorkspaceBridge.FormatJson(localBaselineJson, pretty: false), reopenedStore.KeymapOverridesJson);
            Assert.Equal(reopenedStore.KeymapOverridesJson, reopenedController.OverridesJson);

            var rejected = reopenedStore.RejectPendingRemoteKeymapOverrides();
            Assert.NotNull(rejected);
            Assert.Null(reopenedStore.PendingRemoteKeymapOverrides);
            Assert.Equal(TypicaWorkspaceBridge.FormatJson(localBaselineJson, pretty: false), reopenedStore.KeymapOverridesJson);

            await reopenedStore.RefreshKeymapConfigAsync();
            Assert.Null(reopenedStore.PendingRemoteKeymapOverrides);
            Assert.Equal(TypicaWorkspaceBridge.FormatJson(localBaselineJson, pretty: false), reopenedStore.KeymapOverridesJson);

            const string remoteSensitiveV6 =
                "{\"version\":1,\"imeAutoSwitch\":true,\"disabled\":[],\"global\":[{\"keys\":\"Ctrl+Alt+l\",\"command\":\"app.lock_vault\"}],\"presets\":{}}";
            server.SeedConfigDelta(WorkspaceStore.KeymapOverridesConfigKey, remoteSensitiveV6, revision: 6, updatedAt: 6000);
            var syncReport = await reopenedStore.TriggerBackgroundSyncAsync();
            Assert.NotNull(syncReport);
            Assert.Equal(6UL, reopenedStore.PendingRemoteKeymapOverrides?.Revision);
            Assert.Equal(new[] { "app.lock_vault" }, reopenedStore.PendingRemoteKeymapOverrides?.SensitiveCommands);
            Assert.Equal(TypicaWorkspaceBridge.FormatJson(localBaselineJson, pretty: false), reopenedStore.KeymapOverridesJson);

            var approved = reopenedStore.ApprovePendingRemoteKeymapOverrides();
            Assert.NotNull(approved);
            Assert.Null(reopenedStore.PendingRemoteKeymapOverrides);
            Assert.True(reopenedStore.IsActiveKeymapOverridesLocallyApproved);
            Assert.Equal(approved.ValueJson, reopenedStore.KeymapOverridesJson);
            Assert.Equal(reopenedStore.KeymapOverridesJson, reopenedController.OverridesJson);

            var approvedCommands = new List<string>();
            var approvedExecutor = new TypicaEditingCommandExecutor(cmd => approvedCommands.Add(cmd));
            var approvedBuffer = new TestableTextBuffer(string.Empty);
            _ = approvedExecutor.HandleKey(new KeyInputEvent("l", Ctrl: true, Alt: true), reopenedController, approvedBuffer);
            Assert.Contains("app.lock_vault", approvedCommands);
        }

        using (var persistedBridge = TypicaWorkspaceBridge.Open(dbPath, blobsDir))
        await using (var persistedSync = new SyncHubCoordinator(persistedBridge))
        await using (var persistedStore = new WorkspaceStore(persistedBridge, persistedSync))
        using (var persistedController = new TypicaKeymapController(FfiKeymapMode.Default))
        {
            persistedStore.BootstrapColdStart();
            Assert.True(persistedStore.UnlockVault("vault-approval-pass"));
            persistedController.BindToStore(persistedStore);
            persistedStore.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_remote_keymap_approval", "win-approval-test"));

            Assert.Null(persistedStore.PendingRemoteKeymapOverrides);
            Assert.True(persistedStore.IsActiveKeymapOverridesLocallyApproved);
            Assert.Contains("app.lock_vault", persistedStore.KeymapOverridesJson);
            Assert.Equal(persistedStore.KeymapOverridesJson, persistedController.OverridesJson);

            var deltaCountBeforeWatch = server.RequestCount("GET", "/v1/sync/delta");
            var watchTask = persistedStore.WatchSyncOnceAsync(maxEvents: 1, timeoutSecs: 5, pullOnly: true);
            Assert.True(await server.WaitForWebSocketClientAsync(TimeSpan.FromSeconds(5)));

            var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(5);
            while (DateTime.UtcNow < deadline && server.RequestCount("GET", "/v1/sync/delta") <= deltaCountBeforeWatch)
            {
                await Task.Delay(15);
            }

            const string remoteSensitiveV7 =
                "{\"version\":1,\"imeAutoSwitch\":true,\"disabled\":[],\"global\":[{\"keys\":\"Ctrl+Alt+e\",\"command\":\"item.export\"}],\"presets\":{}}";
            var watchDelta = server.SeedConfigDelta(WorkspaceStore.KeymapOverridesConfigKey, remoteSensitiveV7, revision: 7, updatedAt: 7000);
            server.BroadcastConfigEvent(watchDelta);
            var watchReport = await watchTask;
            Assert.NotNull(watchReport);
            Assert.Equal(7UL, persistedStore.PendingRemoteKeymapOverrides?.Revision);
            Assert.Equal(new[] { "item.export" }, persistedStore.PendingRemoteKeymapOverrides?.SensitiveCommands);
            Assert.Contains("app.lock_vault", persistedStore.KeymapOverridesJson);

            const string localNewJson = "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+n\",\"command\":\"item.new\"}]}";
            var savedOverride = await persistedStore.SaveKeymapOverridesAsync(localNewJson);
            Assert.NotNull(savedOverride);
            Assert.Null(persistedStore.PendingRemoteKeymapOverrides);
            Assert.True(persistedStore.IsActiveKeymapOverridesLocallyApproved);
            Assert.Contains("item.new", persistedStore.KeymapOverridesJson);
            Assert.Equal(persistedStore.KeymapOverridesJson, persistedController.OverridesJson);
        }
    }

    [Fact]
    public async Task LocalKeymapSaveOnlyGrantsApprovalWhenPutResponseMatchesSubmittedPayload()
    {
        using var server = new MockSyncHttpAndWsServer("pat_keymap_put_digest");
        var (bridge, store, _, _) = CreateWorkspace("keymap-put-digest");
        await using var syncCoordinator = new SyncHubCoordinator(bridge);
        store.AttachSyncCoordinator(syncCoordinator);
        using var _b = bridge;
        using var _s = store;

        var dispatchedCommands = new List<string>();
        var executor = new TypicaEditingCommandExecutor(cmd => dispatchedCommands.Add(cmd));
        var buffer = new TestableTextBuffer(string.Empty);
        using var controller = new TypicaKeymapController(
            FfiKeymapMode.Default,
            new TsfImeCoordinator(new NoOpTsfInputMethodSwitcher()));
        controller.BindToStore(store);

        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_keymap_put_digest", "win-put-digest-test"));

        const string baselineSubmitted =
            "{\"version\":1,\"imeAutoSwitch\":true,\"global\":[{\"keys\":\"Ctrl+Alt+b\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"Base\",\"url\":\"https://base.example\"}}]}";
        const string baselineReordered =
            "{\"global\":[{\"args\":{\"url\":\"https://base.example\",\"text\":\"Base\"},\"command\":\"editor.insert_link\",\"keys\":\"Ctrl+Alt+b\"}],\"imeAutoSwitch\":true,\"version\":1}";
        const string submittedSafe =
            "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+k\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"Safe\",\"url\":\"https://safe.example\"}}]}";
        const string mismatchedSensitive =
            "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+d\",\"command\":\"item.delete\"},{\"keys\":\"Ctrl+Alt+l\",\"command\":\"app.lock_vault\"}]}";
        const string mismatchedExport =
            "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+e\",\"command\":\"item.export\"}]}";
        const string submittedSensitive =
            "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+n\",\"command\":\"item.new\"}]}";
        const string submittedSensitiveReordered =
            "{\"global\":[{\"command\":\"item.new\",\"keys\":\"Ctrl+Alt+n\"}],\"version\":1}";

        server.QueueConfigPutResponseOverride(WorkspaceStore.KeymapOverridesConfigKey, baselineReordered, revision: 1);
        var savedBaseline = await store.SaveKeymapOverridesAsync(baselineSubmitted);
        Assert.NotNull(savedBaseline);
        Assert.Null(store.PendingRemoteKeymapOverrides);
        Assert.True(store.IsActiveKeymapOverridesLocallyApproved);
        var expectedBaseline = TypicaWorkspaceBridge.FormatJson(baselineReordered, pretty: false);
        Assert.Equal(expectedBaseline, store.KeymapOverridesJson);
        Assert.Equal(expectedBaseline, controller.OverridesJson);

        server.QueueConfigPutResponseOverride(WorkspaceStore.KeymapOverridesConfigKey, mismatchedSensitive, revision: 2);
        var mismatchedSave = await store.SaveKeymapOverridesAsync(submittedSafe);
        Assert.NotNull(mismatchedSave);
        Assert.Equal(2UL, store.PendingRemoteKeymapOverrides?.Revision);
        Assert.Equal(
            new[] { "item.delete", "app.lock_vault" },
            store.PendingRemoteKeymapOverrides?.SensitiveCommands);
        Assert.Equal(expectedBaseline, store.KeymapOverridesJson);
        Assert.Equal(expectedBaseline, controller.OverridesJson);
        Assert.True(store.IsActiveKeymapOverridesLocallyApproved);
        Assert.Equal("Remote keymap.overrides (rev 2) requires local approval.", store.KeymapConfigStatusMessage);

        var blockedDelete = executor.HandleKey(new KeyInputEvent("d", Ctrl: true, Alt: true), controller, buffer);
        Assert.DoesNotContain("item.delete", blockedDelete.Commands);
        Assert.DoesNotContain("item.delete", dispatchedCommands);

        buffer.Reset(string.Empty);
        _ = executor.HandleKey(new KeyInputEvent("b", Ctrl: true, Alt: true), controller, buffer);
        Assert.Equal("[Base](https://base.example)", buffer.BufferText);

        server.QueueConfigPutResponseOverride(WorkspaceStore.KeymapOverridesConfigKey, mismatchedExport, revision: 3);
        var genericMismatchedPut = await store.PutRemoteConfigAsync(
            WorkspaceStore.KeymapOverridesConfigKey,
            submittedSafe,
            baseRevision: 2);
        Assert.NotNull(genericMismatchedPut);
        Assert.Equal(3UL, store.PendingRemoteKeymapOverrides?.Revision);
        Assert.Equal(new[] { "item.export" }, store.PendingRemoteKeymapOverrides?.SensitiveCommands);
        Assert.Equal(expectedBaseline, store.KeymapOverridesJson);
        Assert.Equal(expectedBaseline, controller.OverridesJson);
        Assert.Equal("Remote keymap.overrides (rev 3) requires local approval.", store.KeymapConfigStatusMessage);

        var blockedExport = executor.HandleKey(new KeyInputEvent("e", Ctrl: true, Alt: true), controller, buffer);
        Assert.DoesNotContain("item.export", blockedExport.Commands);

        server.QueueConfigPutResponseOverride(WorkspaceStore.KeymapOverridesConfigKey, submittedSensitiveReordered, revision: 4);
        var matchedGenericPut = await store.PutRemoteConfigAsync(
            WorkspaceStore.KeymapOverridesConfigKey,
            submittedSensitive,
            baseRevision: 3);
        Assert.NotNull(matchedGenericPut);
        Assert.Null(store.PendingRemoteKeymapOverrides);
        Assert.True(store.IsActiveKeymapOverridesLocallyApproved);
        var expectedSensitive = TypicaWorkspaceBridge.FormatJson(submittedSensitiveReordered, pretty: false);
        Assert.Equal(expectedSensitive, store.KeymapOverridesJson);
        Assert.Equal(expectedSensitive, controller.OverridesJson);

        var approvedNew = executor.HandleKey(new KeyInputEvent("n", Ctrl: true, Alt: true), controller, buffer);
        Assert.Contains("item.new", approvedNew.Commands);
    }
}

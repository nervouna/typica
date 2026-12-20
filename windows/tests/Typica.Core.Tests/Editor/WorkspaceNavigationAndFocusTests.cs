using Typica.Core;
using Typica.Core.Editor;
using Typica.Core.Ffi;
using Xunit;

namespace Typica.Core.Tests.Editor;

public sealed class WorkspaceNavigationAndFocusTests : IDisposable
{
    private readonly string _tempRoot;

    public WorkspaceNavigationAndFocusTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-nav-focus-{Guid.NewGuid():N}");
        Directory.CreateDirectory(_tempRoot);
    }

    public void Dispose()
    {
        if (Directory.Exists(_tempRoot))
        {
            Directory.Delete(_tempRoot, recursive: true);
        }
    }

    private (
        TypicaWorkspaceBridge Bridge,
        WorkspaceStore Store,
        WorkspaceLayoutState Layout,
        WorkspaceCommandDispatcher Dispatcher,
        List<string> SearchFocusCalls) CreateWorkspace(
        string name = "main",
        double initialWidth = 1280,
        Func<bool>? isAppLocked = null)
    {
        var root = Path.Combine(_tempRoot, name);
        var locations = TypicaWorkspaceBridge.DefaultStorageLocations(root);
        var bridge = TypicaWorkspaceBridge.Open(locations);
        var store = new WorkspaceStore(bridge, isAppLocked: isAppLocked);
        store.BootstrapColdStart();
        var layout = new WorkspaceLayoutState(initialWidth);
        var searchFocusCalls = new List<string>();
        var dispatcher = new WorkspaceCommandDispatcher(
            store,
            layout,
            onFocusSearch: () => searchFocusCalls.Add("search"),
            isAppLocked: isAppLocked);
        return (bridge, store, layout, dispatcher, searchFocusCalls);
    }

    [Fact]
    public void PaneFocusCommandsRestoreVisibilityAndPreserveDirtyDraft()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("pane-focus");
        using var _ = bridge;

        var note = store.CreateItem("Focus Note", "Initial body");
        Assert.NotNull(note);
        Assert.True(dispatcher.SelectItem(note.Item.Id));

        store.UpdateDraft("Focus Note", "Unsaved dirty body");
        Assert.True(store.HasUnsavedChanges);

        layout.ToggleSidebar();
        layout.ToggleInspector();
        Assert.False(layout.IsSidebarVisible);
        Assert.False(layout.IsInspectorVisible);

        layout.OpenCommandPalette();
        var token0 = layout.FocusRequestToken;

        Assert.True(dispatcher.Execute("nav.focus_sidebar"));
        Assert.Equal(WorkspacePaneFocus.Sidebar, layout.FocusedPane);
        Assert.True(layout.IsSidebarVisible);
        Assert.False(layout.IsEditorFocused);
        Assert.False(layout.IsSearchFocused);
        Assert.False(layout.IsCommandPaletteOpen);
        Assert.True(layout.FocusRequestToken > token0);
        Assert.True(store.HasUnsavedChanges);
        Assert.Equal("Unsaved dirty body", store.DraftContent);

        var token1 = layout.FocusRequestToken;
        layout.ToggleSidebar();
        Assert.False(layout.IsSidebarVisible);
        Assert.Equal(WorkspacePaneFocus.Editor, layout.FocusedPane);

        Assert.True(dispatcher.Execute("nav.focus_list"));
        Assert.Equal(WorkspacePaneFocus.List, layout.FocusedPane);
        Assert.False(layout.IsEditorFocused);
        Assert.True(layout.FocusRequestToken > token1);
        Assert.True(store.HasUnsavedChanges);

        var token2 = layout.FocusRequestToken;
        Assert.True(dispatcher.Execute("nav.focus_inspector"));
        Assert.Equal(WorkspacePaneFocus.Inspector, layout.FocusedPane);
        Assert.True(layout.IsInspectorVisible);
        Assert.False(layout.IsEditorFocused);
        Assert.True(layout.FocusRequestToken > token2);
        Assert.True(store.HasUnsavedChanges);

        var token3 = layout.FocusRequestToken;
        Assert.True(dispatcher.Execute("nav.focus_editor"));
        Assert.Equal(WorkspacePaneFocus.Editor, layout.FocusedPane);
        Assert.True(layout.IsEditorFocused);
        Assert.False(layout.IsSearchFocused);
        Assert.True(layout.FocusRequestToken > token3);
        Assert.Equal("Unsaved dirty body", store.DraftContent);

        var token4 = layout.FocusRequestToken;
        Assert.True(dispatcher.Execute("nav.focus_editor"));
        Assert.True(layout.FocusRequestToken > token4);

        Assert.True(dispatcher.Execute("nav.search"));
        Assert.Equal(WorkspacePaneFocus.List, layout.FocusedPane);
        Assert.True(layout.IsSearchFocused);
        Assert.False(layout.IsEditorFocused);
    }

    [Fact]
    public void PaneFocusInNarrowModeUpdatesVisibilityAndRespectsVaultAndTrashGuards()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("narrow-focus", initialWidth: 500);
        using var _ = bridge;

        Assert.Equal(WorkspaceBreakpoint.Narrow, layout.Breakpoint);
        Assert.False(layout.IsSidebarVisible);
        Assert.False(layout.IsInspectorVisible);

        bridge.SetupVault("correct horse battery staple");
        var folder = store.CreateFolder("Narrow Vault", isVault: true);
        Assert.NotNull(folder);
        var secret = store.CreateItem("Secret", "Top secret", FfiItemKind.Markdown, folder.Id, encrypt: true);
        Assert.NotNull(secret);
        dispatcher.SelectFolder(folder.Id);
        Assert.True(dispatcher.SelectItem(secret.Item.Id));

        Assert.True(dispatcher.Execute("nav.focus_sidebar"));
        Assert.Equal(WorkspacePaneFocus.Sidebar, layout.FocusedPane);
        Assert.True(layout.IsSidebarVisible);
        Assert.False(layout.IsInspectorVisible);

        Assert.True(dispatcher.Execute("nav.focus_list"));
        Assert.Equal(WorkspacePaneFocus.List, layout.FocusedPane);
        Assert.False(layout.IsSidebarVisible);
        Assert.False(layout.IsInspectorVisible);

        Assert.True(dispatcher.Execute("nav.focus_inspector"));
        Assert.Equal(WorkspacePaneFocus.Inspector, layout.FocusedPane);
        Assert.False(layout.IsSidebarVisible);
        Assert.True(layout.IsInspectorVisible);

        Assert.True(dispatcher.Execute("nav.focus_editor"));
        Assert.Equal(WorkspacePaneFocus.Editor, layout.FocusedPane);
        Assert.False(layout.IsSidebarVisible);
        Assert.False(layout.IsInspectorVisible);
        Assert.True(layout.IsEditorFocused);

        Assert.True(dispatcher.Execute("app.lock_vault"));
        Assert.True(store.IsVaultLockedScreenActive);
        Assert.False(layout.IsEditorFocused);
        Assert.False(dispatcher.Execute("nav.focus_editor"));
        Assert.False(dispatcher.Execute("nav.focus_sidebar"));
        Assert.False(dispatcher.Execute("nav.focus_list"));
        Assert.False(dispatcher.Execute("nav.focus_inspector"));
        Assert.False(layout.IsEditorFocused);

        Assert.True(store.UnlockVault("correct horse battery staple"));
        Assert.True(store.DeleteItem(secret.Item.Id, permanent: false));
        store.SelectTrashFilter();
        Assert.True(dispatcher.SelectItem(secret.Item.Id));
        Assert.True(dispatcher.Execute("nav.focus_editor"));
        Assert.False(layout.IsEditorFocused);
    }

    [Fact]
    public void BackAndForwardHistoryAvoidsConsecutiveDuplicatesAndCommitsDirtyDrafts()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("history");
        using var _ = bridge;

        var itemA = store.CreateItem("Alpha", "Body A")!;
        var itemB = store.CreateItem("Beta", "Body B")!;
        Assert.True(dispatcher.SelectItem(itemB.Item.Id));
        var itemC = store.CreateItem("Gamma", "Body C")!;

        Assert.Equal(new[] { itemA.Item.Id, itemB.Item.Id }, layout.NavigationBackStack);
        Assert.Empty(layout.NavigationForwardStack);
        Assert.True(layout.CanNavigateBack);
        Assert.False(layout.CanNavigateForward);

        store.UpdateDraft("Gamma", "Body C edited");
        Assert.True(store.HasUnsavedChanges);

        Assert.True(dispatcher.Execute("nav.back"));
        Assert.Equal(itemB.Item.Id, layout.SelectedItemId);
        Assert.Equal(itemB.Item.Id, store.SelectedItemDetail?.Item.Id);
        Assert.Equal(new[] { itemA.Item.Id }, layout.NavigationBackStack);
        Assert.Equal(new[] { itemC.Item.Id }, layout.NavigationForwardStack);
        Assert.Equal("Body C edited", bridge.GetItem(itemC.Item.Id)?.Item.ContentInline);
        Assert.False(store.HasUnsavedChanges);

        Assert.True(dispatcher.Execute("nav.back"));
        Assert.Equal(itemA.Item.Id, layout.SelectedItemId);
        Assert.Empty(layout.NavigationBackStack);
        Assert.Equal(new[] { itemC.Item.Id, itemB.Item.Id }, layout.NavigationForwardStack);
        Assert.False(layout.CanNavigateBack);
        Assert.True(layout.CanNavigateForward);

        Assert.False(dispatcher.Execute("nav.back"));
        Assert.Equal(itemA.Item.Id, layout.SelectedItemId);
        Assert.Equal(new[] { itemC.Item.Id, itemB.Item.Id }, layout.NavigationForwardStack);

        Assert.True(dispatcher.Execute("nav.forward"));
        Assert.Equal(itemB.Item.Id, layout.SelectedItemId);
        Assert.Equal(new[] { itemA.Item.Id }, layout.NavigationBackStack);
        Assert.Equal(new[] { itemC.Item.Id }, layout.NavigationForwardStack);

        var itemD = store.CreateItem("Delta", "Body D")!;
        Assert.Equal(new[] { itemA.Item.Id, itemB.Item.Id }, layout.NavigationBackStack);
        Assert.Empty(layout.NavigationForwardStack);

        bridge.DeleteItem(itemB.Item.Id, permanent: true);
        Assert.True(dispatcher.Execute("nav.back"));
        Assert.Equal(itemA.Item.Id, layout.SelectedItemId);
        Assert.Empty(layout.NavigationBackStack);
        Assert.Equal(new[] { itemD.Item.Id }, layout.NavigationForwardStack);
        Assert.DoesNotContain(itemB.Item.Id, layout.OpenTabItemIds);
    }

    [Fact]
    public void TabCyclingAndClosingHandlesNeighborsDirtyDraftsBackgroundCloseAndEmacsAliases()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("tabs");
        using var _ = bridge;

        var itemA = store.CreateItem("Tab A", "Content A")!;
        var itemB = store.CreateItem("Tab B", "Content B")!;
        var itemC = store.CreateItem("Tab C", "Content C")!;

        Assert.True(dispatcher.SelectItem(itemA.Item.Id));
        Assert.True(dispatcher.SelectItem(itemB.Item.Id));
        Assert.True(dispatcher.SelectItem(itemC.Item.Id));
        Assert.True(dispatcher.SelectItem(itemA.Item.Id));

        Assert.Equal(new[] { itemA.Item.Id, itemB.Item.Id, itemC.Item.Id }, layout.OpenTabItemIds);
        Assert.Equal(itemA.Item.Id, layout.SelectedItemId);

        store.UpdateDraft("Tab A", "Content A updated");
        Assert.True(dispatcher.Execute("nav.next_tab"));
        Assert.Equal(itemB.Item.Id, layout.SelectedItemId);
        Assert.Equal("Content A updated", bridge.GetItem(itemA.Item.Id)?.Item.ContentInline);

        Assert.True(dispatcher.Execute("emacs.switch_buffer"));
        Assert.Equal(itemC.Item.Id, layout.SelectedItemId);

        Assert.True(dispatcher.Execute("nav.next_tab"));
        Assert.Equal(itemA.Item.Id, layout.SelectedItemId);

        Assert.True(dispatcher.Execute("nav.prev_tab"));
        Assert.Equal(itemC.Item.Id, layout.SelectedItemId);

        Assert.True(dispatcher.Execute("nav.prev_tab"));
        Assert.Equal(itemB.Item.Id, layout.SelectedItemId);

        store.UpdateDraft("Tab A", "Wait");
        store.UpdateDraft("Tab B", "Content B updated");
        Assert.True(dispatcher.CloseTab(itemA.Item.Id));
        Assert.Equal(itemB.Item.Id, layout.SelectedItemId);
        Assert.Equal(new[] { itemB.Item.Id, itemC.Item.Id }, layout.OpenTabItemIds);
        Assert.True(store.HasUnsavedChanges);
        Assert.Equal("Content B updated", store.DraftContent);

        Assert.True(dispatcher.SelectTab(itemA.Item.Id));
        Assert.Equal("Content B updated", bridge.GetItem(itemB.Item.Id)?.Item.ContentInline);
        Assert.True(dispatcher.SelectTab(itemB.Item.Id));

        store.UpdateDraft("Tab B", "Content B closed");
        Assert.True(dispatcher.Execute("nav.close_tab"));
        Assert.Equal(new[] { itemC.Item.Id, itemA.Item.Id }, layout.OpenTabItemIds);
        Assert.Equal(itemC.Item.Id, layout.SelectedItemId);
        Assert.Equal("Content B closed", bridge.GetItem(itemB.Item.Id)?.Item.ContentInline);

        Assert.True(dispatcher.Execute("emacs.kill_buffer"));
        Assert.Equal(new[] { itemA.Item.Id }, layout.OpenTabItemIds);
        Assert.Equal(itemA.Item.Id, layout.SelectedItemId);

        Assert.True(dispatcher.Execute("nav.close_tab"));
        Assert.Empty(layout.OpenTabItemIds);
        Assert.Null(layout.SelectedItemId);
        Assert.Null(store.SelectedItemDetail);
        Assert.Equal(string.Empty, store.DraftContent);

        Assert.False(dispatcher.Execute("nav.close_tab"));
        Assert.Null(layout.SelectedItemId);
    }

    [Fact]
    public void EditorExecutorRoutesEmacsBufferAndVimQuitCommandsAndAppLockBlocksAll()
    {
        var appLocked = false;
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("executor-and-lock", isAppLocked: () => appLocked);
        using var scopeBridge = bridge;

        var itemA = store.CreateItem("One", "1")!;
        var itemB = store.CreateItem("Two", "2")!;
        Assert.True(dispatcher.SelectItem(itemA.Item.Id));
        Assert.True(dispatcher.SelectItem(itemB.Item.Id));

        var executor = new TypicaEditingCommandExecutor(cmd => _ = dispatcher.Execute(cmd));
        var buffer = new TestableTextBuffer("hello");

        executor.Execute(
            new FfiCommandInvocation(
                CommandId: "emacs.switch_buffer",
                Count: 1,
                Register: null,
                Operator: null,
                Target: null,
                CharArg: null,
                TextArg: null,
                ArgsJson: null),
            buffer,
            FfiKeymapMode.Emacs);
        Assert.Equal(itemA.Item.Id, layout.SelectedItemId);

        executor.Execute(
            new FfiCommandInvocation(
                CommandId: "emacs.kill_buffer",
                Count: 1,
                Register: null,
                Operator: null,
                Target: null,
                CharArg: null,
                TextArg: null,
                ArgsJson: null),
            buffer,
            FfiKeymapMode.Emacs);
        Assert.Equal(new[] { itemB.Item.Id }, layout.OpenTabItemIds);
        Assert.Equal(itemB.Item.Id, layout.SelectedItemId);

        executor.Execute(
            new FfiCommandInvocation(
                CommandId: "vim.ex_command",
                Count: 1,
                Register: null,
                Operator: null,
                Target: null,
                CharArg: null,
                TextArg: ":q",
                ArgsJson: null),
            buffer,
            FfiKeymapMode.Vim);
        Assert.Empty(layout.OpenTabItemIds);
        Assert.Null(layout.SelectedItemId);

        var catalog = CommandPaletteEngine.BuildCatalog();
        var ids = catalog.Select(c => c.Id).ToHashSet(StringComparer.Ordinal);
        var expectedIds = new[]
        {
            "nav.focus_sidebar",
            "nav.focus_list",
            "nav.focus_editor",
            "nav.focus_inspector",
            "nav.back",
            "nav.forward",
            "nav.next_tab",
            "nav.prev_tab",
            "nav.close_tab",
            "emacs.switch_buffer",
            "emacs.kill_buffer"
        };
        foreach (var id in expectedIds)
        {
            Assert.Contains(id, ids);
            Assert.NotEmpty(CommandPaletteEngine.Filter(catalog, id));
        }

        Assert.True(dispatcher.SelectItem(itemA.Item.Id));
        Assert.True(dispatcher.SelectItem(itemB.Item.Id));
        Assert.True(dispatcher.Execute("nav.focus_inspector"));

        appLocked = true;
        Assert.False(dispatcher.Execute("app.lock_workspace"));
        layout.ResetNavigationAndFocusState();
        foreach (var id in expectedIds)
        {
            Assert.False(dispatcher.Execute(id));
        }
        Assert.Null(layout.FocusedPane);
        Assert.Empty(layout.OpenTabItemIds);
        Assert.Empty(layout.NavigationBackStack);
        Assert.Empty(layout.NavigationForwardStack);
        Assert.Null(layout.SelectedItemId);
    }

    [Fact]
    public void NavigationAndTabClosePreserveDirtyDraftWhenCommitFails()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("conflict-guard");
        using var _ = bridge;

        var itemA = store.CreateItem("First", "One")!;
        var itemB = store.CreateItem("Second", "Two")!;

        store.UpdateDraft("Second", "Unsaved conflict edit");
        Assert.True(store.HasUnsavedChanges);

        bridge.PatchItem(
            itemB.Item.Id,
            new FfiItemPatch(
                Title: null,
                ContentInline: "External update",
                ClearContent: false,
                FolderId: null,
                ClearFolder: false,
                Pinned: null,
                Archived: null,
                TagNames: null,
                BaseRevision: itemB.Item.Revision));

        Assert.False(dispatcher.Execute("nav.back"));
        Assert.Equal(itemB.Item.Id, layout.SelectedItemId);
        Assert.Equal("Unsaved conflict edit", store.DraftContent);
        Assert.Equal(new[] { itemA.Item.Id }, layout.NavigationBackStack);
        Assert.Empty(layout.NavigationForwardStack);
        Assert.NotNull(store.ActiveConflict);
        Assert.NotNull(store.LastError);

        store.ClearError();
        Assert.False(dispatcher.Execute("nav.next_tab"));
        Assert.Equal(itemB.Item.Id, layout.SelectedItemId);
        Assert.Equal(new[] { itemA.Item.Id, itemB.Item.Id }, layout.OpenTabItemIds);
        Assert.Equal(new[] { itemA.Item.Id }, layout.NavigationBackStack);
        Assert.Equal("Unsaved conflict edit", store.DraftContent);

        Assert.False(dispatcher.Execute("nav.close_tab"));
        Assert.Equal(itemB.Item.Id, layout.SelectedItemId);
        Assert.Equal(new[] { itemA.Item.Id, itemB.Item.Id }, layout.OpenTabItemIds);
        Assert.Equal("Unsaved conflict edit", store.DraftContent);

        store.ResolveConflictDiscardLocalDraft();
        Assert.Null(store.ActiveConflict);
        Assert.False(store.HasUnsavedChanges);
        Assert.True(dispatcher.Execute("nav.back"));
        Assert.Equal(itemA.Item.Id, layout.SelectedItemId);
    }

    [Fact]
    public void DeletionPathsPruneTabsAndStaleTabSelectionIsRejected()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("deletion-prune");
        using var _ = bridge;

        var itemA = store.CreateItem("Alpha", "Body A")!;
        var itemB = store.CreateItem("Beta", "Body B")!;
        var itemC = store.CreateItem("Gamma", "Body C")!;
        var itemD = store.CreateItem("Delta", "Body D")!;
        var itemE = store.CreateItem("Epsilon", "Body E")!;

        Assert.True(dispatcher.SelectTab(itemA.Item.Id));
        Assert.True(dispatcher.SelectTab(itemB.Item.Id));
        Assert.True(dispatcher.SelectTab(itemC.Item.Id));
        Assert.True(dispatcher.SelectTab(itemD.Item.Id));
        Assert.Equal(
            new[] { itemA.Item.Id, itemB.Item.Id, itemC.Item.Id, itemD.Item.Id, itemE.Item.Id },
            layout.OpenTabItemIds);

        Assert.True(store.DeleteItem(itemB.Item.Id, permanent: false));
        Assert.DoesNotContain(itemB.Item.Id, layout.OpenTabItemIds);
        Assert.DoesNotContain(itemB.Item.Id, layout.NavigationBackStack);
        Assert.Equal(itemD.Item.Id, layout.SelectedItemId);
        Assert.Equal(itemD.Item.Id, store.SelectedItemDetail?.Item.Id);

        store.UpdateDraft("Delta", "Delta unsaved edit");

        bridge.DeleteItem(itemC.Item.Id, permanent: true);
        Assert.False(dispatcher.SelectTab(itemC.Item.Id));
        Assert.DoesNotContain(itemC.Item.Id, layout.OpenTabItemIds);
        Assert.DoesNotContain(itemC.Item.Id, layout.NavigationBackStack);
        Assert.Equal(itemD.Item.Id, store.SelectedItemDetail?.Item.Id);
        Assert.Equal(itemD.Item.Id, layout.SelectedItemId);
        Assert.Equal("Delta unsaved edit", store.DraftContent);

        bridge.DeleteItem(itemA.Item.Id, permanent: false);
        Assert.False(dispatcher.SelectTab(itemA.Item.Id));
        Assert.DoesNotContain(itemA.Item.Id, layout.OpenTabItemIds);
        Assert.DoesNotContain(itemA.Item.Id, layout.NavigationBackStack);
        Assert.Equal(itemD.Item.Id, layout.SelectedItemId);
        Assert.Equal("Delta unsaved edit", store.DraftContent);

        Assert.True(dispatcher.SelectTab(itemE.Item.Id));
        Assert.Equal(itemE.Item.Id, layout.SelectedItemId);
        Assert.Equal("Delta unsaved edit", bridge.GetItem(itemD.Item.Id)?.Item.ContentInline);

        Assert.True(store.DeleteItem(itemE.Item.Id, permanent: false));
        Assert.DoesNotContain(itemE.Item.Id, layout.OpenTabItemIds);
        Assert.DoesNotContain(itemE.Item.Id, layout.NavigationBackStack);

        store.SelectTrashFilter();
        Assert.True(dispatcher.SelectTab(itemA.Item.Id));
        Assert.Contains(itemA.Item.Id, layout.OpenTabItemIds);
        dispatcher.SelectFolder(null);
        Assert.DoesNotContain(itemA.Item.Id, layout.OpenTabItemIds);
        Assert.NotEqual(itemA.Item.Id, layout.SelectedItemId);

        var extra = store.CreateItem("Zeta", "Body Z")!;
        Assert.True(dispatcher.SelectTab(itemD.Item.Id));
        bridge.DeleteItem(extra.Item.Id, permanent: false);
        store.RefreshFromStorage();
        Assert.DoesNotContain(extra.Item.Id, layout.OpenTabItemIds);
        Assert.DoesNotContain(extra.Item.Id, layout.NavigationBackStack);

        store.SelectTrashFilter();
        Assert.True(dispatcher.SelectTab(itemA.Item.Id));
        Assert.True(store.PurgeTrash());
        Assert.DoesNotContain(itemA.Item.Id, layout.OpenTabItemIds);
        Assert.Null(layout.SelectedItemId);
    }

    [Fact]
    public void TabTitlesPreservedAcrossFilterChangesAndRedactedOnVaultLock()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("tab-titles");
        using var _ = bridge;

        bridge.SetupVault("correct horse battery staple");
        var workFolder = store.CreateFolder("Work")!;
        var personalFolder = store.CreateFolder("Personal")!;
        var vaultFolder = store.CreateFolder("Secret Vault", isVault: true)!;

        var note1 = store.CreateItem("Architecture Spec", "Spec body", FfiItemKind.Markdown, workFolder.Id, ["design"], pinned: true)!;
        var note2 = store.CreateItem("   ", "Blank title body", FfiItemKind.Markdown, workFolder.Id)!;
        var note3 = store.CreateItem("Grocery List", "Milk", FfiItemKind.Markdown, personalFolder.Id)!;
        var secretNote = store.CreateItem("Vault Key", "Secret", FfiItemKind.Markdown, vaultFolder.Id, encrypt: true)!;

        Assert.True(dispatcher.SelectTab(note1.Item.Id));
        Assert.True(dispatcher.SelectTab(note2.Item.Id));
        Assert.True(dispatcher.SelectTab(secretNote.Item.Id));
        Assert.True(dispatcher.SelectTab(note3.Item.Id));

        dispatcher.SelectFolder(personalFolder.Id);
        Assert.Single(store.Items);
        Assert.Equal("Architecture Spec", layout.GetTabTitle(note1.Item.Id));
        Assert.Equal("Untitled", layout.GetTabTitle(note2.Item.Id));
        Assert.Equal("Vault Key", layout.GetTabTitle(secretNote.Item.Id));
        Assert.Equal("Grocery List", layout.GetTabTitle(note3.Item.Id));

        dispatcher.SelectTag("design");
        Assert.Equal("Untitled", layout.GetTabTitle(note2.Item.Id));
        Assert.Equal("Grocery List", layout.GetTabTitle(note3.Item.Id));

        dispatcher.SelectPinnedFilter();
        Assert.Equal("Architecture Spec", layout.GetTabTitle(note1.Item.Id));
        Assert.Equal("Grocery List", layout.GetTabTitle(note3.Item.Id));

        dispatcher.SelectTrashFilter();
        Assert.Empty(store.Items);
        Assert.Equal("Architecture Spec", layout.GetTabTitle(note1.Item.Id));
        Assert.Equal("Untitled", layout.GetTabTitle(note2.Item.Id));
        Assert.Equal("Grocery List", layout.GetTabTitle(note3.Item.Id));

        dispatcher.SelectFolder(workFolder.Id);
        Assert.True(dispatcher.SelectTab(note1.Item.Id));
        store.UpdateDraft("Updated Spec", "Spec body");
        Assert.Equal("Updated Spec", layout.GetTabTitle(note1.Item.Id));
        Assert.True(dispatcher.Execute("item.save"));
        dispatcher.SelectFolder(personalFolder.Id);
        Assert.True(dispatcher.SelectTab(note3.Item.Id));
        Assert.Equal("Updated Spec", layout.GetTabTitle(note1.Item.Id));

        Assert.True(dispatcher.Execute("app.lock_vault"));
        Assert.True(store.IsVaultLockedScreenActive);
        Assert.NotEqual("Vault Key", layout.GetTabTitle(secretNote.Item.Id));
        Assert.True(store.UnlockVault("correct horse battery staple"));
        Assert.Equal("Vault Key", layout.GetTabTitle(secretNote.Item.Id));
        Assert.Contains(note1.Item.Id, layout.OpenTabItemIds);
    }

    [Fact]
    public void SelectingItemFromEmptyWorkspaceClearsStaleForwardHistory()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("empty-forward");
        using var _ = bridge;

        var itemA = store.CreateItem("Alpha", "Body A")!;
        var itemB = store.CreateItem("Beta", "Body B")!;
        var itemC = store.CreateItem("Gamma", "Body C")!;

        Assert.True(dispatcher.SelectItem(itemA.Item.Id));
        Assert.True(dispatcher.SelectItem(itemB.Item.Id));

        Assert.True(dispatcher.Execute("nav.back"));
        Assert.Equal(itemA.Item.Id, layout.SelectedItemId);
        Assert.Equal(new[] { itemB.Item.Id }, layout.NavigationForwardStack);
        Assert.True(layout.CanNavigateForward);

        Assert.True(dispatcher.CloseTab(itemC.Item.Id));
        Assert.True(dispatcher.CloseTab(itemB.Item.Id));
        Assert.Equal(new[] { itemA.Item.Id }, layout.OpenTabItemIds);

        Assert.True(dispatcher.Execute("nav.close_tab"));
        Assert.Empty(layout.OpenTabItemIds);
        Assert.Null(layout.SelectedItemId);
        Assert.Null(store.SelectedItemDetail);
        Assert.Equal(new[] { itemB.Item.Id }, layout.NavigationForwardStack);
        Assert.True(layout.CanNavigateForward);

        Assert.True(dispatcher.SelectItem(itemC.Item.Id));
        Assert.Equal(itemC.Item.Id, layout.SelectedItemId);
        Assert.Empty(layout.NavigationForwardStack);
        Assert.False(layout.CanNavigateForward);
    }

    [Fact]
    public void FocusPaneUpdatesFlagsAndVisibilityBeforeNotifyingFocusProperties()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("focus-property-order");
        using var scopeBridge = bridge;

        var note = store.CreateItem("Focus Order", "Body")!;
        Assert.True(dispatcher.SelectItem(note.Item.Id));

        layout.ToggleSidebar();
        layout.ToggleInspector();
        Assert.False(layout.IsSidebarVisible);
        Assert.False(layout.IsInspectorVisible);

        var observations = new List<(
            string? PropertyName,
            WorkspacePaneFocus? FocusedPane,
            bool IsEditorFocused,
            bool IsSearchFocused,
            bool IsSidebarVisible,
            bool IsInspectorVisible)>();

        layout.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName is nameof(WorkspaceLayoutState.FocusedPane)
                or nameof(WorkspaceLayoutState.FocusRequestToken))
            {
                observations.Add((
                    e.PropertyName,
                    layout.FocusedPane,
                    layout.IsEditorFocused,
                    layout.IsSearchFocused,
                    layout.IsSidebarVisible,
                    layout.IsInspectorVisible));
            }
        };

        observations.Clear();
        Assert.True(layout.FocusPane(WorkspacePaneFocus.Sidebar));
        Assert.Contains(observations, o => o.PropertyName == nameof(WorkspaceLayoutState.FocusedPane));
        Assert.Contains(observations, o => o.PropertyName == nameof(WorkspaceLayoutState.FocusRequestToken));
        Assert.All(observations, o =>
        {
            Assert.Equal(WorkspacePaneFocus.Sidebar, o.FocusedPane);
            Assert.True(o.IsSidebarVisible);
            Assert.False(o.IsEditorFocused);
            Assert.False(o.IsSearchFocused);
        });

        observations.Clear();
        Assert.True(layout.FocusPane(WorkspacePaneFocus.Inspector));
        Assert.Contains(observations, o => o.PropertyName == nameof(WorkspaceLayoutState.FocusedPane));
        Assert.Contains(observations, o => o.PropertyName == nameof(WorkspaceLayoutState.FocusRequestToken));
        Assert.All(observations, o =>
        {
            Assert.Equal(WorkspacePaneFocus.Inspector, o.FocusedPane);
            Assert.True(o.IsInspectorVisible);
            Assert.False(o.IsEditorFocused);
            Assert.False(o.IsSearchFocused);
        });

        observations.Clear();
        Assert.True(layout.FocusPane(WorkspacePaneFocus.Editor));
        Assert.Contains(observations, o => o.PropertyName == nameof(WorkspaceLayoutState.FocusedPane));
        Assert.Contains(observations, o => o.PropertyName == nameof(WorkspaceLayoutState.FocusRequestToken));
        Assert.All(observations, o =>
        {
            Assert.Equal(WorkspacePaneFocus.Editor, o.FocusedPane);
            Assert.True(o.IsEditorFocused);
            Assert.False(o.IsSearchFocused);
        });

        layout.UpdateWindowWidth(500);
        Assert.Equal(WorkspaceBreakpoint.Narrow, layout.Breakpoint);

        observations.Clear();
        Assert.True(layout.FocusPane(WorkspacePaneFocus.Sidebar));
        Assert.Contains(observations, o => o.PropertyName == nameof(WorkspaceLayoutState.FocusedPane));
        Assert.Contains(observations, o => o.PropertyName == nameof(WorkspaceLayoutState.FocusRequestToken));
        Assert.All(observations, o =>
        {
            Assert.Equal(WorkspacePaneFocus.Sidebar, o.FocusedPane);
            Assert.True(o.IsSidebarVisible);
            Assert.False(o.IsInspectorVisible);
            Assert.False(o.IsEditorFocused);
        });

        observations.Clear();
        Assert.True(layout.FocusPane(WorkspacePaneFocus.Inspector));
        Assert.Contains(observations, o => o.PropertyName == nameof(WorkspaceLayoutState.FocusedPane));
        Assert.Contains(observations, o => o.PropertyName == nameof(WorkspaceLayoutState.FocusRequestToken));
        Assert.All(observations, o =>
        {
            Assert.Equal(WorkspacePaneFocus.Inspector, o.FocusedPane);
            Assert.True(o.IsInspectorVisible);
            Assert.False(o.IsSidebarVisible);
            Assert.False(o.IsEditorFocused);
        });

        observations.Clear();
        Assert.True(layout.FocusPane(WorkspacePaneFocus.Editor));
        Assert.Contains(observations, o => o.PropertyName == nameof(WorkspaceLayoutState.FocusedPane));
        Assert.Contains(observations, o => o.PropertyName == nameof(WorkspaceLayoutState.FocusRequestToken));
        Assert.All(observations, o =>
        {
            Assert.Equal(WorkspacePaneFocus.Editor, o.FocusedPane);
            Assert.True(o.IsEditorFocused);
            Assert.False(o.IsSidebarVisible);
            Assert.False(o.IsInspectorVisible);
        });

        layout.NotifySearchFocused();
        observations.Clear();
        Assert.True(layout.FocusPane(WorkspacePaneFocus.Editor));
        Assert.Contains(observations, o => o.PropertyName == nameof(WorkspaceLayoutState.FocusedPane));
        Assert.Contains(observations, o => o.PropertyName == nameof(WorkspaceLayoutState.FocusRequestToken));
        Assert.All(observations, o =>
        {
            Assert.Equal(WorkspacePaneFocus.Editor, o.FocusedPane);
            Assert.True(o.IsEditorFocused);
            Assert.False(o.IsSearchFocused);
        });
    }

    [Fact]
    public void ItemListReplacementBatchesNavigationPruningAcrossFilterAndRefresh()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("batched-prune");
        using var scopeBridge = bridge;

        var folderA = store.CreateFolder("Folder A")!;
        var folderB = store.CreateFolder("Folder B")!;

        var itemA1 = bridge.CreateItem(new FfiItemCreate(null, FfiItemKind.Markdown, "Alpha 1", "Body A1", folderA.Id, [], false, false));
        var itemA2 = bridge.CreateItem(new FfiItemCreate(null, FfiItemKind.Markdown, "Alpha 2", "Body A2", folderA.Id, [], false, false));
        var itemA3 = bridge.CreateItem(new FfiItemCreate(null, FfiItemKind.Markdown, "Alpha 3", "Body A3", folderA.Id, [], false, false));
        var itemA4 = bridge.CreateItem(new FfiItemCreate(null, FfiItemKind.Markdown, "Alpha 4", "Body A4", folderA.Id, [], false, false));

        var folderBItems = new List<FfiItemDetail>();
        for (var i = 0; i < 12; i++)
        {
            folderBItems.Add(bridge.CreateItem(new FfiItemCreate(
                null,
                FfiItemKind.Markdown,
                $"Beta {i}",
                $"Body B{i}",
                folderB.Id,
                [],
                false,
                false)));
        }

        store.RefreshFromStorage();
        Assert.Empty(layout.OpenTabItemIds);

        Assert.True(dispatcher.SelectItem(itemA1.Item.Id));
        Assert.True(dispatcher.SelectItem(itemA2.Item.Id));
        Assert.True(dispatcher.SelectItem(itemA3.Item.Id));
        Assert.True(dispatcher.SelectItem(itemA4.Item.Id));
        Assert.True(dispatcher.Execute("nav.back"));

        Assert.Equal(itemA3.Item.Id, layout.SelectedItemId);
        Assert.Equal(new[] { itemA1.Item.Id, itemA2.Item.Id }, layout.NavigationBackStack);
        Assert.Equal(new[] { itemA4.Item.Id }, layout.NavigationForwardStack);

        var collectionChangedCount = 0;
        store.Items.CollectionChanged += (_, _) => collectionChangedCount++;

        var pruneBeforeRefreshAll = layout.NavigationPruneCount;
        var lookupBeforeRefreshAll = store.ItemDetailLookupCount;
        store.RefreshFromStorage();

        Assert.Equal(17, collectionChangedCount);
        Assert.Equal(16, store.Items.Count);
        Assert.Equal(1, layout.NavigationPruneCount - pruneBeforeRefreshAll);
        Assert.Equal(0, store.ItemDetailLookupCount - lookupBeforeRefreshAll);

        collectionChangedCount = 0;
        var pruneBeforeFilter = layout.NavigationPruneCount;
        var lookupBeforeFilter = store.ItemDetailLookupCount;
        dispatcher.SelectFolder(folderB.Id);

        Assert.Equal(13, collectionChangedCount);
        Assert.Equal(12, store.Items.Count);
        Assert.Equal(1, layout.NavigationPruneCount - pruneBeforeFilter);
        Assert.Equal(4, store.ItemDetailLookupCount - lookupBeforeFilter);
        Assert.Contains(itemA1.Item.Id, layout.OpenTabItemIds);
        Assert.Contains(itemA2.Item.Id, layout.OpenTabItemIds);
        Assert.Contains(itemA3.Item.Id, layout.OpenTabItemIds);
        Assert.Contains(itemA4.Item.Id, layout.OpenTabItemIds);

        bridge.DeleteItem(itemA2.Item.Id, permanent: true);
        bridge.DeleteItem(folderBItems[0].Item.Id, permanent: false);

        collectionChangedCount = 0;
        var pruneBeforeRefreshFiltered = layout.NavigationPruneCount;
        var lookupBeforeRefreshFiltered = store.ItemDetailLookupCount;
        store.RefreshFromStorage();

        Assert.Equal(12, collectionChangedCount);
        Assert.Equal(11, store.Items.Count);
        Assert.Equal(1, layout.NavigationPruneCount - pruneBeforeRefreshFiltered);
        Assert.Equal(4, store.ItemDetailLookupCount - lookupBeforeRefreshFiltered);
        Assert.DoesNotContain(itemA2.Item.Id, layout.OpenTabItemIds);
        Assert.DoesNotContain(itemA2.Item.Id, layout.NavigationBackStack);
        Assert.Contains(itemA1.Item.Id, layout.OpenTabItemIds);
        Assert.Contains(itemA3.Item.Id, layout.OpenTabItemIds);
        Assert.Contains(itemA4.Item.Id, layout.OpenTabItemIds);
    }
}

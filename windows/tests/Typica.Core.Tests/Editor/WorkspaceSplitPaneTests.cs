using Typica.Core;
using Typica.Core.Editor;
using Typica.Core.Ffi;
using Xunit;

namespace Typica.Core.Tests.Editor;

public sealed class WorkspaceSplitPaneTests : IDisposable
{
    private readonly string _tempRoot;

    public WorkspaceSplitPaneTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-split-pane-{Guid.NewGuid():N}");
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
        WorkspaceCommandDispatcher Dispatcher) CreateWorkspace(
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
        var dispatcher = new WorkspaceCommandDispatcher(
            store,
            layout,
            isAppLocked: isAppLocked);
        return (bridge, store, layout, dispatcher);
    }

    [Fact]
    public void SplitBelowAndRightTransitionsAndCollapse()
    {
        var (bridge, store, layout, dispatcher) = CreateWorkspace("transitions");
        using var scopeBridge = bridge;

        Assert.Equal(WorkspaceSplitOrientation.None, layout.SplitOrientation);
        Assert.Equal(0, layout.ActiveSplitPaneIndex);
        Assert.Null(layout.PrimaryPaneItemId);
        Assert.Null(layout.SecondaryPaneItemId);
        Assert.False(layout.IsSplitActive);

        Assert.True(dispatcher.Execute("emacs.split_window_below"));
        Assert.Equal(WorkspaceSplitOrientation.Below, layout.SplitOrientation);
        Assert.Equal(0, layout.ActiveSplitPaneIndex);
        Assert.Null(layout.PrimaryPaneItemId);
        Assert.Null(layout.SecondaryPaneItemId);
        Assert.True(layout.IsSplitActive);

        Assert.True(dispatcher.Execute("emacs.delete_other_windows"));
        Assert.Equal(WorkspaceSplitOrientation.None, layout.SplitOrientation);
        Assert.False(layout.IsSplitActive);
        Assert.False(dispatcher.Execute("emacs.delete_other_windows"));
        Assert.False(dispatcher.Execute("emacs.other_window"));

        var itemA = store.CreateItem("Alpha", "Body A")!;
        Assert.True(dispatcher.SelectItem(itemA.Item.Id));

        Assert.True(dispatcher.Execute("emacs.split_window_below"));
        Assert.Equal(WorkspaceSplitOrientation.Below, layout.SplitOrientation);
        Assert.Equal(0, layout.ActiveSplitPaneIndex);
        Assert.Equal(itemA.Item.Id, layout.PrimaryPaneItemId);
        Assert.Equal(itemA.Item.Id, layout.SecondaryPaneItemId);
        Assert.Equal(WorkspacePaneFocus.Editor, layout.FocusedPane);

        Assert.True(dispatcher.Execute("emacs.split_window_right"));
        Assert.Equal(WorkspaceSplitOrientation.Right, layout.SplitOrientation);
        Assert.Equal(0, layout.ActiveSplitPaneIndex);
        Assert.Equal(itemA.Item.Id, layout.PrimaryPaneItemId);
        Assert.Equal(itemA.Item.Id, layout.SecondaryPaneItemId);

        Assert.True(dispatcher.Execute("emacs.delete_other_windows"));
        Assert.Equal(WorkspaceSplitOrientation.None, layout.SplitOrientation);
        Assert.Equal(0, layout.ActiveSplitPaneIndex);
        Assert.Equal(itemA.Item.Id, layout.SelectedItemId);
        Assert.Equal(itemA.Item.Id, layout.PrimaryPaneItemId);
        Assert.Null(layout.SecondaryPaneItemId);
    }

    [Fact]
    public void OtherWindowSwitchesActivePaneWithSharedAndDistinctItems()
    {
        var (bridge, store, layout, dispatcher) = CreateWorkspace("other-window");
        using var scopeBridge = bridge;

        var itemA = store.CreateItem("Alpha", "Body A")!;
        var itemB = store.CreateItem("Beta", "Body B")!;
        Assert.True(dispatcher.SelectItem(itemA.Item.Id));

        layout.SetEditorSelection(2, 3);
        Assert.True(dispatcher.Execute("emacs.split_window_right"));
        Assert.Equal(WorkspaceSplitOrientation.Right, layout.SplitOrientation);
        Assert.Equal(0, layout.ActiveSplitPaneIndex);
        Assert.Equal(itemA.Item.Id, layout.PrimaryPaneItemId);
        Assert.Equal(itemA.Item.Id, layout.SecondaryPaneItemId);

        layout.SetEditorSelection(4, 1);
        var restoreBeforeOther1 = layout.SelectionRestoreToken;
        Assert.True(dispatcher.Execute("emacs.other_window"));
        Assert.Equal(1, layout.ActiveSplitPaneIndex);
        Assert.Equal(itemA.Item.Id, layout.SelectedItemId);
        Assert.Equal(itemA.Item.Id, store.SelectedItemDetail?.Item.Id);
        Assert.Equal(2, layout.EditorSelectionStart);
        Assert.Equal(3, layout.EditorSelectionLength);
        Assert.Equal(restoreBeforeOther1 + 1, layout.SelectionRestoreToken);

        Assert.True(dispatcher.SelectItem(itemB.Item.Id));
        Assert.Equal(1, layout.ActiveSplitPaneIndex);
        Assert.Equal(itemB.Item.Id, layout.SelectedItemId);
        Assert.Equal(itemB.Item.Id, store.SelectedItemDetail?.Item.Id);
        Assert.Equal(itemA.Item.Id, layout.PrimaryPaneItemId);
        Assert.Equal(itemB.Item.Id, layout.SecondaryPaneItemId);
        Assert.Equal(restoreBeforeOther1 + 1, layout.SelectionRestoreToken);

        store.UpdateDraft("Beta", "Body B edited in secondary pane");
        layout.SetEditorSelection(7, 2);
        Assert.Equal(restoreBeforeOther1 + 1, layout.SelectionRestoreToken);
        var backBefore = layout.NavigationBackStack.ToArray();
        var forwardBefore = layout.NavigationForwardStack.ToArray();

        string? selectedIdAtRestore = null;
        int restoredStartSeen = -1;
        int restoredLengthSeen = -1;
        layout.PropertyChanged += (_, args) =>
        {
            if (args.PropertyName == nameof(WorkspaceLayoutState.SelectionRestoreToken))
            {
                selectedIdAtRestore = store.SelectedItemDetail?.Item.Id;
                restoredStartSeen = layout.EditorSelectionStart;
                restoredLengthSeen = layout.EditorSelectionLength;
            }
        };

        Assert.True(dispatcher.Execute("emacs.other_window"));
        Assert.Equal(0, layout.ActiveSplitPaneIndex);
        Assert.Equal(itemA.Item.Id, layout.SelectedItemId);
        Assert.Equal(itemA.Item.Id, store.SelectedItemDetail?.Item.Id);
        Assert.Equal(itemA.Item.Id, layout.PrimaryPaneItemId);
        Assert.Equal(itemB.Item.Id, layout.SecondaryPaneItemId);
        Assert.Equal(4, layout.EditorSelectionStart);
        Assert.Equal(1, layout.EditorSelectionLength);
        Assert.Equal(restoreBeforeOther1 + 2, layout.SelectionRestoreToken);
        Assert.Equal(itemA.Item.Id, selectedIdAtRestore);
        Assert.Equal(4, restoredStartSeen);
        Assert.Equal(1, restoredLengthSeen);
        Assert.Equal("Body B edited in secondary pane", bridge.GetItem(itemB.Item.Id)?.Item.ContentInline);
        Assert.Equal(backBefore, layout.NavigationBackStack);
        Assert.Equal(forwardBefore, layout.NavigationForwardStack);

        Assert.True(dispatcher.Execute("emacs.split_window_below"));
        Assert.Equal(WorkspaceSplitOrientation.Below, layout.SplitOrientation);
        Assert.Equal(itemA.Item.Id, layout.PrimaryPaneItemId);
        Assert.Equal(itemB.Item.Id, layout.SecondaryPaneItemId);

        Assert.True(dispatcher.Execute("emacs.other_window"));
        Assert.Equal(1, layout.ActiveSplitPaneIndex);
        Assert.Equal(itemB.Item.Id, layout.SelectedItemId);
        Assert.Equal(7, layout.EditorSelectionStart);
        Assert.Equal(2, layout.EditorSelectionLength);
        Assert.Equal(restoreBeforeOther1 + 3, layout.SelectionRestoreToken);
        Assert.Equal(backBefore, layout.NavigationBackStack);
        Assert.Equal(forwardBefore, layout.NavigationForwardStack);

        Assert.True(dispatcher.Execute("emacs.delete_other_windows"));
        Assert.Equal(WorkspaceSplitOrientation.None, layout.SplitOrientation);
        Assert.Equal(0, layout.ActiveSplitPaneIndex);
        Assert.Equal(itemB.Item.Id, layout.SelectedItemId);
        Assert.Equal(itemB.Item.Id, store.SelectedItemDetail?.Item.Id);
        Assert.Equal(itemB.Item.Id, layout.PrimaryPaneItemId);
        Assert.Null(layout.SecondaryPaneItemId);
        Assert.Equal(backBefore, layout.NavigationBackStack);
        Assert.Equal(forwardBefore, layout.NavigationForwardStack);

        Assert.False(dispatcher.Execute("emacs.other_window"));
        Assert.Equal(0, layout.ActiveSplitPaneIndex);
        Assert.Equal(itemB.Item.Id, layout.SelectedItemId);
    }

    [Fact]
    public void FocusAndCloseSpecificSplitPanes()
    {
        var (bridge, store, layout, dispatcher) = CreateWorkspace("focus-close-pane");
        using var scopeBridge = bridge;

        var itemA = store.CreateItem("Alpha", "Body A")!;
        var itemB = store.CreateItem("Beta", "Body B")!;
        Assert.True(dispatcher.SelectItem(itemA.Item.Id));

        Assert.True(dispatcher.SplitWindowRight());
        Assert.True(dispatcher.FocusSplitPane(1));
        Assert.True(dispatcher.SelectItem(itemB.Item.Id));
        layout.SetEditorSelection(5, 1);
        var backBeforeFocus = layout.NavigationBackStack.ToArray();
        var forwardBeforeFocus = layout.NavigationForwardStack.ToArray();
        Assert.True(dispatcher.FocusSplitPane(0));
        Assert.Equal(itemA.Item.Id, layout.SelectedItemId);
        Assert.Equal(backBeforeFocus, layout.NavigationBackStack);
        Assert.Equal(forwardBeforeFocus, layout.NavigationForwardStack);

        var restoreBeforeClose = layout.SelectionRestoreToken;
        Assert.True(dispatcher.CloseSplitPane(0));
        Assert.Equal(WorkspaceSplitOrientation.None, layout.SplitOrientation);
        Assert.Equal(0, layout.ActiveSplitPaneIndex);
        Assert.Equal(itemB.Item.Id, layout.SelectedItemId);
        Assert.Equal(itemB.Item.Id, store.SelectedItemDetail?.Item.Id);
        Assert.Equal(itemB.Item.Id, layout.PrimaryPaneItemId);
        Assert.Null(layout.SecondaryPaneItemId);
        Assert.Equal(5, layout.EditorSelectionStart);
        Assert.Equal(1, layout.EditorSelectionLength);
        Assert.Equal(restoreBeforeClose + 1, layout.SelectionRestoreToken);
        Assert.Equal(backBeforeFocus, layout.NavigationBackStack);
        Assert.Equal(forwardBeforeFocus, layout.NavigationForwardStack);

        Assert.True(dispatcher.SplitWindowBelow());
        Assert.True(dispatcher.FocusSplitPane(1));
        Assert.True(dispatcher.SelectItem(itemA.Item.Id));
        var backBeforeCloseActive = layout.NavigationBackStack.ToArray();
        var forwardBeforeCloseActive = layout.NavigationForwardStack.ToArray();
        Assert.True(dispatcher.CloseSplitPane(1));
        Assert.Equal(WorkspaceSplitOrientation.None, layout.SplitOrientation);
        Assert.Equal(0, layout.ActiveSplitPaneIndex);
        Assert.Equal(itemB.Item.Id, layout.SelectedItemId);
        Assert.Equal(backBeforeCloseActive, layout.NavigationBackStack);
        Assert.Equal(forwardBeforeCloseActive, layout.NavigationForwardStack);
    }

    [Fact]
    public void SplitOtherWindowAndCollapseCommitDirtyDraftsAndGuardConflicts()
    {
        var (bridge, store, layout, dispatcher) = CreateWorkspace("dirty-conflict");
        using var scopeBridge = bridge;

        var itemA = store.CreateItem("Alpha", "Initial A")!;
        var itemB = store.CreateItem("Beta", "Initial B")!;
        Assert.True(dispatcher.SelectItem(itemA.Item.Id));

        store.UpdateDraft("Alpha", "Dirty A before split below");
        Assert.True(dispatcher.Execute("emacs.split_window_below"));
        Assert.Equal(WorkspaceSplitOrientation.Below, layout.SplitOrientation);
        Assert.False(store.HasUnsavedChanges);
        Assert.Equal("Dirty A before split below", bridge.GetItem(itemA.Item.Id)?.Item.ContentInline);

        Assert.True(dispatcher.Execute("emacs.other_window"));
        Assert.True(dispatcher.SelectItem(itemB.Item.Id));
        store.UpdateDraft("Beta", "Dirty B before split right");
        Assert.True(dispatcher.Execute("emacs.split_window_right"));
        Assert.Equal(WorkspaceSplitOrientation.Right, layout.SplitOrientation);
        Assert.False(store.HasUnsavedChanges);
        Assert.Equal("Dirty B before split right", bridge.GetItem(itemB.Item.Id)?.Item.ContentInline);

        store.UpdateDraft("Beta", "Dirty B before collapse");
        Assert.True(dispatcher.Execute("emacs.delete_other_windows"));
        Assert.Equal(WorkspaceSplitOrientation.None, layout.SplitOrientation);
        Assert.False(store.HasUnsavedChanges);
        Assert.Equal("Dirty B before collapse", bridge.GetItem(itemB.Item.Id)?.Item.ContentInline);

        store.UpdateDraft("Beta", "Conflicting unsplit draft");
        var revBeforeConflict = store.SelectedItemDetail!.Item.Revision;
        bridge.PatchItem(
            itemB.Item.Id,
            new FfiItemPatch(
                Title: null,
                ContentInline: "External server edit",
                ClearContent: false,
                FolderId: null,
                ClearFolder: false,
                Pinned: null,
                Archived: null,
                TagNames: null,
                BaseRevision: revBeforeConflict));

        store.ClearError();
        Assert.False(dispatcher.Execute("emacs.split_window_below"));
        Assert.Equal(WorkspaceSplitOrientation.None, layout.SplitOrientation);
        Assert.Equal("Conflicting unsplit draft", store.DraftContent);
        Assert.NotNull(store.ActiveConflict);
        Assert.NotNull(store.LastError);

        store.ClearError();
        Assert.False(dispatcher.Execute("emacs.split_window_right"));
        Assert.Equal(WorkspaceSplitOrientation.None, layout.SplitOrientation);
        Assert.Equal("Conflicting unsplit draft", store.DraftContent);
        Assert.NotNull(store.LastError);

        store.ResolveConflictDiscardLocalDraft();
        Assert.Null(store.ActiveConflict);
        Assert.False(store.HasUnsavedChanges);

        Assert.True(dispatcher.Execute("emacs.split_window_right"));
        Assert.True(dispatcher.Execute("emacs.other_window"));
        Assert.True(dispatcher.SelectItem(itemA.Item.Id));
        Assert.Equal(1, layout.ActiveSplitPaneIndex);

        store.UpdateDraft("Alpha", "Conflicting split draft");
        var splitRev = store.SelectedItemDetail!.Item.Revision;
        bridge.PatchItem(
            itemA.Item.Id,
            new FfiItemPatch(
                Title: null,
                ContentInline: "External A edit",
                ClearContent: false,
                FolderId: null,
                ClearFolder: false,
                Pinned: null,
                Archived: null,
                TagNames: null,
                BaseRevision: splitRev));

        foreach (var commandId in new[]
        {
            "emacs.split_window_below",
            "emacs.split_window_right",
            "emacs.other_window",
            "emacs.delete_other_windows"
        })
        {
            store.ClearError();
            Assert.False(dispatcher.Execute(commandId));
            Assert.Equal(WorkspaceSplitOrientation.Right, layout.SplitOrientation);
            Assert.Equal(1, layout.ActiveSplitPaneIndex);
            Assert.Equal(itemA.Item.Id, layout.SelectedItemId);
            Assert.Equal("Conflicting split draft", store.DraftContent);
            Assert.NotNull(store.ActiveConflict);
            Assert.NotNull(store.LastError);
        }
    }

    [Fact]
    public void ItemDeletionAndTabClosePruneSplitPanes()
    {
        var (bridge, store, layout, dispatcher) = CreateWorkspace("deletion-prune");
        using var scopeBridge = bridge;

        var itemA = store.CreateItem("Alpha", "A")!;
        var itemB = store.CreateItem("Beta", "B")!;
        var itemC = store.CreateItem("Gamma", "C")!;

        Assert.True(dispatcher.SelectItem(itemA.Item.Id));
        Assert.True(dispatcher.Execute("emacs.split_window_right"));
        Assert.True(dispatcher.Execute("emacs.other_window"));
        Assert.True(dispatcher.SelectItem(itemB.Item.Id));
        Assert.True(dispatcher.Execute("emacs.other_window"));
        Assert.Equal(0, layout.ActiveSplitPaneIndex);
        Assert.Equal(itemA.Item.Id, layout.PrimaryPaneItemId);
        Assert.Equal(itemB.Item.Id, layout.SecondaryPaneItemId);

        Assert.True(store.DeleteItem(itemB.Item.Id, permanent: false));
        Assert.Null(layout.SecondaryPaneItemId);
        Assert.Equal(itemA.Item.Id, layout.PrimaryPaneItemId);
        Assert.Equal(itemA.Item.Id, layout.SelectedItemId);

        Assert.True(dispatcher.Execute("emacs.other_window"));
        Assert.True(dispatcher.SelectItem(itemC.Item.Id));
        Assert.True(dispatcher.Execute("emacs.other_window"));
        Assert.Equal(itemC.Item.Id, layout.SecondaryPaneItemId);

        bridge.DeleteItem(itemC.Item.Id, permanent: true);
        store.RefreshFromStorage();
        Assert.Null(layout.SecondaryPaneItemId);
        Assert.Equal(itemA.Item.Id, layout.PrimaryPaneItemId);

        Assert.True(dispatcher.Execute("emacs.other_window"));
        var itemD = store.CreateItem("Delta", "D")!;
        Assert.True(dispatcher.SelectItem(itemD.Item.Id));
        Assert.Equal(1, layout.ActiveSplitPaneIndex);

        Assert.True(store.DeleteItem(itemD.Item.Id, permanent: false));
        Assert.Null(layout.SecondaryPaneItemId);
        Assert.Null(layout.SelectedItemId);
        Assert.Equal(itemA.Item.Id, layout.PrimaryPaneItemId);

        Assert.True(dispatcher.Execute("emacs.other_window"));
        Assert.Equal(0, layout.ActiveSplitPaneIndex);
        Assert.Equal(itemA.Item.Id, layout.SelectedItemId);

        var itemE = store.CreateItem("Epsilon", "E")!;
        Assert.True(dispatcher.SelectItem(itemE.Item.Id));
        Assert.True(dispatcher.Execute("emacs.other_window"));
        Assert.True(dispatcher.SelectItem(itemA.Item.Id));
        Assert.Equal(itemE.Item.Id, layout.PrimaryPaneItemId);
        Assert.Equal(itemA.Item.Id, layout.SecondaryPaneItemId);
        Assert.True(dispatcher.CloseTab(itemE.Item.Id));
        Assert.Null(layout.PrimaryPaneItemId);
        Assert.Equal(itemA.Item.Id, layout.SecondaryPaneItemId);
    }

    [Fact]
    public void CommandPaletteExecutorAndAppAndVaultLockGuards()
    {
        var appLocked = false;
        var (bridge, store, layout, dispatcher) = CreateWorkspace(
            "locks",
            isAppLocked: () => appLocked);
        using var scopeBridge = bridge;

        var catalog = CommandPaletteEngine.BuildCatalog();
        var ids = catalog.Select(c => c.Id).ToHashSet(StringComparer.Ordinal);
        var splitCommands = new[]
        {
            "emacs.split_window_below",
            "emacs.split_window_right",
            "emacs.delete_other_windows",
            "emacs.other_window"
        };
        foreach (var id in splitCommands)
        {
            Assert.Contains(id, ids);
            Assert.NotEmpty(CommandPaletteEngine.Filter(catalog, id));
        }

        bridge.SetupVault("correct horse battery staple");
        var vaultFolder = store.CreateFolder("Vault", isVault: true)!;
        var secret = store.CreateItem(
            title: "Vault Secret",
            content: "Top secret split body",
            folderId: vaultFolder.Id,
            encrypt: true)!;
        var publicNote = store.CreateItem(
            title: "Public Note",
            content: "Public split body",
            encrypt: false)!;

        var executor = new TypicaEditingCommandExecutor(cmd => _ = dispatcher.Execute(cmd));
        var buffer = new TestableTextBuffer("hello");

        Assert.True(dispatcher.SelectItem(secret.Item.Id));
        layout.OpenCommandPalette();
        executor.Execute(
            new FfiCommandInvocation(
                CommandId: "emacs.split_window_right",
                Count: 1,
                Register: null,
                Operator: null,
                Target: null,
                CharArg: null,
                TextArg: null,
                ArgsJson: null),
            buffer,
            FfiKeymapMode.Emacs);
        Assert.Equal(WorkspaceSplitOrientation.Right, layout.SplitOrientation);
        Assert.False(layout.IsCommandPaletteOpen);

        Assert.True(dispatcher.Execute("emacs.other_window"));
        Assert.True(dispatcher.SelectItem(publicNote.Item.Id));
        Assert.True(dispatcher.Execute("emacs.other_window"));
        Assert.Equal(0, layout.ActiveSplitPaneIndex);
        Assert.Equal(secret.Item.Id, layout.SelectedItemId);
        Assert.Equal("Vault Secret", layout.GetSplitPaneTitle(0));
        Assert.Equal("Public Note", layout.GetSplitPaneTitle(1));

        Assert.True(dispatcher.Execute("app.lock_vault"));
        Assert.False(store.VaultUnlocked);
        Assert.True(store.IsVaultLockedScreenActive);
        Assert.Null(layout.SelectedItemId);
        Assert.NotEqual("Vault Secret", layout.GetSplitPaneTitle(0));
        Assert.NotEqual("Vault Secret", layout.GetTabTitle(secret.Item.Id));

        foreach (var id in splitCommands)
        {
            Assert.False(dispatcher.Execute(id));
        }

        Assert.True(store.UnlockVault("correct horse battery staple"));
        Assert.False(store.IsVaultLockedScreenActive);
        Assert.Equal(WorkspaceSplitOrientation.Right, layout.SplitOrientation);
        Assert.Equal(secret.Item.Id, layout.PrimaryPaneItemId);
        Assert.Equal(publicNote.Item.Id, layout.SecondaryPaneItemId);
        Assert.Equal("Vault Secret", layout.GetSplitPaneTitle(0));
        Assert.Equal("Public Note", layout.GetSplitPaneTitle(1));

        appLocked = true;
        Assert.False(dispatcher.Execute("app.lock_workspace"));
        layout.ResetNavigationAndFocusState();
        Assert.Equal(WorkspaceSplitOrientation.None, layout.SplitOrientation);
        Assert.Equal(0, layout.ActiveSplitPaneIndex);
        Assert.Null(layout.PrimaryPaneItemId);
        Assert.Null(layout.SecondaryPaneItemId);

        foreach (var id in splitCommands)
        {
            Assert.False(dispatcher.Execute(id));
            Assert.Equal(WorkspaceSplitOrientation.None, layout.SplitOrientation);
            Assert.Equal(0, layout.ActiveSplitPaneIndex);
            Assert.Null(layout.PrimaryPaneItemId);
            Assert.Null(layout.SecondaryPaneItemId);
        }
    }
}

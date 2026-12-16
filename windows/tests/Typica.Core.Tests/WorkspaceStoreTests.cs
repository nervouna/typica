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
}

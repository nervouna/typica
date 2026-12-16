using Typica.Core;
using Typica.Core.Editor;
using Typica.Core.Ffi;
using Xunit;

namespace Typica.Core.Tests.Editor;

public sealed class EditorSessionCoordinatorTests : IDisposable
{
    private readonly string _tempRoot;
    private readonly TypicaWorkspaceBridge _bridge;
    private readonly WorkspaceStore _store;
    private readonly EditorSessionCoordinator _coordinator;

    public EditorSessionCoordinatorTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-editor-coord-{Guid.NewGuid():N}");
        var dbPath = Path.Combine(_tempRoot, "workspace.db");
        var blobsDir = Path.Combine(_tempRoot, "blobs");
        _bridge = TypicaWorkspaceBridge.Open(dbPath, blobsDir);
        _store = new WorkspaceStore(_bridge);
        _store.BootstrapColdStart();
        _coordinator = new EditorSessionCoordinator(_bridge, _store);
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
    public void SelectItemPreservesAndSavesDirtyDraftsAndAbortsOnSaveError()
    {
        var itemA = _store.CreateItem("Note A", "Body A")!;
        var itemB = _store.CreateItem("Note B", "Body B")!;

        Assert.Equal(SelectItemOutcome.Switched, _coordinator.SelectItem(itemA.Item.Id));
        _store.UpdateDraft("Note A Edited", "Body A Edited");
        Assert.True(_store.HasUnsavedChanges);

        Assert.Equal(SelectItemOutcome.SameItemPreserved, _coordinator.SelectItem(itemA.Item.Id));
        Assert.Equal(itemA.Item.Id, _store.SelectedItemDetail?.Item.Id);
        Assert.Equal("Note A Edited", _store.DraftTitle);
        Assert.Equal("Body A Edited", _store.DraftContent);
        Assert.True(_store.HasUnsavedChanges);

        Assert.Equal(SelectItemOutcome.Switched, _coordinator.SelectItem(itemB.Item.Id));
        Assert.Equal(itemB.Item.Id, _store.SelectedItemDetail?.Item.Id);
        Assert.Equal("Note B", _store.DraftTitle);
        Assert.False(_store.HasUnsavedChanges);

        var savedA = _bridge.GetItem(itemA.Item.Id)!;
        Assert.Equal("Note A Edited", savedA.Item.Title);
        Assert.Equal("Body A Edited", savedA.Item.ContentInline);

        _store.UpdateDraft("Note B Unsaved", "Body B Unsaved");
        _bridge.PatchItem(itemB.Item.Id, new FfiItemPatch(
            Title: null,
            ContentInline: "Remote B",
            ClearContent: false,
            FolderId: null,
            ClearFolder: false,
            Pinned: null,
            Archived: null,
            TagNames: null,
            BaseRevision: itemB.Item.Revision));

        var conflictOutcome = _coordinator.SelectItem(itemA.Item.Id);
        Assert.Equal(SelectItemOutcome.AbortedConflict, conflictOutcome);
        Assert.Equal(itemB.Item.Id, _store.SelectedItemDetail?.Item.Id);
        Assert.Equal("Note B Unsaved", _store.DraftTitle);
        Assert.Equal("Body B Unsaved", _store.DraftContent);
        Assert.NotNull(_store.ActiveConflict);

        var retryConflictOutcome = _coordinator.SelectItem(itemA.Item.Id);
        Assert.Equal(SelectItemOutcome.AbortedConflict, retryConflictOutcome);
        Assert.Equal(itemB.Item.Id, _store.SelectedItemDetail?.Item.Id);
        Assert.Equal("Note B Unsaved", _store.DraftTitle);
        Assert.Equal("Body B Unsaved", _store.DraftContent);
        Assert.NotNull(_store.ActiveConflict);
        Assert.Equal("Remote B", _bridge.GetItem(itemB.Item.Id)!.Item.ContentInline);

        var conflictCopy = _coordinator.ResolveConflictAsCopy();
        Assert.NotNull(conflictCopy);
        Assert.NotEqual(itemB.Item.Id, conflictCopy.Item.Id);
        Assert.Contains("Conflict", conflictCopy.Item.Title);
        Assert.Equal("Body B Unsaved", conflictCopy.Item.ContentInline);
        Assert.Null(_store.ActiveConflict);

        Assert.Equal(SelectItemOutcome.Switched, _coordinator.SelectItem(itemA.Item.Id));
        _store.UpdateDraft("Note A Edited", "Body A Must Survive Error");

        _bridge.DeleteItem(itemA.Item.Id, permanent: true);

        var errOutcome = _coordinator.SelectItem(itemB.Item.Id);
        Assert.Equal(SelectItemOutcome.AbortedSaveError, errOutcome);
        Assert.Equal(itemA.Item.Id, _store.SelectedItemDetail?.Item.Id);
        Assert.Equal("Body A Must Survive Error", _store.DraftContent);
        Assert.True(_store.HasUnsavedChanges);
    }

    [Fact]
    public void WikiLinksEmbedsBacklinksAndRevisionRestoreWorkAcrossCoordinator()
    {
        var target = _store.CreateItem("Target Knowledge", "# Target\n\nOriginal content v1")!;
        var patchedTarget = _bridge.PatchItem(target.Item.Id, new FfiItemPatch(
            Title: "Target Knowledge v2",
            ContentInline: "# Target\n\nUpdated content v2",
            ClearContent: false,
            FolderId: null,
            ClearFolder: false,
            Pinned: null,
            Archived: null,
            TagNames: null,
            BaseRevision: target.Item.Revision));

        var source = _store.CreateItem(
            "Source Index",
            $"Reference [[{target.Item.Id}|Alias]] and embed ![[{target.Item.Id}]]")!;

        Assert.Equal(SelectItemOutcome.SameItemPreserved, _coordinator.SelectItem(source.Item.Id));
        var links = _coordinator.GetCurrentOutgoingLinks();
        Assert.Contains(links, l => l.TargetId == target.Item.Id && l.LinkType == FfiLinkType.Reference);
        Assert.Contains(links, l => l.TargetId == target.Item.Id && l.LinkType == FfiLinkType.Embed);

        var embedPreview = _coordinator.ResolveEmbedPreview(target.Item.Id);
        Assert.NotNull(embedPreview);
        Assert.Equal("Target Knowledge v2", embedPreview.Title);

        Assert.Equal(SelectItemOutcome.Switched, _coordinator.NavigateToWikiLink(target.Item.Id));
        Assert.Equal(target.Item.Id, _store.SelectedItemDetail?.Item.Id);

        var backlinks = _coordinator.GetCurrentBacklinks();
        Assert.Contains(backlinks, b => b.Item.Id == source.Item.Id);

        var revisions = _coordinator.GetCurrentRevisions();
        Assert.True(revisions.Count >= 2);
        Assert.Equal(patchedTarget.Item.Revision, _store.SelectedItemDetail?.Item.Revision);

        var restored = _coordinator.RestoreRevision(target.Item.Revision);
        Assert.NotNull(restored);
        Assert.Equal("Target Knowledge", _store.DraftTitle);
        Assert.Contains("Original content v1", _store.DraftContent);
    }
}

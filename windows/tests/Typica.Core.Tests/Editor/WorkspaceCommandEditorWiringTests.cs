using Typica.Core;
using Typica.Core.Editor;
using Typica.Core.Ffi;
using Typica.Core.Viewers;
using Xunit;

namespace Typica.Core.Tests.Editor;

public sealed class WorkspaceCommandEditorWiringTests : IDisposable
{
    private readonly string _tempRoot;

    public WorkspaceCommandEditorWiringTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-cmd-wiring-{Guid.NewGuid():N}");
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
        Func<bool>? isAppLocked = null)
    {
        var root = Path.Combine(_tempRoot, name);
        var locations = TypicaWorkspaceBridge.DefaultStorageLocations(root);
        var bridge = TypicaWorkspaceBridge.Open(locations);
        var store = new WorkspaceStore(bridge, isAppLocked: isAppLocked);
        store.BootstrapColdStart();
        var layout = new WorkspaceLayoutState(1280);
        var focusCalls = new List<string>();
        var dispatcher = new WorkspaceCommandDispatcher(
            store,
            layout,
            onFocusSearch: () => focusCalls.Add("search"),
            isAppLocked: isAppLocked);
        return (bridge, store, layout, dispatcher, focusCalls);
    }

    [Fact]
    public void CommandPaletteCatalogIncludesRevisionsPreviewSplitFindAndReplace()
    {
        var catalog = CommandPaletteEngine.BuildCatalog();
        var ids = catalog.Select(c => c.Id).ToHashSet(StringComparer.Ordinal);

        Assert.Contains("item.revisions", ids);
        Assert.Contains("editor.toggle_preview", ids);
        Assert.Contains("editor.toggle_split", ids);
        Assert.Contains("editor.find", ids);
        Assert.Contains("editor.replace", ids);
        Assert.Contains("emacs.isearch_forward", ids);
        Assert.Contains("emacs.isearch_backward", ids);

        Assert.Contains(CommandPaletteEngine.Filter(catalog, "revisions"), c => c.Id == "item.revisions");
        Assert.Contains(CommandPaletteEngine.Filter(catalog, "preview"), c => c.Id == "editor.toggle_preview");
        Assert.Contains(CommandPaletteEngine.Filter(catalog, "split"), c => c.Id == "editor.toggle_split");
        Assert.Contains(CommandPaletteEngine.Filter(catalog, "find"), c => c.Id == "editor.find");
        Assert.Contains(CommandPaletteEngine.Filter(catalog, "replace"), c => c.Id == "editor.replace");
        Assert.Contains(CommandPaletteEngine.Filter(catalog, "isearch"), c => c.Id == "emacs.isearch_forward");
        Assert.Contains(CommandPaletteEngine.Filter(catalog, "isearch"), c => c.Id == "emacs.isearch_backward");
        Assert.Equal("Ctrl+S", catalog.Single(c => c.Id == "emacs.isearch_forward").ShortcutHint);
        Assert.Equal("Ctrl+R", catalog.Single(c => c.Id == "emacs.isearch_backward").ShortcutHint);
    }

    [Fact]
    public void ItemRevisionsCommandOpensInspectorRefreshesRevisionsAndClosesPalette()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("revisions");
        using var _ = bridge;

        var created = store.CreateItem("Rev Note", "V1");
        Assert.NotNull(created);

        bridge.PatchItem(
            created.Item.Id,
            new FfiItemPatch(
                Title: "Rev Note V2",
                ContentInline: "V2",
                ClearContent: false,
                FolderId: null,
                ClearFolder: false,
                Pinned: null,
                Archived: null,
                TagNames: null,
                BaseRevision: created.Item.Revision));

        Assert.Single(store.SelectedRevisions);

        layout.IsInspectorVisible = false;
        layout.OpenCommandPalette("revisions");
        Assert.True(layout.IsCommandPaletteOpen);

        Assert.True(dispatcher.Execute("item.revisions"));

        Assert.True(layout.IsInspectorVisible);
        Assert.False(layout.IsCommandPaletteOpen);
        Assert.Equal(new ulong[] { 2, 1 }, store.SelectedRevisions.Select(r => r.Revision).ToArray());

        Assert.True(dispatcher.Execute("item.revisions"));
        Assert.True(layout.IsInspectorVisible);
    }

    [Fact]
    public void ItemRevisionsWithoutSelectedItemOpensInspectorWithoutError()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("revisions-empty");
        using var _ = bridge;

        store.SelectItem(null);
        layout.IsInspectorVisible = false;
        layout.OpenCommandPalette();

        Assert.True(dispatcher.Execute("item.revisions"));
        Assert.True(layout.IsInspectorVisible);
        Assert.False(layout.IsCommandPaletteOpen);
        Assert.Empty(store.SelectedRevisions);
        Assert.Null(store.LastError);
    }

    [Fact]
    public void PreviewAndSplitToggleCommandsPreserveDraftAndSelection()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("preview-split");
        using var _ = bridge;

        var note = store.CreateItem("Markdown Note", "# Heading\n\nSome **bold** text", FfiItemKind.Markdown);
        Assert.NotNull(note);

        store.UpdateDraft("Markdown Note", "# Heading\n\nSome **edited** text");
        layout.EditorSelectionStart = 18;
        layout.EditorSelectionLength = 6;
        Assert.True(store.HasUnsavedChanges);
        Assert.Equal(EditorPresentationMode.LivePreview, layout.EditorPresentationMode);

        layout.OpenCommandPalette();
        Assert.True(dispatcher.Execute("editor.toggle_preview"));
        Assert.Equal(EditorPresentationMode.Source, layout.EditorPresentationMode);
        Assert.False(layout.IsCommandPaletteOpen);
        Assert.Equal("# Heading\n\nSome **edited** text", store.DraftContent);
        Assert.Equal(18, layout.EditorSelectionStart);
        Assert.Equal(6, layout.EditorSelectionLength);
        Assert.True(store.HasUnsavedChanges);

        Assert.True(dispatcher.Execute("editor.toggle_split"));
        Assert.Equal(EditorPresentationMode.Split, layout.EditorPresentationMode);
        Assert.Equal("# Heading\n\nSome **edited** text", store.DraftContent);
        Assert.Equal(18, layout.EditorSelectionStart);
        Assert.Equal(6, layout.EditorSelectionLength);

        Assert.True(dispatcher.Execute("editor.toggle_split"));
        Assert.Equal(EditorPresentationMode.Source, layout.EditorPresentationMode);
        Assert.Equal(18, layout.EditorSelectionStart);
        Assert.Equal(6, layout.EditorSelectionLength);

        Assert.True(dispatcher.Execute("emacs.toggle_preview"));
        Assert.Equal(EditorPresentationMode.LivePreview, layout.EditorPresentationMode);
        Assert.Equal("# Heading\n\nSome **edited** text", store.DraftContent);
        Assert.Equal(18, layout.EditorSelectionStart);
        Assert.Equal(6, layout.EditorSelectionLength);

        Assert.True(dispatcher.Execute("editor.toggle_split"));
        Assert.Equal(EditorPresentationMode.Split, layout.EditorPresentationMode);
        Assert.True(dispatcher.Execute("editor.toggle_preview"));
        Assert.Equal(EditorPresentationMode.LivePreview, layout.EditorPresentationMode);
    }

    [Fact]
    public void EditorFindFallsBackToWorkspaceSearchWhenNoEditableItemSelected()
    {
        var (bridge, store, layout, dispatcher, focusCalls) = CreateWorkspace("find-fallback");
        using var _ = bridge;

        layout.OpenCommandPalette();
        Assert.True(dispatcher.Execute("editor.find"));
        Assert.False(layout.FindReplace.IsVisible);
        Assert.False(layout.IsCommandPaletteOpen);
        Assert.Single(focusCalls);

        var imageItem = store.CreateItem("Photo", string.Empty, FfiItemKind.Image);
        Assert.NotNull(imageItem);
        Assert.True(dispatcher.Execute("editor.find"));
        Assert.False(layout.FindReplace.IsVisible);
        Assert.Equal(2, focusCalls.Count);

        var linkItem = store.CreateItem("Reference", "{\"url\":\"https://example.com\"}", FfiItemKind.Link);
        Assert.NotNull(linkItem);
        Assert.True(dispatcher.Execute("editor.find"));
        Assert.False(layout.FindReplace.IsVisible);
        Assert.Equal(3, focusCalls.Count);
    }

    [Fact]
    public void EditorFindNextPrevAndReplaceWithUtf16CjkAndCleanDraftGuards()
    {
        var (bridge, store, layout, dispatcher, focusCalls) = CreateWorkspace("find-replace-cjk");
        using var _ = bridge;

        var note = store.CreateItem(
            "CJK Note",
            "你好😀Typica世界typica结束",
            FfiItemKind.Markdown);
        Assert.NotNull(note);
        Assert.False(store.HasUnsavedChanges);

        var revealBeforeOpen = layout.FindReplace.RevealToken;
        Assert.True(dispatcher.Execute("editor.find"));
        Assert.True(layout.FindReplace.IsVisible);
        Assert.Empty(focusCalls);
        Assert.False(store.HasUnsavedChanges);
        Assert.Equal(revealBeforeOpen + 1, layout.FindReplace.RevealToken);

        layout.FindReplace.SetFindText("Typica");
        Assert.Equal(2, layout.FindReplace.MatchCount);
        Assert.Equal(new Utf16Range(4, 6), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(4, layout.EditorSelectionStart);
        Assert.Equal(6, layout.EditorSelectionLength);
        Assert.Equal("1/2", layout.FindReplace.MatchBadgeText);
        Assert.False(store.HasUnsavedChanges);
        Assert.Equal(revealBeforeOpen + 2, layout.FindReplace.RevealToken);

        Assert.True(dispatcher.Execute("editor.find_next"));
        Assert.Equal(new Utf16Range(12, 6), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(12, layout.EditorSelectionStart);
        Assert.Equal(6, layout.EditorSelectionLength);
        Assert.Equal("2/2", layout.FindReplace.MatchBadgeText);
        Assert.Equal(revealBeforeOpen + 3, layout.FindReplace.RevealToken);

        Assert.True(dispatcher.Execute("editor.find_next"));
        Assert.Equal(new Utf16Range(4, 6), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(revealBeforeOpen + 4, layout.FindReplace.RevealToken);

        Assert.True(dispatcher.Execute("editor.find_prev"));
        Assert.Equal(new Utf16Range(12, 6), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(revealBeforeOpen + 5, layout.FindReplace.RevealToken);

        layout.FindReplace.SetCaseSensitive(true);
        Assert.Equal(1, layout.FindReplace.MatchCount);
        Assert.Equal(new Utf16Range(4, 6), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(revealBeforeOpen + 6, layout.FindReplace.RevealToken);

        layout.FindReplace.SetFindText("不存在");
        Assert.Equal(0, layout.FindReplace.MatchCount);
        Assert.Null(layout.FindReplace.ActiveMatchRange);
        Assert.Equal(revealBeforeOpen + 6, layout.FindReplace.RevealToken);
        Assert.False(layout.FindReplace.ReplaceCurrent());
        Assert.Equal(0, layout.FindReplace.ReplaceAll());
        Assert.False(store.HasUnsavedChanges);

        layout.FindReplace.SetFindText("世界");
        Assert.Equal(1, layout.FindReplace.MatchCount);
        Assert.Equal(new Utf16Range(10, 2), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(revealBeforeOpen + 7, layout.FindReplace.RevealToken);

        layout.FindReplace.SetReplaceText("地球🌏");
        Assert.True(dispatcher.Execute("editor.replace"));
        Assert.True(layout.FindReplace.IsReplaceVisible);
        Assert.Equal("你好😀Typica地球🌏typica结束", store.DraftContent);
        Assert.True(store.HasUnsavedChanges);

        layout.FindReplace.SetCaseSensitive(false);
        layout.FindReplace.SetFindText("typica");
        layout.FindReplace.SetReplaceText("TypicaPro");
        Assert.Equal(2, layout.FindReplace.MatchCount);
        var replacedCount = layout.FindReplace.ReplaceAll();
        Assert.Equal(2, replacedCount);
        Assert.Equal("你好😀TypicaPro地球🌏TypicaPro结束", store.DraftContent);
        Assert.True(store.HasUnsavedChanges);
    }

    [Fact]
    public void EditorReplaceOpensBarWhenClosedWithoutMutatingCleanDraft()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("replace-open-clean");
        using var _ = bridge;

        var note = store.CreateItem("Plain", "alpha beta alpha", FfiItemKind.Plaintext);
        Assert.NotNull(note);

        layout.FindReplace.SetFindText("alpha");
        layout.FindReplace.SetReplaceText("gamma");
        layout.FindReplace.Close();
        Assert.False(layout.FindReplace.IsVisible);
        Assert.False(store.HasUnsavedChanges);

        Assert.True(dispatcher.Execute("editor.replace"));
        Assert.True(layout.FindReplace.IsVisible);
        Assert.True(layout.FindReplace.IsReplaceVisible);
        Assert.Equal("alpha beta alpha", store.DraftContent);
        Assert.False(store.HasUnsavedChanges);
    }

    [Fact]
    public void LockedVaultAndAppLockGuardFindAndReplace()
    {
        var appLocked = false;
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("locked-guards", () => appLocked);
        using var _ = bridge;

        bridge.SetupVault("correct horse battery staple");
        var vaultFolder = store.CreateFolder("Vault", isVault: true);
        Assert.NotNull(vaultFolder);
        var secret = store.CreateItem(
            "Secret",
            "secret needle secret",
            FfiItemKind.Markdown,
            folderId: vaultFolder.Id,
            encrypt: true);
        Assert.NotNull(secret);
        Assert.True(store.VaultConfigured);
        Assert.True(store.IsVaultCurrentlyUnlocked);

        Assert.True(dispatcher.Execute("editor.find"));
        layout.FindReplace.SetFindText("needle");
        Assert.True(layout.FindReplace.IsVisible);
        Assert.Equal(1, layout.FindReplace.MatchCount);

        Assert.True(dispatcher.Execute("app.lock_vault"));
        Assert.True(store.IsVaultLockedScreenActive);
        Assert.False(layout.FindReplace.IsVisible);
        Assert.Equal(0, layout.FindReplace.MatchCount);
        Assert.Null(layout.FindReplace.ActiveMatchRange);
        Assert.Equal(string.Empty, store.DraftContent);

        layout.FindReplace.SetReplaceText("pin");
        Assert.False(layout.FindReplace.ReplaceCurrent());
        Assert.Equal(0, layout.FindReplace.ReplaceAll());
        Assert.False(store.HasUnsavedChanges);

        Assert.False(dispatcher.Execute("editor.find"));
        Assert.False(layout.FindReplace.IsVisible);
        Assert.False(dispatcher.Execute("editor.replace"));
        Assert.False(layout.FindReplace.IsVisible);
        Assert.False(store.HasUnsavedChanges);

        Assert.True(store.UnlockVault("correct horse battery staple"));
        var plain = store.CreateItem("Plain", "needle here", FfiItemKind.Plaintext);
        Assert.NotNull(plain);
        Assert.True(dispatcher.Execute("editor.find"));
        layout.FindReplace.SetFindText("needle");
        Assert.Equal(1, layout.FindReplace.MatchCount);

        appLocked = true;
        Assert.False(dispatcher.Execute("editor.find"));
        Assert.False(dispatcher.Execute("editor.find_next"));
        Assert.False(dispatcher.Execute("editor.find_prev"));
        Assert.False(dispatcher.Execute("editor.replace"));
        Assert.False(dispatcher.Execute("item.revisions"));
        Assert.False(dispatcher.Execute("editor.toggle_preview"));
        Assert.False(dispatcher.Execute("editor.toggle_split"));
        layout.FindReplace.SetReplaceText("blocked");
        Assert.False(layout.FindReplace.ReplaceCurrent());
        Assert.Equal(0, layout.FindReplace.ReplaceAll());
        Assert.Equal("needle here", store.DraftContent);
        Assert.False(store.HasUnsavedChanges);
    }

    [Fact]
    public void EditorFindSupportsCodeItemsAndBlocksTrashedItems()
    {
        var (bridge, store, layout, dispatcher, focusCalls) = CreateWorkspace("code-and-trash");
        using var _ = bridge;

        var jsonItem = store.CreateItem(
            "Config",
            "{\"key\":\"alpha\",\"next\":\"alpha\"}",
            FfiItemKind.Json);
        Assert.NotNull(jsonItem);

        Assert.True(dispatcher.Execute("editor.find"));
        Assert.True(layout.FindReplace.IsVisible);
        layout.FindReplace.SetFindText("alpha");
        Assert.Equal(2, layout.FindReplace.MatchCount);
        Assert.Equal(new Utf16Range(8, 5), layout.FindReplace.ActiveMatchRange);

        Assert.True(store.DeleteSelectedItem());
        store.SelectTrashFilter();
        store.SelectItem(jsonItem.Item.Id);
        Assert.NotNull(store.SelectedItemDetail?.Item.DeletedAt);
        Assert.False(layout.FindReplace.IsVisible);
        Assert.False(layout.FindReplace.ReplaceCurrent());
        Assert.Equal(0, layout.FindReplace.ReplaceAll());
        Assert.True(dispatcher.Execute("editor.find"));
        Assert.False(layout.FindReplace.IsVisible);
        Assert.Single(focusCalls);
    }

    [Fact]
    public void FindAndReplaceUsesSynchronizedEditorSelectionAndResetsOnItemSwitch()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("selection-sync");
        using var _ = bridge;

        var first = store.CreateItem("First", "alpha one alpha two alpha three", FfiItemKind.Plaintext);
        Assert.NotNull(first);

        Assert.True(dispatcher.Execute("editor.find"));
        var revealAfterOpen = layout.FindReplace.RevealToken;

        layout.FindReplace.SetFindText("alpha");
        Assert.Equal(3, layout.FindReplace.MatchCount);
        Assert.Equal(new Utf16Range(0, 5), layout.FindReplace.ActiveMatchRange);
        Assert.True(layout.FindReplace.RevealToken > revealAfterOpen);

        layout.SetEditorSelection(12, 0);
        Assert.True(dispatcher.Execute("editor.find_next"));
        Assert.Equal(2, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(20, 5), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(20, layout.EditorSelectionStart);
        Assert.Equal(5, layout.EditorSelectionLength);

        layout.SetEditorSelection(16, 0);
        Assert.True(dispatcher.Execute("editor.find_prev"));
        Assert.Equal(1, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(10, 5), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(10, layout.EditorSelectionStart);
        Assert.Equal(5, layout.EditorSelectionLength);

        layout.SetEditorSelection(18, 0);
        layout.FindReplace.SetReplaceText("beta");
        Assert.True(layout.FindReplace.ReplaceCurrent());
        Assert.Equal("alpha one alpha two beta three", store.DraftContent);

        var second = store.CreateItem("Second", "unrelated body", FfiItemKind.Plaintext);
        Assert.NotNull(second);
        Assert.Equal(0, layout.EditorSelectionStart);
        Assert.Equal(0, layout.EditorSelectionLength);
    }

    [Fact]
    public void ClosedBarFindNextAndFindPreviousUpdateSelectionAndIncrementRevealToken()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("closed-bar-reveal");
        using var _ = bridge;

        var note = store.CreateItem("Note", "alpha one alpha two alpha three", FfiItemKind.Markdown);
        Assert.NotNull(note);

        Assert.True(dispatcher.Execute("editor.find"));
        layout.FindReplace.SetFindText("alpha");
        var revealAfterQuery = layout.FindReplace.RevealToken;
        Assert.True(layout.FindReplace.IsVisible);
        Assert.Equal(0, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(0, layout.EditorSelectionStart);
        Assert.Equal(5, layout.EditorSelectionLength);

        layout.FindReplace.Close();
        Assert.False(layout.FindReplace.IsVisible);
        Assert.Equal("alpha", layout.FindReplace.FindText);

        Assert.True(dispatcher.Execute("editor.find_next"));
        Assert.False(layout.FindReplace.IsVisible);
        Assert.Equal(1, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(10, 5), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(10, layout.EditorSelectionStart);
        Assert.Equal(5, layout.EditorSelectionLength);
        Assert.Equal(revealAfterQuery + 1, layout.FindReplace.RevealToken);

        Assert.True(dispatcher.Execute("editor.find_next"));
        Assert.False(layout.FindReplace.IsVisible);
        Assert.Equal(2, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(20, 5), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(20, layout.EditorSelectionStart);
        Assert.Equal(5, layout.EditorSelectionLength);
        Assert.Equal(revealAfterQuery + 2, layout.FindReplace.RevealToken);

        Assert.True(dispatcher.Execute("editor.find_prev"));
        Assert.False(layout.FindReplace.IsVisible);
        Assert.Equal(1, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(10, 5), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(10, layout.EditorSelectionStart);
        Assert.Equal(5, layout.EditorSelectionLength);
        Assert.Equal(revealAfterQuery + 3, layout.FindReplace.RevealToken);

        layout.FindReplace.Clear(closeBar: true, clearQueries: true);
        Assert.False(layout.FindReplace.IsVisible);
        Assert.True(dispatcher.Execute("editor.find_next"));
        Assert.True(layout.FindReplace.IsVisible);
        Assert.Equal(revealAfterQuery + 4, layout.FindReplace.RevealToken);
    }

    [Fact]
    public void InlineJsonlSupportsFindNextPrevAndReplaceWhileBlobJsonlIsGatedOut()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("jsonl-find-replace");
        using var _ = bridge;

        var inlineJsonl = store.CreateItem(
            "Events",
            "{\"id\":1,\"msg\":\"alpha\"}\n{\"id\":2,\"msg\":\"beta\"}\n{\"id\":3,\"msg\":\"alpha\"}",
            FfiItemKind.Jsonl);
        Assert.NotNull(inlineJsonl);
        Assert.True(WorkspaceLayoutState.SupportsInEditorFind(inlineJsonl.Item));
        Assert.True(layout.CanUseInEditorFind);

        Assert.True(dispatcher.Execute("editor.find"));
        layout.FindReplace.SetFindText("alpha");
        var revealAfterQuery = layout.FindReplace.RevealToken;
        Assert.Equal(2, layout.FindReplace.MatchCount);
        Assert.Equal(0, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(15, 5), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(15, layout.EditorSelectionStart);
        Assert.Equal(5, layout.EditorSelectionLength);

        layout.FindReplace.Close();
        Assert.True(dispatcher.Execute("editor.find_next"));
        Assert.Equal(1, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(60, 5), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(60, layout.EditorSelectionStart);
        Assert.Equal(5, layout.EditorSelectionLength);
        Assert.Equal(revealAfterQuery + 1, layout.FindReplace.RevealToken);

        Assert.True(dispatcher.Execute("editor.find_prev"));
        Assert.Equal(0, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(15, 5), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(revealAfterQuery + 2, layout.FindReplace.RevealToken);

        layout.FindReplace.SetReplaceText("omega");
        Assert.True(dispatcher.Execute("editor.replace"));
        Assert.True(layout.FindReplace.IsVisible);
        Assert.True(layout.FindReplace.IsReplaceVisible);
        Assert.False(store.HasUnsavedChanges);

        Assert.True(layout.FindReplace.ReplaceCurrent());
        Assert.Equal("{\"id\":1,\"msg\":\"omega\"}\n{\"id\":2,\"msg\":\"beta\"}\n{\"id\":3,\"msg\":\"alpha\"}", store.DraftContent);
        Assert.True(store.HasUnsavedChanges);
        Assert.Equal(1, layout.FindReplace.MatchCount);
        Assert.Equal(new Utf16Range(60, 5), layout.FindReplace.ActiveMatchRange);

        Assert.Equal(1, layout.FindReplace.ReplaceAll());
        Assert.Equal("{\"id\":1,\"msg\":\"omega\"}\n{\"id\":2,\"msg\":\"beta\"}\n{\"id\":3,\"msg\":\"omega\"}", store.DraftContent);
        Assert.Equal(0, layout.FindReplace.MatchCount);

        var blobBackedJsonl = inlineJsonl.Item with { BlobSha256 = "0123456789abcdef" };
        Assert.False(WorkspaceLayoutState.SupportsInEditorFind(blobBackedJsonl));
    }

    [Fact]
    public void PreExistingCrlfAndCrInlineJsonlDraftsAlignFindAndSelectionBeforeEdit()
    {
        var (bridge, store, layout, dispatcher, _) = CreateWorkspace("jsonl-crlf-find-selection");
        using var _ = bridge;

        var crlfBody = "{\"id\":1,\"msg\":\"alpha\"}\r\n{\"id\":2,\"msg\":\"beta\"}\r\n{\"id\":3,\"msg\":\"alpha\"}";
        var created = store.CreateItem("Events CRLF", crlfBody, FfiItemKind.Jsonl);
        Assert.NotNull(created);

        store.SelectItem(null);
        store.SelectItem(created.Item.Id);
        Assert.False(store.HasUnsavedChanges);
        Assert.Equal(crlfBody, store.DraftContent);

        var model = new JsonlTableModel(pageSize: 50);
        model.LoadInline(store.DraftContent);
        var lfViewerText = JsonlTableModel.NormalizeLineEndings(store.DraftContent);
        var crViewerText = lfViewerText.Replace('\n', '\r');

        Assert.False(store.HasUnsavedChanges);
        Assert.Equal(crlfBody, store.DraftContent);

        Assert.True(dispatcher.Execute("editor.find"));
        layout.FindReplace.SetFindText("alpha");
        Assert.False(store.HasUnsavedChanges);
        Assert.Equal(crlfBody, store.DraftContent);
        Assert.Equal(2, layout.FindReplace.MatchCount);

        var firstAlphaDraft = crlfBody.IndexOf("alpha", StringComparison.Ordinal);
        var secondAlphaDraft = crlfBody.LastIndexOf("alpha", StringComparison.Ordinal);
        Assert.Equal(new Utf16Range(firstAlphaDraft, 5), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(firstAlphaDraft, layout.EditorSelectionStart);
        Assert.Equal(5, layout.EditorSelectionLength);

        var match1ViewerLf = model.MapDraftRangeToViewer(lfViewerText, layout.EditorSelectionStart, layout.EditorSelectionLength);
        Assert.Equal("alpha", lfViewerText.Substring(match1ViewerLf.Start, match1ViewerLf.Length));
        Assert.Equal(1, model.RevealDraftRange(layout.EditorSelectionStart, layout.EditorSelectionLength)?.RowIndex);

        Assert.True(dispatcher.Execute("editor.find_next"));
        Assert.False(store.HasUnsavedChanges);
        Assert.Equal(1, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(secondAlphaDraft, 5), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(secondAlphaDraft, layout.EditorSelectionStart);

        var match2ViewerLf = model.MapDraftRangeToViewer(lfViewerText, layout.EditorSelectionStart, layout.EditorSelectionLength);
        var match2ViewerCr = model.MapDraftRangeToViewer(crViewerText, layout.EditorSelectionStart, layout.EditorSelectionLength);
        Assert.Equal(lfViewerText.LastIndexOf("alpha", StringComparison.Ordinal), match2ViewerLf.Start);
        Assert.Equal("alpha", lfViewerText.Substring(match2ViewerLf.Start, match2ViewerLf.Length));
        Assert.Equal("alpha", crViewerText.Substring(match2ViewerCr.Start, match2ViewerCr.Length));
        Assert.Equal(3, model.RevealDraftRange(layout.EditorSelectionStart, layout.EditorSelectionLength)?.RowIndex);

        Assert.True(model.TryGetSourceRangeForRow(2, out var row2LfRange));
        var row2ViewerCr = JsonlTableModel.MapLfRangeToRaw(crViewerText, row2LfRange.Start, 0);
        var row2DraftCaret = model.MapViewerRangeToDraft(crViewerText, row2ViewerCr.Start, 0);
        Assert.Equal(crlfBody.IndexOf("{\"id\":2", StringComparison.Ordinal), row2DraftCaret.Start);
        layout.SetEditorSelection(row2DraftCaret.Start, row2DraftCaret.Length);
        Assert.False(store.HasUnsavedChanges);

        Assert.True(dispatcher.Execute("editor.find_next"));
        Assert.Equal(1, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(secondAlphaDraft, 5), layout.FindReplace.ActiveMatchRange);
        Assert.True(dispatcher.Execute("editor.find_prev"));
        Assert.Equal(0, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(firstAlphaDraft, 5), layout.FindReplace.ActiveMatchRange);

        var betaViewerStart = crViewerText.IndexOf("beta", StringComparison.Ordinal);
        var betaDraftRange = model.MapViewerRangeToDraft(crViewerText, betaViewerStart, 4);
        Assert.Equal("beta", store.DraftContent.Substring(betaDraftRange.Start, betaDraftRange.Length));
        layout.SetEditorSelection(betaDraftRange.Start, betaDraftRange.Length);
        layout.FindReplace.SetFindText("beta");
        Assert.Equal(1, layout.FindReplace.MatchCount);
        Assert.Equal(betaDraftRange, layout.FindReplace.ActiveMatchRange);
        Assert.False(store.HasUnsavedChanges);

        layout.FindReplace.SetReplaceText("delta");
        Assert.True(layout.FindReplace.ReplaceCurrent());
        Assert.True(store.HasUnsavedChanges);
        Assert.Equal("{\"id\":1,\"msg\":\"alpha\"}\r\n{\"id\":2,\"msg\":\"delta\"}\r\n{\"id\":3,\"msg\":\"alpha\"}", store.DraftContent);

        model.LoadInline(store.DraftContent);
        var postEditViewer = JsonlTableModel.NormalizeLineEndings(store.DraftContent);
        var postEditRange = model.MapDraftRangeToViewer(postEditViewer, layout.EditorSelectionStart, layout.EditorSelectionLength);
        Assert.Equal(
            new Utf16Range(postEditViewer.IndexOf("delta", StringComparison.Ordinal) + "delta".Length, 0),
            postEditRange);
        Assert.Equal(
            new Utf16Range(layout.EditorSelectionStart, layout.EditorSelectionLength),
            model.MapViewerRangeToDraft(postEditViewer, postEditRange.Start, postEditRange.Length));

        var editedLf = postEditViewer.Replace("delta", "epsilon", StringComparison.Ordinal);
        store.UpdateDraft("Events CRLF", editedLf);
        model.LoadInline(store.DraftContent);
        Assert.Equal(editedLf, model.RawInlineText);
        layout.FindReplace.SetFindText("epsilon");
        Assert.Equal(1, layout.FindReplace.MatchCount);
        var epsilonViewer = model.MapDraftRangeToViewer(editedLf, layout.EditorSelectionStart, layout.EditorSelectionLength);
        Assert.Equal("epsilon", editedLf.Substring(epsilonViewer.Start, epsilonViewer.Length));

        var crBody = "{\"id\":1,\"msg\":\"alpha\"}\r{\"id\":2,\"msg\":\"beta\"}\r{\"id\":3,\"msg\":\"alpha\"}";
        var crCreated = store.CreateItem("Events CR", crBody, FfiItemKind.Jsonl);
        Assert.NotNull(crCreated);
        store.SelectItem(null);
        store.SelectItem(crCreated.Item.Id);
        Assert.False(store.HasUnsavedChanges);
        Assert.Equal(crBody, store.DraftContent);

        model.LoadInline(store.DraftContent);
        var crItemLfViewer = JsonlTableModel.NormalizeLineEndings(store.DraftContent);
        layout.FindReplace.SetFindText("alpha");
        Assert.Equal(2, layout.FindReplace.MatchCount);
        Assert.True(dispatcher.Execute("editor.find_next"));
        var crSecondAlphaDraft = crBody.LastIndexOf("alpha", StringComparison.Ordinal);
        Assert.Equal(new Utf16Range(crSecondAlphaDraft, 5), layout.FindReplace.ActiveMatchRange);
        var crSecondAlphaViewer = model.MapDraftRangeToViewer(crItemLfViewer, layout.EditorSelectionStart, layout.EditorSelectionLength);
        Assert.Equal("alpha", crItemLfViewer.Substring(crSecondAlphaViewer.Start, crSecondAlphaViewer.Length));
        Assert.Equal(3, model.RevealDraftRange(layout.EditorSelectionStart, layout.EditorSelectionLength)?.RowIndex);
        Assert.False(store.HasUnsavedChanges);
    }

    [Fact]
    public void EmacsIsearchForwardAndBackwardOpenFocusAdvanceAndFallback()
    {
        var (bridge, store, layout, dispatcher, focusCalls) = CreateWorkspace("emacs-isearch");
        using var _ = bridge;

        layout.OpenCommandPalette();
        Assert.True(dispatcher.Execute("emacs.isearch_forward"));
        Assert.False(layout.FindReplace.IsVisible);
        Assert.False(layout.IsCommandPaletteOpen);
        Assert.True(layout.IsSearchFocused);
        Assert.Single(focusCalls);

        layout.ClearTransientFocus();
        Assert.True(dispatcher.Execute("emacs.isearch_backward"));
        Assert.False(layout.FindReplace.IsVisible);
        Assert.True(layout.IsSearchFocused);
        Assert.Equal(2, focusCalls.Count);

        var imageItem = store.CreateItem("Photo", string.Empty, FfiItemKind.Image);
        Assert.NotNull(imageItem);
        layout.ClearTransientFocus();
        Assert.True(dispatcher.Execute("emacs.isearch_forward"));
        Assert.False(layout.FindReplace.IsVisible);
        Assert.True(layout.IsSearchFocused);
        Assert.Equal(3, focusCalls.Count);

        layout.ClearTransientFocus();
        Assert.True(dispatcher.Execute("emacs.isearch_backward"));
        Assert.False(layout.FindReplace.IsVisible);
        Assert.True(layout.IsSearchFocused);
        Assert.Equal(4, focusCalls.Count);

        var note = store.CreateItem(
            "Isearch Note",
            "alpha mid alpha tail alpha",
            FfiItemKind.Markdown);
        Assert.NotNull(note);
        layout.ClearTransientFocus();

        var initialFocusToken = layout.FindReplace.FocusToken;
        var initialRevealToken = layout.FindReplace.RevealToken;
        layout.OpenCommandPalette();
        Assert.True(dispatcher.Execute("emacs.isearch_forward"));
        Assert.True(layout.FindReplace.IsVisible);
        Assert.False(layout.FindReplace.IsReplaceVisible);
        Assert.False(layout.IsCommandPaletteOpen);
        Assert.False(layout.IsSearchFocused);
        Assert.Equal(4, focusCalls.Count);
        Assert.Equal(initialFocusToken + 1, layout.FindReplace.FocusToken);
        Assert.Equal(initialRevealToken + 1, layout.FindReplace.RevealToken);

        Assert.True(dispatcher.Execute("emacs.isearch_backward"));
        Assert.True(layout.FindReplace.IsVisible);
        Assert.False(layout.FindReplace.IsReplaceVisible);
        Assert.Equal(initialFocusToken + 2, layout.FindReplace.FocusToken);
        Assert.Equal(initialRevealToken + 2, layout.FindReplace.RevealToken);

        layout.FindReplace.SetFindText("alpha");
        Assert.Equal(3, layout.FindReplace.MatchCount);
        Assert.Equal(0, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(0, 5), layout.FindReplace.ActiveMatchRange);

        var focusTokenBeforeAdvance = layout.FindReplace.FocusToken;
        var revealTokenBeforeAdvance = layout.FindReplace.RevealToken;
        Assert.True(dispatcher.Execute("emacs.isearch_forward"));
        Assert.Equal(1, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(10, 5), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(10, layout.EditorSelectionStart);
        Assert.Equal(5, layout.EditorSelectionLength);
        Assert.Equal(focusTokenBeforeAdvance, layout.FindReplace.FocusToken);
        Assert.Equal(revealTokenBeforeAdvance + 1, layout.FindReplace.RevealToken);
        Assert.False(layout.FindReplace.IsReplaceVisible);

        Assert.True(dispatcher.Execute("emacs.isearch_forward"));
        Assert.Equal(2, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(21, 5), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(focusTokenBeforeAdvance, layout.FindReplace.FocusToken);

        Assert.True(dispatcher.Execute("emacs.isearch_forward"));
        Assert.Equal(0, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(0, 5), layout.FindReplace.ActiveMatchRange);

        Assert.True(dispatcher.Execute("emacs.isearch_backward"));
        Assert.Equal(2, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(21, 5), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(21, layout.EditorSelectionStart);
        Assert.Equal(5, layout.EditorSelectionLength);
        Assert.Equal(focusTokenBeforeAdvance, layout.FindReplace.FocusToken);

        Assert.True(dispatcher.Execute("emacs.isearch_backward"));
        Assert.Equal(1, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(10, 5), layout.FindReplace.ActiveMatchRange);

        layout.FindReplace.Close();
        Assert.False(layout.FindReplace.IsVisible);
        Assert.True(dispatcher.Execute("emacs.isearch_backward"));
        Assert.True(layout.FindReplace.IsVisible);
        Assert.False(layout.FindReplace.IsReplaceVisible);
        Assert.Equal(focusTokenBeforeAdvance + 1, layout.FindReplace.FocusToken);
        Assert.Equal(1, layout.FindReplace.ActiveMatchIndex);
    }

    [Fact]
    public void EmacsIsearchVaultAndAppLockGuardsAndAcceleratorRouting()
    {
        var appLocked = false;
        var (bridge, store, layout, dispatcher, focusCalls) = CreateWorkspace("emacs-isearch-locks", () => appLocked);
        using var _ = bridge;

        bridge.SetupVault("correct horse battery staple");
        var vaultFolder = store.CreateFolder("Vault", isVault: true);
        Assert.NotNull(vaultFolder);
        var secret = store.CreateItem(
            "Secret",
            "secret needle secret",
            FfiItemKind.Markdown,
            folderId: vaultFolder.Id,
            encrypt: true);
        Assert.NotNull(secret);

        Assert.True(dispatcher.Execute("emacs.isearch_forward"));
        Assert.True(layout.FindReplace.IsVisible);
        layout.FindReplace.SetFindText("needle");
        Assert.Equal(1, layout.FindReplace.MatchCount);

        Assert.True(dispatcher.Execute("app.lock_vault"));
        Assert.True(store.IsVaultLockedScreenActive);
        Assert.False(layout.FindReplace.IsVisible);

        var focusTokenWhileVaultLocked = layout.FindReplace.FocusToken;
        Assert.False(dispatcher.Execute("emacs.isearch_forward"));
        Assert.False(dispatcher.Execute("emacs.isearch_backward"));
        Assert.False(layout.FindReplace.IsVisible);
        Assert.Equal(focusTokenWhileVaultLocked, layout.FindReplace.FocusToken);
        Assert.Empty(focusCalls);

        Assert.True(store.UnlockVault("correct horse battery staple"));
        var plain = store.CreateItem("Plain", "plain needle", FfiItemKind.Markdown);
        Assert.NotNull(plain);
        Assert.True(dispatcher.Execute("emacs.isearch_forward"));
        Assert.True(layout.FindReplace.IsVisible);
        layout.FindReplace.SetFindText("needle");
        Assert.Equal(1, layout.FindReplace.MatchCount);

        appLocked = true;
        var focusTokenWhileAppLocked = layout.FindReplace.FocusToken;
        Assert.False(dispatcher.Execute("emacs.isearch_forward"));
        Assert.False(dispatcher.Execute("emacs.isearch_backward"));
        Assert.Equal(focusTokenWhileAppLocked, layout.FindReplace.FocusToken);
        Assert.Empty(focusCalls);

        Assert.Equal("item.save", WorkspaceCommandDispatcher.ResolveAcceleratorCommand("item.save", FfiKeymapMode.Default, false, false));
        Assert.Equal("item.save", WorkspaceCommandDispatcher.ResolveAcceleratorCommand("item.save", FfiKeymapMode.Vim, true, false));
        Assert.Null(WorkspaceCommandDispatcher.ResolveAcceleratorCommand("item.save", FfiKeymapMode.Emacs, true, false));
        Assert.Null(WorkspaceCommandDispatcher.ResolveAcceleratorCommand("item.save", FfiKeymapMode.Emacs, false, true));
        Assert.Equal("emacs.isearch_forward", WorkspaceCommandDispatcher.ResolveAcceleratorCommand("item.save", FfiKeymapMode.Emacs, false, false));

        Assert.Null(WorkspaceCommandDispatcher.ResolveAcceleratorCommand("emacs.isearch_backward", FfiKeymapMode.Default, false, false));
        Assert.Null(WorkspaceCommandDispatcher.ResolveAcceleratorCommand("emacs.isearch_backward", FfiKeymapMode.Vim, true, false));
        Assert.Null(WorkspaceCommandDispatcher.ResolveAcceleratorCommand("emacs.isearch_backward", FfiKeymapMode.Emacs, true, false));
        Assert.Null(WorkspaceCommandDispatcher.ResolveAcceleratorCommand("emacs.isearch_backward", FfiKeymapMode.Emacs, false, true));
        Assert.Equal("emacs.isearch_backward", WorkspaceCommandDispatcher.ResolveAcceleratorCommand("emacs.isearch_backward", FfiKeymapMode.Emacs, false, false));

        Assert.Null(WorkspaceCommandDispatcher.ResolveAcceleratorCommand("nav.close_tab", FfiKeymapMode.Emacs, true, false));
        Assert.Equal("nav.close_tab", WorkspaceCommandDispatcher.ResolveAcceleratorCommand("nav.close_tab", FfiKeymapMode.Emacs, false, false));
    }

    [Fact]
    public void CommandPaletteCatalogIncludesVimSearchAndEmacsFindFile()
    {
        var catalog = CommandPaletteEngine.BuildCatalog();
        var ids = catalog.Select(c => c.Id).ToHashSet(StringComparer.Ordinal);

        Assert.Contains("emacs.find_file", ids);
        Assert.Contains("vim.search_forward", ids);
        Assert.Contains("vim.search_backward", ids);
        Assert.Contains("vim.search_next", ids);
        Assert.Contains("vim.search_prev", ids);

        Assert.Equal("Ctrl+X Ctrl+F", catalog.Single(c => c.Id == "emacs.find_file").ShortcutHint);
        Assert.Equal("/", catalog.Single(c => c.Id == "vim.search_forward").ShortcutHint);
        Assert.Equal("?", catalog.Single(c => c.Id == "vim.search_backward").ShortcutHint);
        Assert.Equal("n", catalog.Single(c => c.Id == "vim.search_next").ShortcutHint);
        Assert.Equal("N", catalog.Single(c => c.Id == "vim.search_prev").ShortcutHint);

        Assert.Equal("emacs.find_file", CommandPaletteEngine.Filter(catalog, "emacs.find_file").First().Id);
        Assert.Equal("vim.search_forward", CommandPaletteEngine.Filter(catalog, "vim.search_forward").First().Id);
        Assert.Equal("vim.search_backward", CommandPaletteEngine.Filter(catalog, "vim.search_backward").First().Id);
        Assert.Equal("vim.search_next", CommandPaletteEngine.Filter(catalog, "vim.search_next").First().Id);
        Assert.Equal("vim.search_prev", CommandPaletteEngine.Filter(catalog, "vim.search_prev").First().Id);
    }

    [Fact]
    public void VimSearchForwardAndBackwardTrackDirectionBackwardMatchSelectionAndSubmit()
    {
        var (bridge, store, layout, dispatcher, focusCalls) = CreateWorkspace("vim-search-direction");
        using var _ = bridge;

        var note = store.CreateItem("Search Note", "alpha mid alpha tail alpha", FfiItemKind.Markdown);
        Assert.NotNull(note);
        Assert.Equal(VimSearchDirection.Forward, layout.FindReplace.VimSearchDirection);
        Assert.False(layout.FindReplace.IsBackwardPrompt);

        layout.SetEditorSelection(16, 0);
        var focusBefore = layout.FindReplace.FocusToken;
        var revealBefore = layout.FindReplace.RevealToken;

        Assert.True(dispatcher.Execute("vim.search_backward"));
        Assert.True(layout.FindReplace.IsVisible);
        Assert.False(layout.FindReplace.IsReplaceVisible);
        Assert.Equal(VimSearchDirection.Backward, layout.FindReplace.VimSearchDirection);
        Assert.True(layout.FindReplace.IsBackwardPrompt);
        Assert.Equal(focusBefore + 1, layout.FindReplace.FocusToken);
        Assert.Equal(revealBefore + 1, layout.FindReplace.RevealToken);
        Assert.Empty(focusCalls);

        layout.FindReplace.SetFindText("alpha");
        Assert.Equal(3, layout.FindReplace.MatchCount);
        Assert.Equal(1, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(10, 5), layout.FindReplace.ActiveMatchRange);
        Assert.Equal(10, layout.EditorSelectionStart);
        Assert.Equal(5, layout.EditorSelectionLength);

        Assert.True(dispatcher.SubmitFindPrompt());
        Assert.Equal(0, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(0, 5), layout.FindReplace.ActiveMatchRange);

        Assert.True(dispatcher.SubmitFindPrompt());
        Assert.Equal(2, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(21, 5), layout.FindReplace.ActiveMatchRange);

        Assert.True(dispatcher.SubmitFindPrompt(shiftDown: true));
        Assert.Equal(0, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(0, 5), layout.FindReplace.ActiveMatchRange);

        layout.FindReplace.Close();
        Assert.False(layout.FindReplace.IsVisible);
        Assert.False(layout.FindReplace.IsBackwardPrompt);
        Assert.Equal(VimSearchDirection.Backward, layout.FindReplace.VimSearchDirection);

        Assert.True(dispatcher.Execute("vim.search_next"));
        Assert.Equal(2, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(21, 5), layout.FindReplace.ActiveMatchRange);

        Assert.True(dispatcher.Execute("vim.search_next"));
        Assert.Equal(1, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(10, 5), layout.FindReplace.ActiveMatchRange);

        Assert.True(dispatcher.Execute("vim.search_prev"));
        Assert.Equal(2, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(21, 5), layout.FindReplace.ActiveMatchRange);

        Assert.True(dispatcher.Execute("vim.search_backward"));
        Assert.True(layout.FindReplace.IsBackwardPrompt);
        Assert.True(dispatcher.Execute("emacs.isearch_forward"));
        Assert.False(layout.FindReplace.IsBackwardPrompt);
        Assert.Equal(0, layout.FindReplace.ActiveMatchIndex);

        Assert.True(dispatcher.Execute("vim.search_backward"));
        Assert.True(layout.FindReplace.IsBackwardPrompt);
        Assert.True(dispatcher.Execute("emacs.isearch_backward"));
        Assert.False(layout.FindReplace.IsBackwardPrompt);

        Assert.True(dispatcher.Execute("vim.search_backward"));
        Assert.True(layout.FindReplace.IsBackwardPrompt);
        Assert.True(dispatcher.Execute("editor.find"));
        Assert.False(layout.FindReplace.IsBackwardPrompt);

        layout.SetEditorSelection(6, 0);
        Assert.True(dispatcher.Execute("vim.search_forward"));
        Assert.Equal(VimSearchDirection.Forward, layout.FindReplace.VimSearchDirection);
        Assert.False(layout.FindReplace.IsBackwardPrompt);
        Assert.Equal(1, layout.FindReplace.ActiveMatchIndex);
        Assert.True(dispatcher.SubmitFindPrompt());
        Assert.Equal(2, layout.FindReplace.ActiveMatchIndex);
        Assert.True(dispatcher.Execute("vim.search_next"));
        Assert.Equal(0, layout.FindReplace.ActiveMatchIndex);
        Assert.True(dispatcher.Execute("vim.search_prev"));
        Assert.Equal(2, layout.FindReplace.ActiveMatchIndex);

        var wrapNote = store.CreateItem("Wrap Note", "xx alpha yy alpha", FfiItemKind.Plaintext);
        Assert.NotNull(wrapNote);
        layout.FindReplace.Clear(closeBar: true, clearQueries: true);
        layout.SetEditorSelection(0, 0);
        Assert.True(dispatcher.Execute("vim.search_backward"));
        layout.FindReplace.SetFindText("alpha");
        Assert.Equal(1, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(12, 5), layout.FindReplace.ActiveMatchRange);
    }

    [Fact]
    public void VimSearchEmptyQueryPreservesDirectionAndCountRepeatsAndFallbacksAndLocks()
    {
        var appLocked = false;
        var (bridge, store, layout, dispatcher, focusCalls) = CreateWorkspace("vim-search-empty-and-locks", () => appLocked);
        using var _ = bridge;

        Assert.True(dispatcher.Execute("vim.search_forward"));
        Assert.False(layout.FindReplace.IsVisible);
        Assert.True(layout.IsSearchFocused);
        Assert.Single(focusCalls);

        layout.ClearTransientFocus();
        Assert.True(dispatcher.Execute("vim.search_backward"));
        Assert.False(layout.FindReplace.IsVisible);
        Assert.True(layout.IsSearchFocused);
        Assert.Equal(2, focusCalls.Count);

        Assert.False(dispatcher.Execute("vim.search_next"));
        Assert.False(dispatcher.Execute("vim.search_prev"));
        Assert.Equal(2, focusCalls.Count);

        var imageItem = store.CreateItem("Image", string.Empty, FfiItemKind.Image);
        Assert.NotNull(imageItem);
        Assert.False(dispatcher.Execute("vim.search_next"));
        Assert.False(dispatcher.Execute("vim.search_prev"));

        var note = store.CreateItem("Note", "alpha mid alpha tail alpha", FfiItemKind.Markdown);
        Assert.NotNull(note);
        layout.FindReplace.Clear(closeBar: true, clearQueries: true);
        layout.FindReplace.VimSearchDirection = VimSearchDirection.Forward;

        layout.SetEditorSelection(16, 0);
        Assert.True(dispatcher.Execute("vim.search_prev"));
        Assert.True(layout.FindReplace.IsVisible);
        Assert.True(layout.FindReplace.IsBackwardPrompt);
        Assert.Equal(VimSearchDirection.Forward, layout.FindReplace.VimSearchDirection);

        Assert.True(dispatcher.SubmitFindPrompt());
        Assert.True(layout.FindReplace.IsVisible);
        Assert.True(layout.FindReplace.IsBackwardPrompt);
        Assert.Equal(VimSearchDirection.Forward, layout.FindReplace.VimSearchDirection);

        layout.FindReplace.SetFindText("alpha");
        Assert.Equal(1, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(10, 5), layout.FindReplace.ActiveMatchRange);
        Assert.True(dispatcher.SubmitFindPrompt());
        Assert.Equal(0, layout.FindReplace.ActiveMatchIndex);
        Assert.True(dispatcher.Execute("vim.search_next"));
        Assert.Equal(1, layout.FindReplace.ActiveMatchIndex);

        layout.FindReplace.Clear(closeBar: true, clearQueries: true);
        layout.FindReplace.VimSearchDirection = VimSearchDirection.Backward;
        Assert.True(dispatcher.Execute("vim.search_next"));
        Assert.True(layout.FindReplace.IsVisible);
        Assert.True(layout.FindReplace.IsBackwardPrompt);
        Assert.Equal(VimSearchDirection.Backward, layout.FindReplace.VimSearchDirection);

        layout.FindReplace.Close();
        Assert.True(dispatcher.Execute("vim.search_prev"));
        Assert.True(layout.FindReplace.IsVisible);
        Assert.False(layout.FindReplace.IsBackwardPrompt);
        Assert.Equal(VimSearchDirection.Backward, layout.FindReplace.VimSearchDirection);

        layout.FindReplace.VimSearchDirection = VimSearchDirection.Forward;
        layout.SetEditorSelection(0, 5);
        layout.FindReplace.SetFindText("alpha");
        var executor = new TypicaEditingCommandExecutor(cmd => { dispatcher.Execute(cmd); });
        var dummyBuffer = new TestableTextBuffer(note.Item.ContentInline ?? string.Empty);
        executor.Execute(
            new FfiCommandInvocation("vim.search_next", 2, null, null, null, null, null, null),
            dummyBuffer,
            FfiKeymapMode.Vim);
        Assert.Equal(2, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(21, 5), layout.FindReplace.ActiveMatchRange);

        executor.Execute(
            new FfiCommandInvocation("vim.search_prev", 2, null, null, null, null, null, null),
            dummyBuffer,
            FfiKeymapMode.Vim);
        Assert.Equal(0, layout.FindReplace.ActiveMatchIndex);
        Assert.Equal(new Utf16Range(0, 5), layout.FindReplace.ActiveMatchRange);

        bridge.SetupVault("correct horse battery staple");
        var vaultFolder = store.CreateFolder("Vault", isVault: true)!;
        var secret = store.CreateItem("Secret", "secret alpha", FfiItemKind.Markdown, vaultFolder.Id, encrypt: true)!;
        Assert.NotNull(secret);
        Assert.True(dispatcher.Execute("app.lock_vault"));
        Assert.False(dispatcher.Execute("vim.search_forward"));
        Assert.False(dispatcher.Execute("vim.search_backward"));
        Assert.False(dispatcher.Execute("vim.search_next"));
        Assert.False(dispatcher.Execute("vim.search_prev"));
        Assert.False(dispatcher.SubmitFindPrompt());

        Assert.True(store.UnlockVault("correct horse battery staple"));
        Assert.True(dispatcher.SelectItem(note.Item.Id));
        appLocked = true;
        Assert.False(dispatcher.Execute("vim.search_forward"));
        Assert.False(dispatcher.Execute("vim.search_backward"));
        Assert.False(dispatcher.Execute("vim.search_next"));
        Assert.False(dispatcher.Execute("vim.search_prev"));
        Assert.False(dispatcher.SubmitFindPrompt());
    }

    [Fact]
    public void EmacsFindFileOpensCommandPaletteAndRespectsAppLock()
    {
        var appLocked = false;
        var (bridge, store, layout, dispatcher, focusCalls) = CreateWorkspace("emacs-find-file", () => appLocked);
        using var _ = bridge;

        Assert.False(layout.IsCommandPaletteOpen);
        Assert.True(dispatcher.Execute("emacs.find_file"));
        Assert.True(layout.IsCommandPaletteOpen);
        Assert.Empty(focusCalls);

        layout.CloseCommandPalette();
        Assert.False(layout.IsCommandPaletteOpen);

        appLocked = true;
        Assert.False(dispatcher.Execute("emacs.find_file"));
        Assert.False(layout.IsCommandPaletteOpen);
    }
}

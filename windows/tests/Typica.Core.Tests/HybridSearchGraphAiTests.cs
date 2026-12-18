using Typica.Core;
using Typica.Core.Editor;
using Typica.Core.Ffi;
using Typica.Core.Security;
using Xunit;

namespace Typica.Core.Tests;

public sealed class HybridSearchGraphAiTests : IDisposable
{
    private readonly string _tempRoot;

    public HybridSearchGraphAiTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-m13-{Guid.NewGuid():N}");
        Directory.CreateDirectory(_tempRoot);
    }

    public void Dispose()
    {
        if (Directory.Exists(_tempRoot))
        {
            Directory.Delete(_tempRoot, recursive: true);
        }
    }

    [Fact]
    public async Task BridgeRemoteSearchGraphAndAiReindexEnforceVaultIsolation()
    {
        using var server = new MockSyncHttpAndWsServer("pat_m13_bridge");
        using var bridge = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "bridge.db"),
            Path.Combine(_tempRoot, "bridge-blobs"));
        bridge.SetupVault("correct horse battery staple");

        var workFolder = bridge.CreateFolder("Work", isVault: false);
        var vaultFolder = bridge.CreateFolder("VaultRoot", isVault: true);
        var vaultChild = bridge.CreateFolder("VaultChild", parentId: vaultFolder.Id, isVault: false);

        var target = bridge.CreateItem(new FfiItemCreate(
            Id: "m13-target",
            Kind: FfiItemKind.Markdown,
            Title: "Semantic Retrieval Spec",
            ContentInline: "Hybrid RRF search details.",
            FolderId: workFolder.Id,
            TagNames: ["search"],
            Pinned: true,
            Encrypt: false));

        var source = bridge.CreateItem(new FfiItemCreate(
            Id: "m13-source",
            Kind: FfiItemKind.Markdown,
            Title: "Overview Note",
            ContentInline: "See [[m13-target|Semantic Retrieval Spec]] for details.",
            FolderId: workFolder.Id,
            TagNames: [],
            Pinned: false,
            Encrypt: false));

        var vaultItem = bridge.CreateItem(new FfiItemCreate(
            Id: "m13-vault-item",
            Kind: FfiItemKind.Markdown,
            Title: "Vault Secret Note",
            ContentInline: "Hidden secret content.",
            FolderId: vaultChild.Id,
            TagNames: [],
            Pinned: false,
            Encrypt: false));

        Assert.Equal(FfiEncryptionMode.E2eeV1, vaultItem.Item.EncryptionMode);
        Assert.True(bridge.IsVaultFolder(vaultChild.Id));
        Assert.True(bridge.IsItemIdVaultProtected(vaultItem.Item.Id));

        var localExcl = bridge.QueryGraph(folderId: null, includeVault: false);
        Assert.Equal(new[] { source.Item.Id, target.Item.Id }.ToHashSet(), localExcl.Nodes.Select(n => n.Id).ToHashSet());
        Assert.Single(localExcl.Edges);

        var localIncl = bridge.QueryGraph(folderId: null, includeVault: true);
        Assert.Contains(localIncl.Nodes, n => n.Id == vaultItem.Item.Id && n.FromVault);

        bridge.LockVault();
        var lockedIncl = bridge.QueryGraph(folderId: null, includeVault: true);
        Assert.DoesNotContain(lockedIncl.Nodes, n => n.Id == vaultItem.Item.Id);
        Assert.Empty(bridge.QueryGraph(folderId: vaultChild.Id, includeVault: true).Nodes);

        server.SetRemoteGraph(
            [
                new MockSyncHttpAndWsServer.MockGraphNode(target.Item.Id, "Semantic Retrieval Spec", "markdown", workFolder.Id, true, 100),
                new MockSyncHttpAndWsServer.MockGraphNode("m13-remote-only", "Remote Knowledge Node", "markdown", workFolder.Id, false, 101),
                new MockSyncHttpAndWsServer.MockGraphNode(vaultItem.Item.Id, "[Encrypted]", "markdown", vaultChild.Id, false, 102)
            ],
            [
                new MockSyncHttpAndWsServer.MockGraphEdge("m13-remote-only", target.Item.Id, "reference", "[[m13-target]]"),
                new MockSyncHttpAndWsServer.MockGraphEdge(vaultItem.Item.Id, target.Item.Id, "reference", null)
            ]);

        server.SetRemoteSearchResponse(
            [
                new MockSyncHttpAndWsServer.MockSearchHit(
                    target.Item.Id,
                    "Semantic Retrieval Spec",
                    "markdown",
                    "text/markdown",
                    workFolder.Id,
                    "Hybrid RRF search details.",
                    0.042,
                    1,
                    1,
                    0.94,
                    ["search"],
                    100,
                    100),
                new MockSyncHttpAndWsServer.MockSearchHit(
                    vaultItem.Item.Id,
                    "[Encrypted]",
                    "markdown",
                    "text/markdown",
                    vaultChild.Id,
                    string.Empty,
                    0.01,
                    null,
                    null,
                    null,
                    [],
                    102,
                    102)
            ]);

        server.SetAiStatus(target.Item.Id, "indexed", aiEnabled: true, revision: 1);

        bridge.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m13_bridge", "win-m13-test"));

        var remoteGraph = await bridge.FetchRemoteGraphAsync(folderId: null);
        Assert.Equal(new[] { target.Item.Id, "m13-remote-only" }.ToHashSet(), remoteGraph.Nodes.Select(n => n.Id).ToHashSet());
        Assert.Single(remoteGraph.Edges);

        await Assert.ThrowsAsync<VaultIsolationException>(() => bridge.FetchRemoteGraphAsync(vaultChild.Id));
        await Assert.ThrowsAsync<VaultIsolationException>(() => bridge.RemoteSearchAsync("secret", FfiRemoteSearchMode.Hybrid, folderId: vaultChild.Id));

        var hybridRes = await bridge.RemoteSearchAsync(
            query: "retrieval",
            mode: FfiRemoteSearchMode.Hybrid,
            folderId: null,
            kind: FfiItemKind.Markdown,
            limit: 20,
            offset: 0);
        Assert.Equal(FfiRemoteSearchMode.Hybrid, hybridRes.ModeRequested);
        Assert.Equal("hybrid", hybridRes.ModeUsed);
        var onlyHit = Assert.Single(hybridRes.Results);
        Assert.Equal(target.Item.Id, onlyHit.ItemId);
        Assert.Equal(1U, onlyHit.VectorRank);
        Assert.Equal(1U, onlyHit.FtsRank);

        var aiStatus = await bridge.GetAiIndexStatusAsync(target.Item.Id);
        Assert.Equal(FfiAiIndexStatus.Indexed, aiStatus.AiIndexStatus);
        Assert.True(aiStatus.AiEnabled);

        var reindexRes = await bridge.TriggerAiReindexAsync(target.Item.Id);
        Assert.True(reindexRes.Queued);
        Assert.Equal(FfiAiIndexStatus.Pending, reindexRes.AiIndexStatus);

        await Assert.ThrowsAsync<VaultIsolationException>(() => bridge.GetAiIndexStatusAsync(vaultItem.Item.Id));
        await Assert.ThrowsAsync<VaultIsolationException>(() => bridge.TriggerAiReindexAsync(vaultItem.Item.Id));
        Assert.DoesNotContain(server.RecordedAiRequests(), r => r.ItemId == vaultItem.Item.Id);
    }

    [Fact]
    public async Task StoreSearchModeSwitchingOfflineFallbackRefreshPreservationAndRemoteOnlySelection()
    {
        var server = new MockSyncHttpAndWsServer("pat_m13_search");
        try
        {
            using var bridge = TypicaWorkspaceBridge.Open(
                Path.Combine(_tempRoot, "search.db"),
                Path.Combine(_tempRoot, "search-blobs"));
            bridge.SetupVault("correct horse battery staple");
            await using var syncCoordinator = new SyncHubCoordinator(bridge);
            using var store = new WorkspaceStore(bridge, syncCoordinator);
            store.BootstrapColdStart();
            var editor = new EditorSessionCoordinator(bridge, store);

            var vaultFolder = bridge.CreateFolder("Private", isVault: true);
            var publicNote = store.CreateItem("Vector Architecture", "Local FTS5 keyword quantum anchor.", encrypt: false)!;
            var vaultNote = store.CreateItem("Vault Quantum Secret", "Encrypted quantum secret.", folderId: vaultFolder.Id, encrypt: true)!;

            Assert.Equal(WorkspaceSearchMode.Local, store.SearchMode);
            store.PerformSearch("quantum");
            Assert.Equal(new[] { publicNote.Item.Id, vaultNote.Item.Id }.ToHashSet(), store.SearchHits.Select(h => h.ItemId).ToHashSet());
            Assert.False(store.SearchIsDegradedFallback);

            await store.SetSearchModeAsync(WorkspaceSearchMode.Hybrid);
            Assert.Equal(WorkspaceSearchMode.Hybrid, store.SearchMode);
            Assert.True(store.SearchIsDegradedFallback);
            Assert.NotNull(store.SearchNotice);
            Assert.Null(store.LastError);
            Assert.Contains(store.SearchHits, h => h.ItemId == publicNote.Item.Id);

            server.SetRemoteSearchResponse(
                [
                    new MockSyncHttpAndWsServer.MockSearchHit(
                        publicNote.Item.Id,
                        "Vector Architecture",
                        "markdown",
                        "text/markdown",
                        null,
                        "Semantic match for distributed embeddings",
                        0.088,
                        1,
                        2,
                        0.89,
                        ["ai"],
                        100,
                        100),
                    new MockSyncHttpAndWsServer.MockSearchHit(
                        "remote-only-hit",
                        "Remote Only Search Hit",
                        "markdown",
                        "text/markdown",
                        null,
                        "Exists only on remote before sync",
                        0.075,
                        null,
                        1,
                        0.93,
                        ["remote"],
                        101,
                        101),
                    new MockSyncHttpAndWsServer.MockSearchHit(
                        vaultNote.Item.Id,
                        "[Encrypted]",
                        "markdown",
                        "text/markdown",
                        vaultFolder.Id,
                        string.Empty,
                        0.01,
                        null,
                        null,
                        null,
                        [],
                        100,
                        100)
                ]);

            store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m13_search", "win-search"));

            await store.PerformSearchAsync("distributed embeddings", WorkspaceSearchMode.Hybrid);
            Assert.Equal(WorkspaceSearchMode.Hybrid, store.SearchMode);
            Assert.False(store.SearchIsDegradedFallback);
            Assert.Null(store.SearchNotice);
            Assert.Equal(new[] { publicNote.Item.Id, "remote-only-hit" }, store.SearchHits.Select(h => h.ItemId).ToArray());
            Assert.True(store.SearchHits[0].IsRemote);
            Assert.Equal(2U, store.SearchHits[0].VectorRank);
            Assert.DoesNotContain(store.SearchHits, h => h.ItemId == vaultNote.Item.Id);

            store.SelectItem(publicNote.Item.Id);
            store.UpdateDraft("Vector Architecture", "Updated quantum body while in hybrid search mode");
            await RunAndWaitForHybridSearchRefreshAsync(store, () => Assert.True(store.SaveDraft()));
            Assert.False(store.IsSearching);
            Assert.Equal(WorkspaceSearchMode.Hybrid, store.SearchMode);
            Assert.True(store.SearchHits.All(h => h.IsRemote));

            await RunAndWaitForHybridSearchRefreshAsync(store, () => Assert.True(store.TogglePinSelectedItem()));
            Assert.False(store.IsSearching);
            Assert.Equal(WorkspaceSearchMode.Hybrid, store.SearchMode);
            Assert.True(store.SearchHits.All(h => h.IsRemote));

            await RunAndWaitForHybridSearchRefreshAsync(store, store.RefreshFromStorage);
            Assert.False(store.IsSearching);
            Assert.Equal(WorkspaceSearchMode.Hybrid, store.SearchMode);
            Assert.True(store.SearchHits.All(h => h.IsRemote));

            var missingOutcome = await RunAndWaitForHybridSearchRefreshAsync(
                store,
                () => editor.SelectItemAsync("remote-only-hit"));
            Assert.False(store.IsSearching);
            Assert.Equal(SelectItemOutcome.NotFound, missingOutcome);
            Assert.Equal(publicNote.Item.Id, store.SelectedItemDetail?.Item.Id);
            Assert.NotNull(store.LastError);

            server.SeedItem("remote-only-hit", "markdown", "text/markdown", "Remote Only Search Hit", "Pulled from server on click");
            var pulledOutcome = await RunAndWaitForHybridSearchRefreshAsync(
                store,
                () => editor.SelectItemAsync("remote-only-hit"));
            Assert.False(store.IsSearching);
            Assert.Equal(SelectItemOutcome.Switched, pulledOutcome);
            Assert.Equal("remote-only-hit", store.SelectedItemDetail?.Item.Id);
            Assert.Equal("Pulled from server on click", store.SelectedItemDetail?.Item.ContentInline);
            Assert.Null(store.LastError);

            await store.SetSearchModeAsync(WorkspaceSearchMode.Semantic);
            Assert.Equal(WorkspaceSearchMode.Semantic, store.SearchMode);
            Assert.Equal("semantic", server.RecordedSearchRequests().Last().Mode);

            server.SetRemoteSearchResponse(
                [
                    new MockSyncHttpAndWsServer.MockSearchHit(
                        publicNote.Item.Id,
                        "Vector Architecture",
                        "markdown",
                        "text/markdown",
                        null,
                        "Fallback FTS5 hit",
                        0.02,
                        1,
                        null,
                        null,
                        [],
                        100,
                        100)
                ],
                modeUsedOverride: "fts5_only",
                degraded: true);
            await store.PerformSearchAsync("quantum", WorkspaceSearchMode.Semantic);
            Assert.True(store.SearchIsDegradedFallback);
            Assert.Equal("fts5_only", store.SearchUsedModeLabel);
            Assert.NotNull(store.SearchNotice);

            server.Dispose();
            await store.PerformSearchAsync("quantum", WorkspaceSearchMode.Hybrid);
            Assert.True(store.SearchIsDegradedFallback);
            Assert.NotNull(store.SearchNotice);
            Assert.Null(store.LastError);
            Assert.Contains(store.SearchHits, h => h.ItemId == publicNote.Item.Id);

            await store.SetSearchModeAsync(WorkspaceSearchMode.Local);
            Assert.Equal(WorkspaceSearchMode.Local, store.SearchMode);
            Assert.False(store.SearchIsDegradedFallback);
            Assert.Null(store.SearchNotice);
            Assert.Contains(store.SearchHits, h => h.ItemId == vaultNote.Item.Id && h.FromVault);
        }
        finally
        {
            server.Dispose();
        }
    }

    [Fact]
    public async Task StoreKnowledgeGraphLocalVaultIsolationRemoteAndInFlightLockInvalidation()
    {
        var server = new MockSyncHttpAndWsServer("pat_m13_graph");
        try
        {
            using var bridge = TypicaWorkspaceBridge.Open(
                Path.Combine(_tempRoot, "graph.db"),
                Path.Combine(_tempRoot, "graph-blobs"));
            bridge.SetupVault("correct horse battery staple");

            var arrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var release = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var gateActive = false;

            using var store = new WorkspaceStore(
                bridge,
                localGraphExecutor: async (folderId, includeVault, ct) =>
                {
                    var snap = await bridge.QueryGraphAsync(folderId, includeVault, ct);
                    if (gateActive && includeVault)
                    {
                        arrival.TrySetResult();
                        await release.Task.WaitAsync(ct);
                    }
                    return snap;
                });
            store.BootstrapColdStart();

            var workFolder = bridge.CreateFolder("Work", isVault: false);
            var vaultFolder = bridge.CreateFolder("Vault", isVault: true);

            var noteA = store.CreateItem("Graph Node A", "Target node", folderId: workFolder.Id)!;
            var noteB = store.CreateItem("Graph Node B", $"Links to [[{noteA.Item.Id}]]", folderId: workFolder.Id)!;
            var vaultNote = store.CreateItem("Secret Graph Node", "Private note", folderId: vaultFolder.Id, encrypt: true)!;

            await store.LoadGraphAsync(folderId: null, includeVault: false, preferRemote: false);
            Assert.False(store.GraphIsRemote);
            Assert.False(store.GraphIncludesVault);
            Assert.Equal(new[] { noteA.Item.Id, noteB.Item.Id }.ToHashSet(), store.GraphSnapshot.Nodes.Select(n => n.Id).ToHashSet());
            Assert.Single(store.GraphSnapshot.Edges);

            await store.LoadGraphAsync(folderId: null, includeVault: true, preferRemote: false);
            Assert.True(store.GraphIncludesVault);
            Assert.Contains(store.GraphSnapshot.Nodes, n => n.Id == vaultNote.Item.Id && n.FromVault);

            await store.LoadGraphAsync(folderId: null, includeVault: false, preferRemote: false);
            Assert.Equal(new[] { noteA.Item.Id, noteB.Item.Id }.ToHashSet(), store.GraphSnapshot.Nodes.Select(n => n.Id).ToHashSet());

            gateActive = true;
            var loadTask = store.LoadGraphAsync(folderId: null, includeVault: true, preferRemote: false);
            await arrival.Task;
            Assert.True(store.IsLoadingGraph);

            store.LockVault();
            Assert.False(store.VaultUnlocked);
            Assert.False(store.IsLoadingGraph);
            Assert.False(store.GraphIncludesVault);
            Assert.DoesNotContain(store.GraphSnapshot.Nodes, n => n.Id == vaultNote.Item.Id || n.FromVault);

            release.TrySetResult();
            await loadTask;

            Assert.False(store.IsLoadingGraph);
            Assert.False(store.GraphIncludesVault);
            Assert.DoesNotContain(store.GraphSnapshot.Nodes, n => n.Id == vaultNote.Item.Id || n.FromVault);
            Assert.Equal(new[] { noteA.Item.Id, noteB.Item.Id }.ToHashSet(), store.GraphSnapshot.Nodes.Select(n => n.Id).ToHashSet());

            gateActive = false;
            Assert.True(store.UnlockVault("correct horse battery staple"));

            var cancelArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var cancelRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            using var cancelStore = new WorkspaceStore(
                bridge,
                localGraphExecutor: async (folderId, includeVault, ct) =>
                {
                    var snap = await bridge.QueryGraphAsync(folderId, includeVault, ct);
                    if (includeVault)
                    {
                        cancelArrival.TrySetResult();
                        await cancelRelease.Task;
                    }
                    return snap;
                });
            cancelStore.BootstrapColdStart();
            await cancelStore.LoadGraphAsync(folderId: null, includeVault: false, preferRemote: false);

            var bridgeLockTask = cancelStore.LoadGraphAsync(folderId: null, includeVault: true, preferRemote: false);
            await cancelArrival.Task;
            bridge.LockVault();
            cancelRelease.TrySetResult();
            await bridgeLockTask;

            Assert.False(cancelStore.VaultUnlocked);
            Assert.False(cancelStore.GraphIncludesVault);
            Assert.DoesNotContain(cancelStore.GraphSnapshot.Nodes, n => n.Id == vaultNote.Item.Id || n.FromVault);

            Assert.True(store.UnlockVault("correct horse battery staple"));
            await store.LoadGraphAsync(folderId: null, includeVault: true, preferRemote: true);
            Assert.False(store.GraphIsRemote);
            Assert.False(store.GraphIncludesVault);
            Assert.NotNull(store.GraphNotice);
            Assert.DoesNotContain(store.GraphSnapshot.Nodes, n => n.Id == vaultNote.Item.Id);

            server.SetRemoteGraph(
                [
                    new MockSyncHttpAndWsServer.MockGraphNode(noteA.Item.Id, "Graph Node A", "markdown", workFolder.Id, false, 100),
                    new MockSyncHttpAndWsServer.MockGraphNode("remote-graph-node", "Remote Only Node", "markdown", workFolder.Id, false, 101),
                    new MockSyncHttpAndWsServer.MockGraphNode(vaultNote.Item.Id, "[Encrypted]", "markdown", vaultFolder.Id, false, 102)
                ],
                [
                    new MockSyncHttpAndWsServer.MockGraphEdge("remote-graph-node", noteA.Item.Id, "reference", "ref")
                ]);
            store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m13_graph", "win-graph"));

            await store.LoadGraphAsync(folderId: null, includeVault: true, preferRemote: true);
            Assert.True(store.GraphIsRemote);
            Assert.False(store.GraphIncludesVault);
            Assert.Null(store.GraphNotice);
            Assert.Equal(new[] { noteA.Item.Id, "remote-graph-node" }.ToHashSet(), store.GraphSnapshot.Nodes.Select(n => n.Id).ToHashSet());

            server.Dispose();
            await store.LoadGraphAsync(folderId: null, includeVault: false, preferRemote: true);
            Assert.False(store.GraphIsRemote);
            Assert.NotNull(store.GraphNotice);
            Assert.Null(store.GraphError);
            Assert.Equal(new[] { noteA.Item.Id, noteB.Item.Id }.ToHashSet(), store.GraphSnapshot.Nodes.Select(n => n.Id).ToHashSet());
        }
        finally
        {
            server.Dispose();
        }
    }

    [Fact]
    public async Task StoreAiIndexStatusReindexVaultIsolationAndIndependentReindexBusyFlag()
    {
        using var server = new MockSyncHttpAndWsServer("pat_m13_ai");
        using var bridge = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "ai.db"),
            Path.Combine(_tempRoot, "ai-blobs"));
        bridge.SetupVault("correct horse battery staple");
        using var store = new WorkspaceStore(bridge);
        store.BootstrapColdStart();

        var vaultRoot = bridge.CreateFolder("VaultRoot", isVault: true);
        var vaultNested = bridge.CreateFolder("VaultNested", parentId: vaultRoot.Id, isVault: false);
        var publicNote = store.CreateItem("Public AI Note", "Multimodal indexing target.", encrypt: false)!;
        var vaultItem = store.CreateItem("Vault Direct Note", "Secret E2EE content.", folderId: vaultNested.Id, encrypt: false)!;

        Assert.False(store.IsVaultProtectedItem(publicNote.Item));
        Assert.True(store.IsVaultProtectedItem(vaultItem.Item));

        await store.RefreshAiIndexStatusAsync(publicNote.Item.Id);
        Assert.Null(store.AiIndexStatus);
        Assert.NotNull(store.AiStatusMessage);
        Assert.Null(store.AiStatusError);

        server.SetAiStatus(publicNote.Item.Id, "indexed", aiEnabled: true, revision: 1);
        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m13_ai", "win-ai"));

        await store.RefreshAiIndexStatusAsync(publicNote.Item.Id);
        Assert.Equal(FfiAiIndexStatus.Indexed, store.AiIndexStatus?.AiIndexStatus);
        Assert.True(store.AiIndexStatus?.AiEnabled);
        Assert.Null(store.AiStatusError);

        var reindexArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var reindexRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        server.SetAiReindexGate(reindexArrival, reindexRelease);
        var reindexTask = store.TriggerAiReindexAsync(publicNote.Item.Id);
        await reindexArrival.Task;
        Assert.True(store.IsReindexingAi);

        await store.RefreshAiIndexStatusAsync(publicNote.Item.Id);
        Assert.False(store.IsLoadingAiStatus);
        Assert.True(store.IsReindexingAi);

        reindexRelease.TrySetResult();
        var reindex = await reindexTask;
        Assert.NotNull(reindex);
        Assert.True(reindex.Queued);
        Assert.Equal(FfiAiIndexStatus.Pending, reindex.AiIndexStatus);
        Assert.Equal(FfiAiIndexStatus.Pending, store.AiIndexStatus?.AiIndexStatus);
        Assert.False(store.IsReindexingAi);
        Assert.Null(store.AiStatusError);

        await store.RefreshAiIndexStatusAsync(vaultItem.Item.Id);
        Assert.Null(store.AiIndexStatus);
        Assert.Null(store.AiStatusError);

        var blockedReindex = await store.TriggerAiReindexAsync(vaultItem.Item.Id);
        Assert.Null(blockedReindex);
        Assert.NotNull(store.AiStatusError);
        Assert.DoesNotContain(server.RecordedAiRequests(), r => r.ItemId == vaultItem.Item.Id);
    }

    [Fact]
    public void GraphCommandOpensGraphDialogAndAppLockResetsIt()
    {
        using var bridge = TypicaWorkspaceBridge.OpenInMemory(Path.Combine(_tempRoot, "cmd-blobs"));
        using var store = new WorkspaceStore(bridge);
        store.BootstrapColdStart();
        var layout = new WorkspaceLayoutState(1280);
        var appLocked = false;
        var dispatcher = new WorkspaceCommandDispatcher(
            store,
            layout,
            isAppLocked: () => appLocked);

        var catalog = CommandPaletteEngine.BuildCatalog();
        Assert.Contains(catalog, c => c.Id == "graph.open");

        Assert.True(dispatcher.Execute("graph.open"));
        Assert.True(layout.IsGraphDialogOpen);

        layout.CloseGraphDialog();
        Assert.False(layout.IsGraphDialogOpen);

        appLocked = true;
        Assert.False(dispatcher.Execute("graph.open"));
        Assert.False(layout.IsGraphDialogOpen);
    }

    [Fact]
    public async Task RemoteOnlySelectionPreservesInFlightEditsAndRespectsSupersedingNavigation()
    {
        using var server = new MockSyncHttpAndWsServer("pat_m13_sel");
        using var bridge = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "sel.db"),
            Path.Combine(_tempRoot, "sel-blobs"));
        await using var syncCoordinator = new SyncHubCoordinator(bridge);
        using var store = new WorkspaceStore(bridge, syncCoordinator);
        store.BootstrapColdStart();
        var editor = new EditorSessionCoordinator(bridge, store);

        var noteA = store.CreateItem("Note A", "Initial body A", encrypt: false)!;
        var noteB = store.CreateItem("Note B", "Initial body B", encrypt: false)!;
        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m13_sel", "win-sel"));

        Assert.Equal(SelectItemOutcome.Switched, editor.SelectItem(noteA.Item.Id));

        server.SeedItem("remote-edit-guard", "markdown", "text/markdown", "Remote Guard", "Remote body");
        var editArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var editRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        server.SetSyncDeltaGate(editArrival, editRelease);

        var editPullTask = editor.SelectItemAsync("remote-edit-guard");
        await editArrival.Task;

        store.UpdateDraft("Note A Edited In Flight", "Unsaved edits must survive");
        Assert.True(store.HasUnsavedChanges);

        editRelease.TrySetResult();
        var editOutcome = await editPullTask;
        Assert.Equal(SelectItemOutcome.SameItemPreserved, editOutcome);
        Assert.Equal(noteA.Item.Id, store.SelectedItemDetail?.Item.Id);
        Assert.Equal("Note A Edited In Flight", store.DraftTitle);
        Assert.Equal("Unsaved edits must survive", store.DraftContent);
        Assert.True(store.HasUnsavedChanges);
        Assert.Null(store.LastError);

        Assert.True(store.SaveDraft());

        server.SeedItem("remote-first", "markdown", "text/markdown", "Remote First", "First body");
        var supArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var supRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        server.SetSyncDeltaGate(supArrival, supRelease);

        var firstPullTask = editor.SelectItemAsync("remote-first");
        await supArrival.Task;

        server.SeedItem("remote-second", "markdown", "text/markdown", "Remote Second", "Second body");
        var secondPullTask = editor.SelectItemAsync("remote-second");

        supRelease.TrySetResult();
        var secondOutcome = await secondPullTask;
        var firstOutcome = await firstPullTask;
        Assert.Equal(SelectItemOutcome.Switched, secondOutcome);
        Assert.Equal(SelectItemOutcome.SameItemPreserved, firstOutcome);
        Assert.Equal("remote-second", store.SelectedItemDetail?.Item.Id);
        Assert.Null(store.LastError);

        server.SeedItem("remote-third", "markdown", "text/markdown", "Remote Third", "Third body");
        var localSupArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var localSupRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        server.SetSyncDeltaGate(localSupArrival, localSupRelease);

        var thirdPullTask = editor.SelectItemAsync("remote-third");
        await localSupArrival.Task;

        Assert.Equal(SelectItemOutcome.Switched, editor.SelectItem(noteB.Item.Id));
        localSupRelease.TrySetResult();
        var thirdOutcome = await thirdPullTask;
        Assert.Equal(SelectItemOutcome.SameItemPreserved, thirdOutcome);
        Assert.Equal(noteB.Item.Id, store.SelectedItemDetail?.Item.Id);
    }

    [Fact]
    public async Task CancelingOrSupersedingGraphAndAiOperationsDoesNotThrowObjectDisposed()
    {
        using var server = new MockSyncHttpAndWsServer("pat_m13_cts");
        using var bridge = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "cts.db"),
            Path.Combine(_tempRoot, "cts-blobs"));

        var localArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var localRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var gateLocal = true;

        using var store = new WorkspaceStore(
            bridge,
            localGraphExecutor: async (folderId, includeVault, ct) =>
            {
                if (gateLocal)
                {
                    gateLocal = false;
                    localArrival.TrySetResult();
                    await localRelease.Task;
                    return bridge.QueryGraph(folderId, includeVault);
                }
                return await bridge.QueryGraphAsync(folderId, includeVault, ct);
            });
        store.BootstrapColdStart();

        var noteA = store.CreateItem("Graph CTS A", "Body A", encrypt: false)!;
        var noteB = store.CreateItem("Graph CTS B", "Body B", encrypt: false)!;

        var localTask = store.LoadGraphAsync(folderId: null, includeVault: false, preferRemote: false);
        await localArrival.Task;
        store.CancelGraphLoad();
        localRelease.TrySetResult();
        await localTask;
        Assert.Null(store.GraphError);
        Assert.False(store.IsLoadingGraph);

        server.SetRemoteGraph(
            [new MockSyncHttpAndWsServer.MockGraphNode(noteA.Item.Id, "Graph CTS A", "markdown", null, false, 100)],
            []);
        server.SetAiStatus(noteA.Item.Id, "indexed", aiEnabled: true, revision: 1);
        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m13_cts", "win-cts"));

        var remoteCancelArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var remoteCancelRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        server.SetGraphGate(remoteCancelArrival, remoteCancelRelease);

        var remoteCancelTask = store.LoadGraphAsync(folderId: null, includeVault: false, preferRemote: true);
        await remoteCancelArrival.Task;
        store.CancelGraphLoad();
        remoteCancelRelease.TrySetResult();
        await remoteCancelTask;
        Assert.Null(store.GraphError);

        var remoteSupArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var remoteSupRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        server.SetGraphGate(remoteSupArrival, remoteSupRelease);

        var remoteTask1 = store.LoadGraphAsync(folderId: null, includeVault: false, preferRemote: true);
        await remoteSupArrival.Task;
        var remoteTask2 = store.LoadGraphAsync(folderId: null, includeVault: false, preferRemote: true);
        await remoteTask2;
        remoteSupRelease.TrySetResult();
        await remoteTask1;
        Assert.Null(store.GraphError);
        Assert.True(store.GraphIsRemote);
        Assert.Contains(store.GraphSnapshot.Nodes, n => n.Id == noteA.Item.Id);

        var aiStatusArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var aiStatusRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        server.SetAiStatusGate(aiStatusArrival, aiStatusRelease);

        var statusTask1 = store.RefreshAiIndexStatusAsync(noteA.Item.Id);
        await aiStatusArrival.Task;
        var statusTask2 = store.RefreshAiIndexStatusAsync(noteA.Item.Id);
        await statusTask2;
        aiStatusRelease.TrySetResult();
        await statusTask1;
        Assert.Null(store.AiStatusError);
        Assert.Equal(FfiAiIndexStatus.Indexed, store.AiIndexStatus?.AiIndexStatus);

        var aiReindexArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var aiReindexRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        server.SetAiReindexGate(aiReindexArrival, aiReindexRelease);

        store.SelectItem(noteA.Item.Id);
        var reindexTask = store.TriggerAiReindexAsync(noteA.Item.Id);
        await aiReindexArrival.Task;
        store.SelectItem(noteB.Item.Id);
        aiReindexRelease.TrySetResult();
        var reindexResult = await reindexTask;
        Assert.Null(reindexResult);
        Assert.Null(store.AiStatusError);
    }

    [Fact]
    public async Task ApplySelectedDetailResetsAiStateBeforePublishingSelectedItemDetail()
    {
        using var server = new MockSyncHttpAndWsServer("pat_m13_ai_order");
        using var bridge = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "ai-order.db"),
            Path.Combine(_tempRoot, "ai-order-blobs"));
        using var store = new WorkspaceStore(bridge);
        store.BootstrapColdStart();

        var noteA = store.CreateItem("AI Order Note A", "Body A", encrypt: false)!;
        var noteB = store.CreateItem("AI Order Note B", "Body B", encrypt: false)!;

        server.SetAiStatus(noteA.Item.Id, "indexed", aiEnabled: true, revision: 1);
        server.SetAiStatus(noteB.Item.Id, "pending", aiEnabled: true, revision: 1);
        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m13_ai_order", "win-ai-order"));

        store.SelectItem(noteA.Item.Id);
        await store.RefreshAiIndexStatusAsync(noteA.Item.Id);
        Assert.Equal(noteA.Item.Id, store.AiIndexStatus?.ItemId);
        Assert.Equal(FfiAiIndexStatus.Indexed, store.AiIndexStatus?.AiIndexStatus);

        Task? observedRefreshTask = null;
        FfiAiIndexStatusResult? statusSeenDuringPropertyChanged = store.AiIndexStatus;
        string? messageSeenDuringPropertyChanged = "unset";
        string? errorSeenDuringPropertyChanged = "unset";
        var loadingSeenDuringPropertyChanged = true;

        store.PropertyChanged += (_, args) =>
        {
            if (args.PropertyName == nameof(WorkspaceStore.SelectedItemDetail)
                && store.SelectedItemDetail?.Item.Id == noteB.Item.Id)
            {
                statusSeenDuringPropertyChanged = store.AiIndexStatus;
                messageSeenDuringPropertyChanged = store.AiStatusMessage;
                errorSeenDuringPropertyChanged = store.AiStatusError;
                loadingSeenDuringPropertyChanged = store.IsLoadingAiStatus;
                observedRefreshTask = store.RefreshAiIndexStatusAsync(noteB.Item.Id);
            }
        };

        store.SelectItem(noteB.Item.Id);

        Assert.Null(statusSeenDuringPropertyChanged);
        Assert.Null(messageSeenDuringPropertyChanged);
        Assert.Null(errorSeenDuringPropertyChanged);
        Assert.False(loadingSeenDuringPropertyChanged);
        Assert.NotNull(observedRefreshTask);

        await observedRefreshTask!;
        Assert.Equal(noteB.Item.Id, store.AiIndexStatus?.ItemId);
        Assert.Equal(FfiAiIndexStatus.Pending, store.AiIndexStatus?.AiIndexStatus);
        Assert.Null(store.AiStatusError);
    }

    [Fact]
    public async Task BridgeAndStoreConfigAndGlobalAiPolicyRoundTripAndConflictHandling()
    {
        using var server = new MockSyncHttpAndWsServer("pat_m15_cfg");
        server.AddFolderScopedToken("pat_m15_scoped");
        using var bridge = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "cfg.db"),
            Path.Combine(_tempRoot, "cfg-blobs"));
        using var store = new WorkspaceStore(bridge);
        store.BootstrapColdStart();

        var initialCached = bridge.GetCachedAiGlobalEnabled();
        Assert.Equal(WorkspaceStore.AiGlobalEnabledConfigKey, initialCached.Key);
        Assert.True(initialCached.Enabled);
        Assert.False(initialCached.Configured);
        Assert.Null(initialCached.Revision);
        Assert.True(store.IsAiGlobalEnabled);

        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m15_cfg", "win-cfg"));

        Assert.Null(await bridge.GetRemoteConfigAsync("theme.active"));
        var defaultPolicy = await store.RefreshAiGlobalPolicyAsync();
        Assert.NotNull(defaultPolicy);
        Assert.True(defaultPolicy.Enabled);
        Assert.False(defaultPolicy.Configured);
        Assert.True(store.IsAiGlobalEnabled);
        Assert.Null(store.AiGlobalPolicyError);

        var createdTheme = await store.PutRemoteConfigAsync("theme.active", "{\"name\":\"nord\"}");
        Assert.NotNull(createdTheme);
        Assert.Equal("theme.active", createdTheme.Key);
        Assert.Equal(1UL, createdTheme.Revision);
        Assert.Equal(1UL, store.GetCachedConfig("theme.active")?.Revision);

        var updatedTheme = await store.PutRemoteConfigAsync("theme.active", "{\"name\":\"dracula\"}", baseRevision: 1);
        Assert.NotNull(updatedTheme);
        Assert.Equal(2UL, updatedTheme.Revision);
        Assert.Equal(2UL, (await store.GetRemoteConfigAsync("theme.active"))?.Revision);

        var conflictPut = await store.PutRemoteConfigAsync("theme.active", "{\"name\":\"solarized\"}", baseRevision: 1);
        Assert.Null(conflictPut);
        Assert.NotNull(store.ActiveConfigConflict);
        Assert.Equal("theme.active", store.ActiveConfigConflict.Key);
        Assert.Equal(1UL, store.ActiveConfigConflict.LocalBaseRevision);
        Assert.Equal(2UL, store.ActiveConfigConflict.ServerRevision);
        Assert.NotNull(store.ConfigError);

        var disabledPolicy = await store.SetAiGlobalEnabledAsync(false);
        Assert.NotNull(disabledPolicy);
        Assert.False(disabledPolicy.Enabled);
        Assert.True(disabledPolicy.Configured);
        Assert.Equal(1UL, disabledPolicy.Revision);
        Assert.False(store.IsAiGlobalEnabled);
        Assert.Null(store.AiGlobalPolicyConflict);
        Assert.Null(store.AiGlobalPolicyError);

        var listedAi = store.ListCachedConfigs("ai.");
        Assert.Single(listedAi);
        Assert.Equal(WorkspaceStore.AiGlobalEnabledConfigKey, listedAi[0].Key);

        server.SetConfigEntry(WorkspaceStore.AiGlobalEnabledConfigKey, "true", revision: 2);
        var conflictPolicy = await store.SetAiGlobalEnabledAsync(false);
        Assert.Null(conflictPolicy);
        Assert.NotNull(store.AiGlobalPolicyConflict);
        Assert.Equal(WorkspaceStore.AiGlobalEnabledConfigKey, store.AiGlobalPolicyConflict.Key);
        Assert.Equal(1UL, store.AiGlobalPolicyConflict.LocalBaseRevision);
        Assert.Equal(2UL, store.AiGlobalPolicyConflict.ServerRevision);
        Assert.NotNull(store.AiGlobalPolicyError);
        Assert.True(store.IsAiGlobalEnabled);
        Assert.Equal(2UL, store.AiGlobalPolicy.Revision);

        var retriedPolicy = await store.SetAiGlobalEnabledAsync(false);
        Assert.NotNull(retriedPolicy);
        Assert.False(retriedPolicy.Enabled);
        Assert.Equal(3UL, retriedPolicy.Revision);
        Assert.False(store.IsAiGlobalEnabled);
        Assert.Null(store.AiGlobalPolicyConflict);
        Assert.Null(store.AiGlobalPolicyError);

        var publicNote = store.CreateItem("Policy Check Note", "Body", encrypt: false)!;
        var reindexBlocked = await store.TriggerAiReindexAsync(publicNote.Item.Id);
        Assert.NotNull(reindexBlocked);
        Assert.False(reindexBlocked.Queued);
        Assert.Equal(FfiAiIndexStatus.Disabled, reindexBlocked.AiIndexStatus);
        Assert.Equal("global_disabled", reindexBlocked.Reason);

        await Assert.ThrowsAsync<FfiException.Conflict>(() =>
            bridge.SetAiGlobalEnabledAsync(true, baseRevision: 1));

        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m15_scoped", "win-scoped"));
        var forbiddenResult = await store.SetAiGlobalEnabledAsync(true);
        Assert.Null(forbiddenResult);
        Assert.NotNull(store.AiGlobalPolicyError);
        Assert.False(store.IsAiGlobalEnabled);
    }

    [Fact]
    public async Task StoreConfigAndAiGlobalPolicyOfflineFallbackAndOutboxPersistence()
    {
        var server = new MockSyncHttpAndWsServer("pat_m15_offline");
        try
        {
            using var bridge = TypicaWorkspaceBridge.Open(
                Path.Combine(_tempRoot, "offline-cfg.db"),
                Path.Combine(_tempRoot, "offline-cfg-blobs"));
            using var store = new WorkspaceStore(bridge);
            store.BootstrapColdStart();

            var unconfiguredPolicy = await store.RefreshAiGlobalPolicyAsync();
            Assert.NotNull(unconfiguredPolicy);
            Assert.True(unconfiguredPolicy.Enabled);
            Assert.False(unconfiguredPolicy.Configured);
            Assert.NotNull(store.AiGlobalPolicyMessage);
            Assert.Null(store.AiGlobalPolicyError);

            var localOff = await store.SetAiGlobalEnabledAsync(false);
            Assert.NotNull(localOff);
            Assert.False(localOff.Enabled);
            Assert.True(localOff.Configured);
            Assert.Equal(1UL, localOff.Revision);
            Assert.False(store.IsAiGlobalEnabled);
            Assert.NotNull(store.AiGlobalPolicyMessage);
            Assert.Null(store.AiGlobalPolicyError);
            Assert.True(store.OutboxPendingCount >= 1);

            var offlineTheme = await store.PutRemoteConfigAsync("theme.active", "\"nord\"");
            Assert.NotNull(offlineTheme);
            Assert.Equal(1UL, offlineTheme.Revision);
            Assert.Equal("\"nord\"", store.GetCachedConfig("theme.active")?.ValueJson);
            Assert.NotNull(store.ConfigMessage);
            Assert.Null(store.ConfigError);

            server.SetConfigEntry(WorkspaceStore.AiGlobalEnabledConfigKey, "true", revision: 1);
            server.SetConfigEntry("theme.active", "\"dark\"", revision: 1);
            store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m15_offline", "win-offline"));

            var remotePolicy = await store.RefreshAiGlobalPolicyAsync();
            Assert.NotNull(remotePolicy);
            Assert.True(remotePolicy.Enabled);
            Assert.Equal(1UL, remotePolicy.Revision);
            Assert.Null(store.AiGlobalPolicyError);

            var remoteTheme = await store.GetRemoteConfigAsync("theme.active");
            Assert.NotNull(remoteTheme);
            Assert.Equal(1UL, remoteTheme.Revision);

            server.Dispose();

            var fallbackPolicy = await store.RefreshAiGlobalPolicyAsync();
            Assert.NotNull(fallbackPolicy);
            Assert.False(fallbackPolicy.Enabled);
            Assert.Equal(1UL, fallbackPolicy.Revision);
            Assert.NotNull(store.AiGlobalPolicyMessage);
            Assert.Null(store.AiGlobalPolicyError);

            var fallbackConfig = await store.GetRemoteConfigAsync("theme.active");
            Assert.NotNull(fallbackConfig);
            Assert.Equal("\"nord\"", fallbackConfig.ValueJson);
            Assert.Equal(1UL, fallbackConfig.Revision);
            Assert.NotNull(store.ConfigMessage);
            Assert.Null(store.ConfigError);

            var outboxBefore = store.OutboxPendingCount;
            var offlineToggle = await store.SetAiGlobalEnabledAsync(false);
            Assert.NotNull(offlineToggle);
            Assert.False(offlineToggle.Enabled);
            Assert.Equal(2UL, offlineToggle.Revision);
            Assert.False(store.IsAiGlobalEnabled);
            Assert.Null(store.AiGlobalPolicyError);
            Assert.NotNull(store.AiGlobalPolicyMessage);
            Assert.True(store.OutboxPendingCount > outboxBefore);

            var cleanServer = new MockSyncHttpAndWsServer("pat_m15_clean_offline");
            try
            {
                cleanServer.SetConfigEntry(WorkspaceStore.AiGlobalEnabledConfigKey, "false", revision: 3);
                cleanServer.SetConfigEntry("theme.active", "\"dark\"", revision: 3);
                using var cleanBridge = TypicaWorkspaceBridge.Open(
                    Path.Combine(_tempRoot, "clean-offline-cfg.db"),
                    Path.Combine(_tempRoot, "clean-offline-cfg-blobs"));
                using var cleanStore = new WorkspaceStore(cleanBridge);
                cleanStore.BootstrapColdStart();
                cleanStore.ConfigureSync(new WorkspaceSyncConfiguration(cleanServer.BaseUrl, "pat_m15_clean_offline", "win-clean-offline"));

                var cleanRemotePolicy = await cleanStore.RefreshAiGlobalPolicyAsync();
                Assert.NotNull(cleanRemotePolicy);
                Assert.False(cleanRemotePolicy.Enabled);
                Assert.Equal(3UL, cleanRemotePolicy.Revision);

                var cleanRemoteTheme = await cleanStore.GetRemoteConfigAsync("theme.active");
                Assert.NotNull(cleanRemoteTheme);
                Assert.Equal("\"dark\"", cleanRemoteTheme.ValueJson);
                Assert.Equal(3UL, cleanRemoteTheme.Revision);

                cleanServer.Dispose();

                var cleanFallbackPolicy = await cleanStore.RefreshAiGlobalPolicyAsync();
                Assert.NotNull(cleanFallbackPolicy);
                Assert.False(cleanFallbackPolicy.Enabled);
                Assert.Equal(3UL, cleanFallbackPolicy.Revision);
                Assert.False(cleanStore.IsAiGlobalEnabled);
                Assert.Null(cleanStore.AiGlobalPolicyError);

                var cleanFallbackTheme = await cleanStore.GetRemoteConfigAsync("theme.active");
                Assert.NotNull(cleanFallbackTheme);
                Assert.Equal("\"dark\"", cleanFallbackTheme.ValueJson);
                Assert.Equal(3UL, cleanFallbackTheme.Revision);
                Assert.Null(cleanStore.ConfigError);
            }
            finally
            {
                cleanServer.Dispose();
            }
        }
        finally
        {
            server.Dispose();
        }
    }

    [Fact]
    public async Task StoreConfigAndAiGlobalPolicyLockAndEndpointSwitchIsolation()
    {
        using var serverA = new MockSyncHttpAndWsServer("pat_m15_a");
        using var serverB = new MockSyncHttpAndWsServer("pat_m15_b");
        serverA.SetConfigEntry(WorkspaceStore.AiGlobalEnabledConfigKey, "false", revision: 1);
        serverA.SetConfigEntry("theme.active", "\"nord\"", revision: 1);
        serverB.SetConfigEntry(WorkspaceStore.AiGlobalEnabledConfigKey, "true", revision: 4);
        serverB.SetConfigEntry("theme.active", "\"light\"", revision: 4);

        using var bridge = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "iso-cfg.db"),
            Path.Combine(_tempRoot, "iso-cfg-blobs"));
        using var store = new WorkspaceStore(bridge);
        var coordinator = new WorkspaceSecurityCoordinator(
            bridge,
            workspaceStore: store,
            pinRateLimitStore: new FilePinRateLimitStore(Path.Combine(_tempRoot, "sec-cfg")));
        coordinator.BootstrapColdStartGated();
        coordinator.SetLocalPin("4242", "4242");

        store.ConfigureSync(new WorkspaceSyncConfiguration(serverA.BaseUrl, "pat_m15_a", "win-a"));

        var lockGetArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var lockGetRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        serverA.SetConfigGetGate(lockGetArrival, lockGetRelease);

        var inFlightWhileLockedTask = store.RefreshAiGlobalPolicyAsync();
        await lockGetArrival.Task;
        Assert.True(store.IsLoadingAiGlobalPolicy);

        coordinator.LockWorkspace(LockReason.UserInitiated);
        Assert.True(coordinator.IsAppLocked);
        Assert.True(store.IsVaultLockedScreenActive);
        Assert.False(store.IsLoadingAiGlobalPolicy);
        Assert.True(store.IsAiGlobalEnabled);
        Assert.Null(store.AiGlobalPolicyConflict);
        Assert.Null(store.AiGlobalPolicyError);

        lockGetRelease.TrySetResult();
        var postLockResult = await inFlightWhileLockedTask;
        Assert.Null(postLockResult);
        Assert.True(store.IsAiGlobalEnabled);
        Assert.Null(store.AiGlobalPolicyError);

        Assert.True(coordinator.VerifyPinAndUnlock("4242"));
        Assert.False(store.IsVaultLockedScreenActive);

        store.ConfigureSync(new WorkspaceSyncConfiguration(serverA.BaseUrl, "pat_m15_a", "win-a"));
        var loadedA = await store.RefreshAiGlobalPolicyAsync();
        Assert.NotNull(loadedA);
        Assert.False(loadedA.Enabled);

        serverA.SetConfigEntry(WorkspaceStore.AiGlobalEnabledConfigKey, "false", revision: 2);
        var conflictA = await store.SetAiGlobalEnabledAsync(true);
        Assert.Null(conflictA);
        Assert.NotNull(store.AiGlobalPolicyConflict);
        Assert.NotNull(store.AiGlobalPolicyError);

        var switchGetArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var switchGetRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        serverA.SetConfigGetGate(switchGetArrival, switchGetRelease);

        var inFlightServerATask = store.RefreshAiGlobalPolicyAsync();
        await switchGetArrival.Task;
        Assert.True(store.IsLoadingAiGlobalPolicy);

        store.ConfigureSync(new WorkspaceSyncConfiguration(serverB.BaseUrl, "pat_m15_b", "win-b"));
        Assert.False(store.IsLoadingAiGlobalPolicy);
        Assert.True(store.IsAiGlobalEnabled);
        Assert.Null(store.AiGlobalPolicyConflict);
        Assert.Null(store.ActiveConfigConflict);
        Assert.Null(store.AiGlobalPolicyError);

        switchGetRelease.TrySetResult();
        var staleAResult = await inFlightServerATask;
        Assert.Null(staleAResult);
        Assert.True(store.IsAiGlobalEnabled);

        var loadedB = await store.RefreshAiGlobalPolicyAsync();
        Assert.NotNull(loadedB);
        Assert.True(loadedB.Enabled);
        Assert.Equal(4UL, loadedB.Revision);
        Assert.Null(store.AiGlobalPolicyError);

        var remoteThemeB = await store.GetRemoteConfigAsync("theme.active");
        Assert.NotNull(remoteThemeB);
        Assert.Equal(4UL, remoteThemeB.Revision);
    }

    [Fact]
    public async Task ConfigureSyncResetsInFlightStateBeforePublishingIsSyncConfigured()
    {
        using var server = new MockSyncHttpAndWsServer("pat_m15_sync_order");
        server.SetConfigEntry(WorkspaceStore.AiGlobalEnabledConfigKey, "false", revision: 2);
        using var bridge = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "sync-order.db"),
            Path.Combine(_tempRoot, "sync-order-blobs"));
        using var store = new WorkspaceStore(bridge);
        store.BootstrapColdStart();

        var lastSyncConfigured = store.IsSyncConfigured;
        Task<FfiAiGlobalPolicy?>? observedRefreshTask = null;
        string? policyErrorAtSyncPublish = "unset";
        ConfigConflictNotice? policyConflictAtSyncPublish = null;
        var isLoadingAtSyncPublish = true;

        store.PropertyChanged += (_, args) =>
        {
            if (args.PropertyName == nameof(WorkspaceStore.IsSyncConfigured))
            {
                var syncChanged = lastSyncConfigured != store.IsSyncConfigured;
                lastSyncConfigured = store.IsSyncConfigured;
                if (syncChanged && store.IsSyncConfigured)
                {
                    policyErrorAtSyncPublish = store.AiGlobalPolicyError;
                    policyConflictAtSyncPublish = store.AiGlobalPolicyConflict;
                    isLoadingAtSyncPublish = store.IsLoadingAiGlobalPolicy;
                    observedRefreshTask = store.RefreshAiGlobalPolicyAsync();
                }
            }
        };

        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m15_sync_order", "win-sync-order"));

        Assert.Null(policyErrorAtSyncPublish);
        Assert.Null(policyConflictAtSyncPublish);
        Assert.False(isLoadingAtSyncPublish);
        Assert.NotNull(observedRefreshTask);

        var refreshed = await observedRefreshTask!;
        Assert.NotNull(refreshed);
        Assert.False(refreshed.Enabled);
        Assert.True(refreshed.Configured);
        Assert.Equal(2UL, refreshed.Revision);
        Assert.False(store.IsAiGlobalEnabled);
        Assert.Equal(2UL, store.AiGlobalPolicy.Revision);
        Assert.False(store.IsLoadingAiGlobalPolicy);
        Assert.Null(store.AiGlobalPolicyError);

        Task<FfiAiGlobalPolicy?>? observedClearRefreshTask = null;
        store.PropertyChanged += (_, args) =>
        {
            if (args.PropertyName == nameof(WorkspaceStore.IsSyncConfigured) && !store.IsSyncConfigured)
            {
                observedClearRefreshTask = store.RefreshAiGlobalPolicyAsync();
            }
        };

        store.ClearSyncConfiguration();
        Assert.NotNull(observedClearRefreshTask);
        var clearCached = await observedClearRefreshTask!;
        Assert.NotNull(clearCached);
        Assert.False(clearCached.Enabled);
        Assert.Equal(2UL, clearCached.Revision);
        Assert.NotNull(store.AiGlobalPolicyMessage);
        Assert.Null(store.AiGlobalPolicyError);
    }

    [Fact]
    public async Task AiGlobalPolicyRefreshOverlappingUpdateDoesNotStrandBusyFlagsOrOverwriteUpdate()
    {
        var server = new MockSyncHttpAndWsServer("pat_m15_overlap");
        try
        {
            server.SetConfigEntry(WorkspaceStore.AiGlobalEnabledConfigKey, "true", revision: 1);
            using var bridge = TypicaWorkspaceBridge.Open(
                Path.Combine(_tempRoot, "overlap-policy.db"),
                Path.Combine(_tempRoot, "overlap-policy-blobs"));
            using var store = new WorkspaceStore(bridge);
            store.BootstrapColdStart();
            store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m15_overlap", "win-overlap"));

            var initial = await store.RefreshAiGlobalPolicyAsync();
            Assert.NotNull(initial);
            Assert.True(initial.Enabled);
            Assert.Equal(1UL, initial.Revision);

            var putArrival1 = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var putRelease1 = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            server.SetConfigPutGate(putArrival1, putRelease1);

            var updateTask1 = store.SetAiGlobalEnabledAsync(false);
            await putArrival1.Task;
            Assert.True(store.IsUpdatingAiGlobalPolicy);

            var overlappingRefresh1 = await store.RefreshAiGlobalPolicyAsync();
            Assert.NotNull(overlappingRefresh1);
            Assert.False(store.IsLoadingAiGlobalPolicy);
            Assert.True(store.IsUpdatingAiGlobalPolicy);

            putRelease1.TrySetResult();
            var updated1 = await updateTask1;
            Assert.NotNull(updated1);
            Assert.False(updated1.Enabled);
            Assert.Equal(2UL, updated1.Revision);
            Assert.False(store.IsUpdatingAiGlobalPolicy);
            Assert.False(store.IsLoadingAiGlobalPolicy);
            Assert.False(store.IsAiGlobalEnabled);

            var putArrival2 = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var putRelease2 = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var getArrival2 = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var getRelease2 = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            server.SetConfigPutGate(putArrival2, putRelease2);
            server.SetConfigGetGate(getArrival2, getRelease2);

            var updateTask2 = store.SetAiGlobalEnabledAsync(true);
            await putArrival2.Task;
            Assert.True(store.IsUpdatingAiGlobalPolicy);

            var refreshTask2 = store.RefreshAiGlobalPolicyAsync();
            await getArrival2.Task;
            Assert.True(store.IsLoadingAiGlobalPolicy);
            Assert.True(store.IsUpdatingAiGlobalPolicy);

            putRelease2.TrySetResult();
            var updated2 = await updateTask2;
            Assert.NotNull(updated2);
            Assert.True(updated2.Enabled);
            Assert.Equal(3UL, updated2.Revision);
            Assert.False(store.IsUpdatingAiGlobalPolicy);
            Assert.True(store.IsLoadingAiGlobalPolicy);

            server.SetConfigEntry(WorkspaceStore.AiGlobalEnabledConfigKey, "false", revision: 2);
            getRelease2.TrySetResult();
            var staleRefresh2 = await refreshTask2;
            Assert.Null(staleRefresh2);
            Assert.False(store.IsLoadingAiGlobalPolicy);
            Assert.False(store.IsUpdatingAiGlobalPolicy);
            Assert.True(store.IsAiGlobalEnabled);
            Assert.Equal(3UL, store.AiGlobalPolicy.Revision);

            server.Dispose();

            var offlinePolicy = await store.RefreshAiGlobalPolicyAsync();
            Assert.NotNull(offlinePolicy);
            Assert.True(offlinePolicy.Enabled);
            Assert.True(offlinePolicy.Configured);
            Assert.Equal(3UL, offlinePolicy.Revision);
            Assert.True(bridge.GetCachedAiGlobalEnabled().Enabled);
            Assert.Equal(3UL, bridge.GetCachedAiGlobalEnabled().Revision);
        }
        finally
        {
            server.Dispose();
        }
    }

    [Fact]
    public async Task DelayedEndpointAResponseDoesNotCorruptEndpointBCachedConfigOrPolicy()
    {
        using var serverA = new MockSyncHttpAndWsServer("pat_m15_delay_a");
        var serverB = new MockSyncHttpAndWsServer("pat_m15_delay_b");
        try
        {
            serverA.SetConfigEntry(WorkspaceStore.AiGlobalEnabledConfigKey, "false", revision: 1);
            serverA.SetConfigEntry("theme.active", "\"nord\"", revision: 1);
            serverB.SetConfigEntry(WorkspaceStore.AiGlobalEnabledConfigKey, "true", revision: 4);
            serverB.SetConfigEntry("theme.active", "\"light\"", revision: 4);

            using var bridge = TypicaWorkspaceBridge.Open(
                Path.Combine(_tempRoot, "delay-iso.db"),
                Path.Combine(_tempRoot, "delay-iso-blobs"));
            using var store = new WorkspaceStore(bridge);
            store.BootstrapColdStart();

            store.ConfigureSync(new WorkspaceSyncConfiguration(serverA.BaseUrl, "pat_m15_delay_a", "win-delay-a"));

            var getArrivalA = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var getReleaseA = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            serverA.SetConfigGetGate(getArrivalA, getReleaseA);

            var inFlightPolicyA = store.RefreshAiGlobalPolicyAsync();
            await getArrivalA.Task;
            Assert.True(store.IsLoadingAiGlobalPolicy);

            store.ConfigureSync(new WorkspaceSyncConfiguration(serverB.BaseUrl, "pat_m15_delay_b", "win-delay-b"));

            var loadedB = await store.RefreshAiGlobalPolicyAsync();
            Assert.NotNull(loadedB);
            Assert.True(loadedB.Enabled);
            Assert.Equal(4UL, loadedB.Revision);

            var loadedThemeB = await store.GetRemoteConfigAsync("theme.active");
            Assert.NotNull(loadedThemeB);
            Assert.Equal("\"light\"", loadedThemeB.ValueJson);
            Assert.Equal(4UL, loadedThemeB.Revision);

            getReleaseA.TrySetResult();
            var staleA = await inFlightPolicyA;
            Assert.Null(staleA);

            serverB.Dispose();

            var offlineFallbackB = await store.RefreshAiGlobalPolicyAsync();
            Assert.NotNull(offlineFallbackB);
            Assert.True(offlineFallbackB.Enabled);
            Assert.True(offlineFallbackB.Configured);
            Assert.Equal(4UL, offlineFallbackB.Revision);
            Assert.True(store.IsAiGlobalEnabled);
            Assert.True(store.GetCachedAiGlobalPolicy().Enabled);
            Assert.Equal(4UL, store.GetCachedAiGlobalPolicy().Revision);
            Assert.Equal("\"light\"", store.GetCachedConfig("theme.active")?.ValueJson);

            var serverA2 = new MockSyncHttpAndWsServer("pat_m15_delay_a2");
            var serverB2 = new MockSyncHttpAndWsServer("pat_m15_delay_b2");
            try
            {
                serverA2.SetConfigEntry(WorkspaceStore.AiGlobalEnabledConfigKey, "false", revision: 9);
                using var bridge2 = TypicaWorkspaceBridge.Open(
                    Path.Combine(_tempRoot, "delay-iso2.db"),
                    Path.Combine(_tempRoot, "delay-iso2-blobs"));
                using var store2 = new WorkspaceStore(bridge2);
                store2.BootstrapColdStart();
                store2.ConfigureSync(new WorkspaceSyncConfiguration(serverA2.BaseUrl, "pat_m15_delay_a2", "win-delay-a2"));

                var getArrivalA2 = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
                var getReleaseA2 = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
                serverA2.SetConfigGetGate(getArrivalA2, getReleaseA2);

                var inFlightA2 = store2.RefreshAiGlobalPolicyAsync();
                await getArrivalA2.Task;

                store2.ConfigureSync(new WorkspaceSyncConfiguration(serverB2.BaseUrl, "pat_m15_delay_b2", "win-delay-b2"));
                serverB2.Dispose();

                getReleaseA2.TrySetResult();
                Assert.Null(await inFlightA2);

                var unpopulatedFallbackB2 = await store2.RefreshAiGlobalPolicyAsync();
                Assert.NotNull(unpopulatedFallbackB2);
                Assert.True(unpopulatedFallbackB2.Enabled);
                Assert.False(unpopulatedFallbackB2.Configured);
                Assert.Null(unpopulatedFallbackB2.Revision);
                Assert.False(store2.GetCachedAiGlobalPolicy().Configured);
                Assert.Null(store2.GetCachedAiGlobalPolicy().Revision);
            }
            finally
            {
                serverA2.Dispose();
                serverB2.Dispose();
            }
        }
        finally
        {
            serverB.Dispose();
        }
    }

    [Fact]
    public async Task BridgePolicyCachePreservesNewerMutationAgainstSupersededSameEndpointReadOffline()
    {
        var server = new MockSyncHttpAndWsServer("pat_m15_superseded_read");
        try
        {
            server.SetConfigEntry(WorkspaceStore.AiGlobalEnabledConfigKey, "false", revision: 1);
            using var bridge = TypicaWorkspaceBridge.Open(
                Path.Combine(_tempRoot, "superseded-read.db"),
                Path.Combine(_tempRoot, "superseded-read-blobs"));
            using var store = new WorkspaceStore(bridge);
            store.BootstrapColdStart();
            store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m15_superseded_read", "win-superseded"));

            var initial = await store.RefreshAiGlobalPolicyAsync();
            Assert.NotNull(initial);
            Assert.False(initial.Enabled);
            Assert.Equal(1UL, initial.Revision);

            var getArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var getRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            server.SetConfigGetGate(getArrival, getRelease);

            var delayedReadTask = bridge.GetAiGlobalEnabledAsync();
            await getArrival.Task;

            var updated = await store.SetAiGlobalEnabledAsync(true);
            Assert.NotNull(updated);
            Assert.True(updated.Enabled);
            Assert.Equal(2UL, updated.Revision);

            getRelease.TrySetResult();
            var staleRead = await delayedReadTask;
            Assert.False(staleRead.Enabled);
            Assert.Equal(1UL, staleRead.Revision);

            var cachedAfterStaleRead = bridge.GetCachedAiGlobalEnabled();
            Assert.True(cachedAfterStaleRead.Enabled);
            Assert.True(cachedAfterStaleRead.Configured);
            Assert.Equal(2UL, cachedAfterStaleRead.Revision);

            server.Dispose();

            var offlinePolicy = await store.RefreshAiGlobalPolicyAsync();
            Assert.NotNull(offlinePolicy);
            Assert.True(offlinePolicy.Enabled);
            Assert.True(offlinePolicy.Configured);
            Assert.Equal(2UL, offlinePolicy.Revision);
            Assert.True(store.IsAiGlobalEnabled);
            Assert.Equal(2UL, store.AiGlobalPolicy.Revision);
            Assert.True(store.GetCachedAiGlobalPolicy().Enabled);
            Assert.Equal(2UL, store.GetCachedAiGlobalPolicy().Revision);
        }
        finally
        {
            server.Dispose();
        }
    }

    [Fact]
    public async Task SyncAndWatchCompletionReloadCachedAiGlobalPolicyInStore()
    {
        using var server = new MockSyncHttpAndWsServer("pat_m15_sync_policy");
        server.SetConfigEntry(WorkspaceStore.AiGlobalEnabledConfigKey, "true", revision: 1);
        using var bridge = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "sync-policy-reload.db"),
            Path.Combine(_tempRoot, "sync-policy-reload-blobs"));
        await using var coordinator = new SyncHubCoordinator(bridge);
        using var store = new WorkspaceStore(bridge, coordinator);
        store.BootstrapColdStart();
        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m15_sync_policy", "win-sync-policy"));

        var initial = await store.RefreshAiGlobalPolicyAsync();
        Assert.NotNull(initial);
        Assert.True(initial.Enabled);
        Assert.Equal(1UL, initial.Revision);

        var changedProps = new List<string?>();
        store.PropertyChanged += (_, args) => changedProps.Add(args.PropertyName);

        server.SeedConfigDelta(WorkspaceStore.AiGlobalEnabledConfigKey, "false", revision: 2, updatedAt: 1700000000200L);
        var syncReport = await store.TriggerBackgroundSyncAsync();
        Assert.NotNull(syncReport);

        Assert.False(store.IsAiGlobalEnabled);
        Assert.True(store.AiGlobalPolicy.Configured);
        Assert.Equal(2UL, store.AiGlobalPolicy.Revision);
        Assert.Equal("Synced policy (rev 2).", store.AiGlobalPolicyMessage);
        Assert.Null(store.AiGlobalPolicyError);
        Assert.Contains(nameof(WorkspaceStore.AiGlobalPolicy), changedProps);
        Assert.Contains(nameof(WorkspaceStore.IsAiGlobalEnabled), changedProps);

        changedProps.Clear();
        var deltaCountBeforeWatch = server.RequestCount("GET", "/v1/sync/delta");
        var watchTask = store.WatchSyncOnceAsync(maxEvents: 1, timeoutSecs: 5, pullOnly: true);
        Assert.True(await server.WaitForWebSocketClientAsync(TimeSpan.FromSeconds(5)));

        var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(5);
        while (DateTime.UtcNow < deadline && server.RequestCount("GET", "/v1/sync/delta") <= deltaCountBeforeWatch)
        {
            await Task.Delay(15);
        }

        var watchDelta = server.SeedConfigDelta(WorkspaceStore.AiGlobalEnabledConfigKey, "true", revision: 3, updatedAt: 1700000000300L);
        server.BroadcastConfigEvent(watchDelta);

        var watchReport = await watchTask;
        Assert.NotNull(watchReport);
        Assert.Equal(1UL, watchReport.EventsReceived);
        Assert.True(store.IsAiGlobalEnabled);
        Assert.True(store.AiGlobalPolicy.Configured);
        Assert.Equal(3UL, store.AiGlobalPolicy.Revision);
        Assert.Equal("Synced policy (rev 3).", store.AiGlobalPolicyMessage);
        Assert.Null(store.AiGlobalPolicyError);
        Assert.Contains(nameof(WorkspaceStore.AiGlobalPolicy), changedProps);
        Assert.Contains(nameof(WorkspaceStore.IsAiGlobalEnabled), changedProps);
    }

    [Fact]
    public async Task SupersededReadOnUnrelatedKeyDoesNotDropSyncedAiGlobalPolicy()
    {
        using var server = new MockSyncHttpAndWsServer("pat_m15_stale_unrelated");
        server.SetConfigEntry(WorkspaceStore.AiGlobalEnabledConfigKey, "true", revision: 1);
        server.SetConfigEntry("custom.key", "\"old\"", revision: 1);
        using var bridge = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "stale-unrelated-sync.db"),
            Path.Combine(_tempRoot, "stale-unrelated-sync-blobs"));
        await using var coordinator = new SyncHubCoordinator(bridge);
        using var store = new WorkspaceStore(bridge, coordinator);
        store.BootstrapColdStart();
        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_m15_stale_unrelated", "win-stale-unrelated"));

        var initialPolicy = await store.RefreshAiGlobalPolicyAsync();
        Assert.NotNull(initialPolicy);
        Assert.True(initialPolicy.Enabled);
        Assert.Equal(1UL, initialPolicy.Revision);

        var initialCustom = await store.GetRemoteConfigAsync("custom.key");
        Assert.NotNull(initialCustom);
        Assert.Equal("\"old\"", initialCustom.ValueJson);
        Assert.Equal(1UL, initialCustom.Revision);

        var getArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var getRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        server.SetConfigGetGate(getArrival, getRelease);

        var delayedCustomReadTask = bridge.GetRemoteConfigAsync("custom.key");
        await getArrival.Task;

        var updatedCustom = await store.PutRemoteConfigAsync("custom.key", "\"new\"", baseRevision: 1);
        Assert.Equal("\"new\"", updatedCustom.ValueJson);
        Assert.Equal(2UL, updatedCustom.Revision);

        server.SeedConfigDelta(WorkspaceStore.AiGlobalEnabledConfigKey, "false", revision: 2, updatedAt: 1700000000200L);
        var deltaArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var deltaRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        server.SetSyncDeltaGate(deltaArrival, deltaRelease);

        var syncTask = store.TriggerBackgroundSyncAsync();
        await deltaArrival.Task;

        getRelease.TrySetResult();
        var staleCustom = await delayedCustomReadTask;
        Assert.NotNull(staleCustom);
        Assert.Equal("\"old\"", staleCustom.ValueJson);
        Assert.Equal(1UL, staleCustom.Revision);

        deltaRelease.TrySetResult();
        var syncReport = await syncTask;
        Assert.NotNull(syncReport);

        var cachedCustom = bridge.GetCachedConfig("custom.key");
        Assert.NotNull(cachedCustom);
        Assert.Equal("\"new\"", cachedCustom.ValueJson);
        Assert.Equal(2UL, cachedCustom.Revision);

        var cachedPolicy = bridge.GetCachedAiGlobalEnabled();
        Assert.False(cachedPolicy.Enabled);
        Assert.True(cachedPolicy.Configured);
        Assert.Equal(2UL, cachedPolicy.Revision);

        Assert.False(store.IsAiGlobalEnabled);
        Assert.True(store.AiGlobalPolicy.Configured);
        Assert.Equal(2UL, store.AiGlobalPolicy.Revision);

        server.Dispose();

        var offlinePolicy = await store.RefreshAiGlobalPolicyAsync();
        Assert.NotNull(offlinePolicy);
        Assert.False(offlinePolicy.Enabled);
        Assert.True(offlinePolicy.Configured);
        Assert.Equal(2UL, offlinePolicy.Revision);
        Assert.Equal("\"new\"", bridge.GetCachedConfig("custom.key")?.ValueJson);
        Assert.Equal(2UL, bridge.GetCachedConfig("custom.key")?.Revision);
    }

    private static Task RunAndWaitForHybridSearchRefreshAsync(WorkspaceStore store, Action action)
    {
        return RunAndWaitForHybridSearchRefreshAsync(
            store,
            () =>
            {
                action();
                return Task.FromResult(true);
            });
    }

    private static async Task<T> RunAndWaitForHybridSearchRefreshAsync<T>(
        WorkspaceStore store,
        Func<Task<T>> action)
    {
        var tcs = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        void Handler(object? _, System.ComponentModel.PropertyChangedEventArgs args)
        {
            if (args.PropertyName == nameof(WorkspaceStore.SearchHits) && !store.IsSearching)
            {
                tcs.TrySetResult();
            }
        }

        store.PropertyChanged += Handler;
        try
        {
            var result = await action();
            await tcs.Task.WaitAsync(TimeSpan.FromSeconds(10));
            return result;
        }
        finally
        {
            store.PropertyChanged -= Handler;
        }
    }
}

using Typica.Core;
using Typica.Core.Ffi;
using Xunit;

namespace Typica.Core.Tests;

public sealed class ColdStartBenchmarkTests : IDisposable
{
    private readonly string _tempRoot;
    private readonly StorageLocations _locations;

    public ColdStartBenchmarkTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-coldstart-{Guid.NewGuid():N}");
        _locations = TypicaWorkspaceBridge.DefaultStorageLocations(_tempRoot);

        using var seeder = TypicaWorkspaceBridge.Open(_locations);
        var folderIds = new List<string>(15);
        for (var i = 0; i < 15; i++)
        {
            folderIds.Add(seeder.CreateFolder($"Folder {i}").Id);
        }

        var tagNames = new List<string>(25);
        for (var i = 0; i < 25; i++)
        {
            tagNames.Add(seeder.CreateTag($"topic/{i}").Name);
        }

        string? lastItemId = null;
        for (var i = 0; i < 200; i++)
        {
            var created = seeder.CreateItem(new FfiItemCreate(
                Id: null,
                Kind: i % 5 == 0 ? FfiItemKind.Plaintext : FfiItemKind.Markdown,
                Title: $"Fixture Note {i}",
                ContentInline: $"# Fixture {i}\n\nCold start payload for item {i}.",
                FolderId: folderIds[i % folderIds.Count],
                TagNames: [tagNames[i % tagNames.Count]],
                Pinned: i < 5,
                Encrypt: false));
            lastItemId = created.Item.Id;
        }

        seeder.SetLastOpenItemId(lastItemId);
        seeder.SetConfig("theme.active", "\"dark\"");
    }

    public void Dispose()
    {
        if (Directory.Exists(_tempRoot))
        {
            Directory.Delete(_tempRoot, recursive: true);
        }
    }

    [Fact]
    public void ColdStartSnapshotHydratesUnder80MillisecondsWithZeroNetworkIo()
    {
        var (bridge, snapshot, elapsedMs) = TypicaWorkspaceBridge.OpenAndColdStart(_locations, recentLimit: 50);
        using (bridge)
        {
            Assert.Equal(15, snapshot.Folders.Count);
            Assert.Equal(25, snapshot.Tags.Count);
            Assert.Equal(50, snapshot.RecentItems.Count);
            Assert.NotNull(snapshot.LastOpenItem);
            Assert.Equal("dark", snapshot.Theme.Id);
            Assert.True(snapshot.OutboxPending >= 200);
            Assert.True(elapsedMs < 80.0, $"Cold start took {elapsedMs:F2} ms, exceeding 80 ms budget.");
        }
    }

    [Fact]
    public void StoreBootstrapColdStartIgnoresUnreachableSyncEndpointAndHydratesUnder80Ms()
    {
        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        using var coordinatorOwner = new ValueDisposableWrapper(new SyncHubCoordinator(bridge));
        var store = new WorkspaceStore(bridge, coordinatorOwner.Coordinator);

        store.ConfigureSync(new WorkspaceSyncConfiguration("https://192.0.2.1:8443", "offline-token", "win-test"));

        var metrics = store.BootstrapColdStart(recentLimit: 50);

        Assert.True(metrics.ZeroNetworkIoOnStartup);
        Assert.Equal(15, store.Folders.Count);
        Assert.Equal(25, store.Tags.Count);
        Assert.Equal(50, store.Items.Count);
        Assert.NotNull(store.SelectedItemDetail);
        Assert.True(metrics.OutboxPending >= 200);
        Assert.True(metrics.ElapsedMs < 80.0, $"Store cold start took {metrics.ElapsedMs:F2} ms, exceeding 80 ms budget.");
    }

    private sealed class ValueDisposableWrapper(SyncHubCoordinator coordinator) : IDisposable
    {
        public SyncHubCoordinator Coordinator => coordinator;

        public void Dispose()
        {
            coordinator.DisposeAsync().AsTask().GetAwaiter().GetResult();
        }
    }
}

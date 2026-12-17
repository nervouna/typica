using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Typica.Core;
using Typica.Core.Ffi;
using Typica.Core.Security;
using Typica.Core.Share;
using Typica.Core.Viewers;
using Xunit;

namespace Typica.Core.Tests;

public sealed class MultipartBlobThumbnailAndWatchTests : IDisposable
{
    private sealed class StubThumbnailGenerator : IShareThumbnailGenerator
    {
        private readonly GeneratedThumbnail _thumb;

        public StubThumbnailGenerator(byte[] bytes, string mimeType = "image/webp")
        {
            _thumb = new GeneratedThumbnail(bytes, mimeType);
        }

        public GeneratedThumbnail? GenerateImageThumbnail(byte[] imageBytes, string mimeType, int maxDimensionPx = 512) =>
            _thumb;

        public GeneratedThumbnail? GenerateVideoPoster(string videoFilePath, string mimeType, int maxDimensionPx = 512) =>
            _thumb;
    }

    private sealed class MultipartMockTransport : IShareBlobUploadTransport
    {
        private readonly Dictionary<string, (byte[] Bytes, string MimeType)> _blobs = new(StringComparer.Ordinal);
        private readonly Dictionary<string, (byte[] Bytes, string MimeType)> _thumbs = new(StringComparer.Ordinal);
        private readonly Dictionary<string, (string Sha256, string MimeType, Dictionary<int, byte[]> Parts)> _sessions = new(StringComparer.Ordinal);

        public List<string> PresignedShas { get; } = [];
        public List<string> CreatedUploadIds { get; } = [];
        public List<int> UploadedPartNumbers { get; } = [];
        public List<string> CompletedUploadIds { get; } = [];
        public List<string> AbortedUploadIds { get; } = [];
        public HashSet<string> CommittedShas { get; } = new(StringComparer.Ordinal);
        public HashSet<string> ExistingShasOnCreate { get; } = new(StringComparer.Ordinal);
        public int? FailOnPartNumber { get; set; }
        public long ThresholdBytes { get; set; } = 20L * 1024L * 1024L;
        public int PartSizeBytes { get; set; } = 5 * 1024 * 1024;

        public byte[]? GetUploadedBlob(string sha256) => _blobs.TryGetValue(sha256, out var v) ? v.Bytes : null;
        public byte[]? GetUploadedThumbnail(string sha256) => _thumbs.TryGetValue(sha256, out var v) ? v.Bytes : null;

        public Task<(HttpStatusCode StatusCode, string Body)> SendAsync(
            HttpMethod method,
            Uri requestUri,
            string bearerToken,
            byte[]? body,
            string? contentType,
            CancellationToken cancellationToken)
        {
            var path = requestUri.AbsolutePath;
            if (method == HttpMethod.Post && path == "/v1/blobs/presign")
            {
                using var doc = JsonDocument.Parse(body!);
                var sha = doc.RootElement.GetProperty("sha256").GetString()!;
                var size = doc.RootElement.GetProperty("byte_size").GetInt64();
                PresignedShas.Add(sha);
                if (size > ThresholdBytes)
                {
                    return Task.FromResult((HttpStatusCode.OK, JsonSerializer.Serialize(new
                    {
                        exists = false,
                        deduplicated = false,
                        sha256 = sha,
                        upload_method = "MULTIPART",
                        upload_url = (string?)null,
                        commit_url = "/v1/blobs/commit",
                        multipart = new
                        {
                            create_url = "/v1/blobs/multipart/create",
                            part_size_bytes = PartSizeBytes,
                            threshold_bytes = ThresholdBytes
                        }
                    })));
                }
                return Task.FromResult((HttpStatusCode.OK, JsonSerializer.Serialize(new
                {
                    exists = false,
                    deduplicated = false,
                    sha256 = sha,
                    upload_method = "PUT",
                    upload_url = $"/v1/blobs/upload/{sha}",
                    commit_url = "/v1/blobs/commit"
                })));
            }

            if (method == HttpMethod.Post && path == "/v1/blobs/multipart/create")
            {
                using var doc = JsonDocument.Parse(body!);
                var sha = doc.RootElement.GetProperty("sha256").GetString()!;
                var mime = doc.RootElement.GetProperty("mime_type").GetString()!;
                if (ExistingShasOnCreate.Contains(sha))
                {
                    return Task.FromResult((HttpStatusCode.OK, JsonSerializer.Serialize(new
                    {
                        deduplicated = true,
                        exists = true,
                        upload_id = (string?)null,
                        sha256 = sha
                    })));
                }
                var id = $"up-{CreatedUploadIds.Count + 1}";
                CreatedUploadIds.Add(id);
                _sessions[id] = (sha, mime, new Dictionary<int, byte[]>());
                return Task.FromResult((HttpStatusCode.Created, JsonSerializer.Serialize(new
                {
                    deduplicated = false,
                    exists = false,
                    upload_id = id,
                    sha256 = sha
                })));
            }

            if (method == HttpMethod.Put && path.StartsWith("/v1/blobs/multipart/", StringComparison.Ordinal) && path.Contains("/part/", StringComparison.Ordinal))
            {
                var rest = path["/v1/blobs/multipart/".Length..];
                var idx = rest.IndexOf("/part/", StringComparison.Ordinal);
                var id = Uri.UnescapeDataString(rest[..idx]);
                var partNum = int.Parse(rest[(idx + "/part/".Length)..]);
                if (FailOnPartNumber == partNum)
                {
                    return Task.FromResult((HttpStatusCode.InternalServerError, "{\"error\":\"Simulated part failure\"}"));
                }
                UploadedPartNumbers.Add(partNum);
                _sessions[id].Parts[partNum] = body ?? [];
                return Task.FromResult((HttpStatusCode.OK, JsonSerializer.Serialize(new { part_number = partNum, etag = $"\"etag-{partNum}\"" })));
            }

            if (method == HttpMethod.Post && path.StartsWith("/v1/blobs/multipart/", StringComparison.Ordinal) && path.EndsWith("/complete", StringComparison.Ordinal))
            {
                var id = Uri.UnescapeDataString(path["/v1/blobs/multipart/".Length..^"/complete".Length]);
                var session = _sessions[id];
                using var ms = new MemoryStream();
                foreach (var kv in session.Parts.OrderBy(p => p.Key))
                {
                    ms.Write(kv.Value, 0, kv.Value.Length);
                }
                var combined = ms.ToArray();
                _blobs[session.Sha256] = (combined, session.MimeType);
                CompletedUploadIds.Add(id);
                return Task.FromResult((HttpStatusCode.OK, JsonSerializer.Serialize(new
                {
                    sha256 = session.Sha256,
                    r2_key = $"blobs/{session.Sha256[..2]}/{session.Sha256[2..4]}/{session.Sha256}",
                    byte_size = combined.Length,
                    mime_type = session.MimeType
                })));
            }

            if (method == HttpMethod.Delete && path.StartsWith("/v1/blobs/multipart/", StringComparison.Ordinal))
            {
                var id = Uri.UnescapeDataString(path["/v1/blobs/multipart/".Length..]);
                AbortedUploadIds.Add(id);
                _sessions.Remove(id);
                return Task.FromResult((HttpStatusCode.OK, "{\"aborted\":true}"));
            }

            if (method == HttpMethod.Put && path.StartsWith("/v1/blobs/upload/", StringComparison.Ordinal))
            {
                var sha = path["/v1/blobs/upload/".Length..];
                _blobs[sha] = (body ?? [], contentType ?? "application/octet-stream");
                return Task.FromResult((HttpStatusCode.Created, $"{{\"sha256\":\"{sha}\"}}"));
            }

            if (method == HttpMethod.Post && path == "/v1/blobs/commit")
            {
                using var doc = JsonDocument.Parse(body!);
                var sha = doc.RootElement.GetProperty("sha256").GetString()!;
                CommittedShas.Add(sha);
                return Task.FromResult((HttpStatusCode.Created, $"{{\"sha256\":\"{sha}\",\"committed\":true}}"));
            }

            if (method == HttpMethod.Put && path.StartsWith("/v1/blobs/thumb/", StringComparison.Ordinal))
            {
                var sha = path["/v1/blobs/thumb/".Length..];
                _thumbs[sha] = (body ?? [], contentType ?? "image/webp");
                return Task.FromResult((HttpStatusCode.Created, $"{{\"sha256\":\"{sha}\"}}"));
            }

            return Task.FromResult((HttpStatusCode.NotFound, "{}"));
        }
    }

    private readonly string _tempRoot;

    public MultipartBlobThumbnailAndWatchTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-m11-{Guid.NewGuid():N}");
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
    public async Task FfiBlobUploadFetchAndThumbnailUploadFetchAndCacheRoundTrip()
    {
        using var server = new MockSyncHttpAndWsServer("pat_ffi_blob");
        using var bridge1 = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "w1.db"),
            Path.Combine(_tempRoot, "b1"));
        using var bridge2 = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "w2.db"),
            Path.Combine(_tempRoot, "b2"));

        var syncCfg = new WorkspaceSyncConfiguration(server.BaseUrl, "pat_ffi_blob", "win-test");
        bridge1.ConfigureSync(syncCfg);
        bridge2.ConfigureSync(syncCfg);

        var mediaBytes = Encoding.UTF8.GetBytes("typica-windows-ffi-blob-payload");
        var sha = bridge1.RegisterLocalBlob("image/png", mediaBytes, pinned: false);
        await bridge1.UploadBlobAsync(sha);
        Assert.Equal(mediaBytes, server.StoredBlob(sha));

        var thumbBytes = new byte[] { 0x52, 0x49, 0x46, 0x46, 0x01, 0x02, 0x03, 0x04 };
        await bridge1.UploadBlobThumbnailAsync(sha, thumbBytes, "image/webp");
        Assert.Equal(thumbBytes, server.StoredThumbnail(sha));
        Assert.Equal(thumbBytes, bridge1.GetCachedBlobThumbnail(sha));

        Assert.Null(bridge2.GetCachedBlob(sha));
        Assert.Null(bridge2.GetCachedBlobThumbnail(sha));

        var fetchedBlob = await bridge2.FetchBlobAsync(sha, pinned: true);
        Assert.Equal(mediaBytes, fetchedBlob);
        Assert.Equal(mediaBytes, bridge2.GetCachedBlob(sha));
        Assert.Equal(1, server.RequestCount("GET", $"/v1/blobs/{sha}"));

        var cachedAgain = await bridge2.FetchBlobAsync(sha, pinned: true);
        Assert.Equal(mediaBytes, cachedAgain);
        Assert.Equal(1, server.RequestCount("GET", $"/v1/blobs/{sha}"));

        var loadedMiss = await bridge2.LoadBlobThumbnailAsync(sha);
        Assert.NotNull(loadedMiss);
        Assert.Equal(thumbBytes, loadedMiss.Bytes);
        Assert.False(loadedMiss.FromCache);
        Assert.Equal(1, server.RequestCount("GET", $"/v1/blobs/{sha}/thumb"));

        var loadedHit = await bridge2.LoadBlobThumbnailAsync(sha);
        Assert.NotNull(loadedHit);
        Assert.Equal(thumbBytes, loadedHit.Bytes);
        Assert.True(loadedHit.FromCache);
        Assert.Equal(1, server.RequestCount("GET", $"/v1/blobs/{sha}/thumb"));

        var missingSha = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes("missing-thumb"))).ToLowerInvariant();
        Assert.Null(await bridge2.FetchBlobThumbnailAsync(missingSha));
        Assert.Throws<ArgumentException>(() => bridge2.PutCachedBlobThumbnail("bad-sha", [1, 2]));
        Assert.Throws<ArgumentException>(() => bridge2.PutCachedBlobThumbnail(sha, []));
    }

    [Fact]
    public async Task WatchSyncOnceReceivesWebSocketEventAndBoundedLoopCancelsOnLockSignOutAndDispose()
    {
        using var server = new MockSyncHttpAndWsServer("pat_watch");
        using var bridge = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "watch.db"),
            Path.Combine(_tempRoot, "watch-blobs"));
        await using var coordinator = new SyncHubCoordinator(bridge);
        using var store = new WorkspaceStore(bridge, coordinator);
        store.BootstrapColdStart();
        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_watch", "win-watch"));

        var seeded = server.SeedItem(
            id: "ws-note-1",
            kind: "markdown",
            mimeType: "text/markdown",
            title: "WebSocket Delivered Note",
            contentInline: "# Live\nSynced via watch_sync_once");

        _ = Task.Run(async () =>
        {
            await server.WaitForWebSocketClientAsync(TimeSpan.FromSeconds(2));
            await Task.Delay(50);
            server.BroadcastItemEvent(seeded);
        });

        var report = await store.WatchSyncOnceAsync(maxEvents: 1, timeoutSecs: 5, pullOnly: true);
        Assert.NotNull(report);
        Assert.Equal(1UL, report.EventsReceived);
        Assert.True(report.PullsRun >= 1UL);
        Assert.Equal("max_events", report.StopReason);
        Assert.Contains(store.Items, i => i.Id == "ws-note-1");

        var started = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var cycleCount = 0;
        await using var lockCoordinator = new SyncHubCoordinator(
            bridge,
            watchAction: (_, _, _) =>
            {
                Interlocked.Increment(ref cycleCount);
                started.TrySetResult();
                Thread.Sleep(500);
                return new FfiWatchReport(0, 0, 0, 0, 1, "timeout");
            });
        using var lockStore = new WorkspaceStore(bridge, lockCoordinator);
        lockStore.BootstrapColdStart();
        lockStore.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_watch", "win-watch"));

        bridge.SetupVault("vault-lock-pass");
        lockStore.BootstrapColdStart();

        _ = lockStore.StartBackgroundWatchLoopAsync(maxEvents: 5, timeoutSecs: 5, pullOnly: false);
        await started.Task;
        Assert.True(lockStore.IsWatching);

        lockStore.LockVault();
        Assert.False(lockStore.IsWatching);
        Assert.False(lockCoordinator.IsWatching);

        await using var signOutCoordinator = new SyncHubCoordinator(
            bridge,
            watchAction: (_, _, _) =>
            {
                Thread.Sleep(300);
                return new FfiWatchReport(0, 0, 0, 0, 1, "timeout");
            });
        using var signOutStore = new WorkspaceStore(bridge, signOutCoordinator);
        signOutStore.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_watch", "win-watch"));
        using var security = new WorkspaceSecurityCoordinator(bridge, signOutStore);
        security.ConfigureManualPat(server.BaseUrl, "pat_watch");
        _ = signOutStore.StartBackgroundWatchLoopAsync(maxEvents: 5, timeoutSecs: 5, pullOnly: false);
        await Task.Delay(50);
        Assert.True(signOutCoordinator.IsWatching);

        await security.LogoutAsync();
        Assert.Null(signOutCoordinator.CurrentConfiguration);
        Assert.False(signOutCoordinator.IsWatching);
        Assert.False(signOutStore.IsWatching);

        await signOutCoordinator.DisposeAsync();
        Assert.False(signOutCoordinator.IsWatching);
    }

    [Fact]
    public async Task MultipartShareUploadLargeBlobAndThumbnailAndAbortOnPartFailure()
    {
        var stagedDir = Path.Combine(_tempRoot, "staged-mp");
        using var bridge = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "mp.db"),
            Path.Combine(_tempRoot, "mp-blobs"));
        var thumbBytes = new byte[] { 0x89, 0x50, 0x4E, 0x47, 0xAA, 0xBB };
        var share = new ShareIngestionCoordinator(bridge, stagedDir, new StubThumbnailGenerator(thumbBytes, "image/png"));

        var largeBytes = new byte[21 * 1024 * 1024];
        for (var i = 0; i < largeBytes.Length; i += 4096)
        {
            largeBytes[i] = (byte)(i % 251);
        }
        var expectedSha = Convert.ToHexString(SHA256.HashData(largeBytes)).ToLowerInvariant();

        var result = share.Ingest(new ShareIngestionPayload.VideoPayload(largeBytes, "clip.mp4", "video/mp4", "Large video"));
        Assert.NotNull(result.StagedBlob);
        Assert.Equal(expectedSha, result.StagedBlob.Sha256);
        Assert.NotNull(result.StagedBlob.ThumbRelativePath);
        Assert.Equal("image/png", result.StagedBlob.ThumbMimeType);
        Assert.Equal(thumbBytes, bridge.GetCachedBlobThumbnail(expectedSha));

        var transport = new MultipartMockTransport();
        var uploader = new ShareBackgroundUploader(share, transport);
        var uploaded = await uploader.UploadPendingBlobsAsync("https://notes.example.com", "tok_mp");
        Assert.Equal(1, uploaded);
        Assert.Equal([1, 2, 3, 4, 5], transport.UploadedPartNumbers);
        Assert.Single(transport.CompletedUploadIds);
        Assert.Contains(expectedSha, transport.CommittedShas);
        Assert.Equal(largeBytes, transport.GetUploadedBlob(expectedSha));
        Assert.Equal(thumbBytes, transport.GetUploadedThumbnail(expectedSha));
        Assert.Empty(share.PendingStagedBlobs());

        var failTransport = new MultipartMockTransport { FailOnPartNumber = 2, ThresholdBytes = 1024, PartSizeBytes = 1024 };
        var smallOver = new byte[2500];
        Array.Fill(smallOver, (byte)0x42);
        var failSha = Convert.ToHexString(SHA256.HashData(smallOver)).ToLowerInvariant();
        share.Ingest(new ShareIngestionPayload.FilePayload(smallOver, "big.bin", "application/octet-stream"));
        var failUploader = new ShareBackgroundUploader(share, failTransport);
        await Assert.ThrowsAsync<HttpRequestException>(() =>
            failUploader.UploadPendingBlobsAsync("https://notes.example.com", "tok_mp"));
        Assert.Single(failTransport.AbortedUploadIds);
        Assert.Single(share.PendingStagedBlobs());
        share.MarkStagedBlobUploaded(failSha);

        var dedupBytes = new byte[2500];
        Array.Fill(dedupBytes, (byte)0x55);
        var dedupSha = Convert.ToHexString(SHA256.HashData(dedupBytes)).ToLowerInvariant();
        share.Ingest(new ShareIngestionPayload.ImagePayload(dedupBytes, "dedup.png", "image/png"));
        var dedupTransport = new MultipartMockTransport { ThresholdBytes = 1024, PartSizeBytes = 1024 };
        dedupTransport.ExistingShasOnCreate.Add(dedupSha);
        var dedupUploader = new ShareBackgroundUploader(share, dedupTransport);
        var dedupCount = await dedupUploader.UploadPendingBlobsAsync("https://notes.example.com", "tok_mp");
        Assert.Equal(1, dedupCount);
        Assert.Empty(dedupTransport.UploadedPartNumbers);
        Assert.Contains(dedupSha, dedupTransport.CommittedShas);
        Assert.Equal(thumbBytes, dedupTransport.GetUploadedThumbnail(dedupSha));

        using var ffiServer = new MockSyncHttpAndWsServer("pat_ffi_flush");
        var ffiImgBytes = new byte[] { 0x89, 0x50, 0x4E, 0x47, 0x77, 0x88 };
        var ffiImgSha = Convert.ToHexString(SHA256.HashData(ffiImgBytes)).ToLowerInvariant();
        share.Ingest(new ShareIngestionPayload.ImagePayload(ffiImgBytes, "ffi.png", "image/png"));
        var ffiUploader = new ShareBackgroundUploader(share);
        var flushed = await ffiUploader.FlushStagedBlobsViaFfiAsync(ffiServer.BaseUrl, "pat_ffi_flush");
        Assert.Equal(1, flushed);
        Assert.Equal(ffiImgBytes, ffiServer.StoredBlob(ffiImgSha));
        Assert.Equal(thumbBytes, ffiServer.StoredThumbnail(ffiImgSha));
        Assert.Empty(share.PendingStagedBlobs());
    }

    [Fact]
    public async Task ViewerModelsLoadThumbnailsPostersAndOnDemandBlobsWithE2eeExclusion()
    {
        using var server = new MockSyncHttpAndWsServer("pat_viewers");
        using var bridge = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "view.db"),
            Path.Combine(_tempRoot, "view-blobs"));
        using var store = new WorkspaceStore(bridge);
        bridge.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_viewers", "win-view"));

        var imgBytes = new byte[] { 0x89, 0x50, 0x4E, 0x47, 0x10, 0x20, 0x30 };
        var imgSha = Convert.ToHexString(SHA256.HashData(imgBytes)).ToLowerInvariant();
        var imgThumb = new byte[] { 0x52, 0x49, 0x46, 0x46, 0x01 };
        server.PutBlob(imgSha, imgBytes, "image/png");
        server.PutThumbnail(imgSha, imgThumb, "image/webp");

        var imageItem = new FfiItem(
            Id: "img-remote-1",
            Kind: FfiItemKind.Image,
            MimeType: "image/png",
            Title: "Remote Image",
            ContentInline: "{\"caption\":\"Thumb first\"}",
            BlobSha256: imgSha,
            FolderId: null,
            EncryptionMode: FfiEncryptionMode.None,
            DecryptionLocked: false,
            Pinned: false,
            Revision: 1,
            CreatedAt: 1,
            UpdatedAt: 1,
            DeletedAt: null);

        var imgVm = new ImageViewerModel();
        imgVm.Load(imageItem, null);
        Assert.Null(imgVm.ThumbnailBytes);
        await imgVm.LoadThumbnailAsync(imageItem, bridge);
        Assert.Equal(imgThumb, imgVm.ThumbnailBytes);
        Assert.False(imgVm.IsThumbnailFromLocalCache);
        Assert.Equal(0, server.RequestCount("GET", $"/v1/blobs/{imgSha}"));

        await imgVm.FetchFullImageAsync(imageItem, bridge, pinned: false);
        Assert.Equal(imgBytes, imgVm.ImageBytes);
        Assert.Equal(1, server.RequestCount("GET", $"/v1/blobs/{imgSha}"));

        var vidBytes = Encoding.UTF8.GetBytes("ftypmp42video");
        var vidSha = Convert.ToHexString(SHA256.HashData(vidBytes)).ToLowerInvariant();
        var posterBytes = new byte[] { 0x89, 0x50, 0x4E, 0x47, 0x99 };
        server.PutBlob(vidSha, vidBytes, "video/mp4");
        server.PutThumbnail(vidSha, posterBytes, "image/png");

        var videoItem = imageItem with
        {
            Id = "vid-remote-1",
            Kind = FfiItemKind.Video,
            MimeType = "video/mp4",
            ContentInline = "{\"notes\":\"Demo\",\"poster_url\":\"https://cdn.example.com/poster.jpg\"}",
            BlobSha256 = vidSha
        };

        var mediaVm = new MediaViewerModel(FfiItemKind.Video);
        mediaVm.Load(videoItem, bridge);
        Assert.Equal("https://cdn.example.com/poster.jpg", mediaVm.PosterUrl?.ToString());
        await mediaVm.LoadPosterThumbnailAsync(videoItem, bridge);
        Assert.Equal(posterBytes, mediaVm.PosterImageBytes);
        Assert.Equal(0, server.RequestCount("GET", $"/v1/blobs/{vidSha}"));

        await mediaVm.FetchMediaBlobAsync(videoItem, bridge, pinned: true);
        Assert.True(mediaVm.IsUsingLocalCache);
        Assert.True(mediaVm.PlaybackUri?.IsFile);
        Assert.Equal(1, server.RequestCount("GET", $"/v1/blobs/{vidSha}"));

        var csvBytes = Encoding.UTF8.GetBytes("a,b\n1,2");
        var csvSha = Convert.ToHexString(SHA256.HashData(csvBytes)).ToLowerInvariant();
        server.PutBlob(csvSha, csvBytes, "text/csv");
        var fileItem = imageItem with
        {
            Id = "csv-remote-1",
            Kind = FfiItemKind.File,
            MimeType = "text/csv",
            Title = "data.csv",
            ContentInline = "{\"filename\":\"data.csv\",\"notes\":\"Initial note\",\"custom_tag\":\"keep-me\"}",
            BlobSha256 = csvSha
        };
        var fileVm = new FileViewerModel();
        fileVm.Load(fileItem, null, contentOverride: "{\"filename\":\"data.csv\",\"notes\":\"Initial note\",\"custom_tag\":\"keep-me\"}");
        Assert.Equal(0UL, fileVm.ByteSize);
        fileVm.NotesText = "Edited unsaved attachment notes";
        await fileVm.FetchFileBlobAsync(fileItem, bridge);
        Assert.Equal(FilePreviewKind.Csv, fileVm.PreviewKind);
        Assert.NotNull(fileVm.CsvData);
        Assert.Equal("Edited unsaved attachment notes", fileVm.NotesText);
        Assert.Equal("data.csv", fileVm.Filename);
        var serializedFileNotes = JsonDocument.Parse(fileVm.SerializedContentInline()).RootElement;
        Assert.Equal("Edited unsaved attachment notes", serializedFileNotes.GetProperty("notes").GetString());
        Assert.Equal("keep-me", serializedFileNotes.GetProperty("custom_tag").GetString());

        var vaultFolder = bridge.CreateFolder("Vault Root", isVault: true);
        var vaultChild = bridge.CreateFolder("Vault Nested", parentId: vaultFolder.Id, isVault: false);
        var stagedDir = Path.Combine(_tempRoot, "staged-vault");
        var share = new ShareIngestionCoordinator(bridge, stagedDir, new StubThumbnailGenerator([1, 2, 3]));
        Assert.Throws<VaultIsolationException>(() =>
            share.Ingest(new ShareIngestionPayload.ImagePayload([1, 2, 3, 4], "secret.png", "image/png"), folderId: vaultChild.Id));
        Assert.Empty(share.PendingStagedBlobs());

        var e2eeSha = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes("e2ee-secret"))).ToLowerInvariant();
        server.PutBlob(e2eeSha, [9, 9, 9], "image/png");
        server.PutThumbnail(e2eeSha, [8, 8, 8], "image/webp");
        var e2eeItem = imageItem with
        {
            Id = "vault-img-1",
            EncryptionMode = FfiEncryptionMode.E2eeV1,
            DecryptionLocked = false,
            BlobSha256 = e2eeSha
        };

        Assert.Null(await store.LoadBlobThumbnailAsync(e2eeItem));
        await Assert.ThrowsAsync<VaultIsolationException>(() => store.FetchBlobAsync(e2eeItem));
        await Assert.ThrowsAsync<VaultIsolationException>(() => store.UploadBlobAsync(e2eeItem));
        await Assert.ThrowsAsync<VaultIsolationException>(() => store.UploadBlobThumbnailAsync(e2eeItem, [1, 2, 3]));

        await imgVm.LoadThumbnailAsync(e2eeItem, bridge);
        Assert.Null(imgVm.ThumbnailBytes);
        await imgVm.FetchFullImageAsync(e2eeItem, bridge);
        Assert.NotNull(imgVm.FetchError);

        await mediaVm.LoadPosterThumbnailAsync(e2eeItem with { Kind = FfiItemKind.Video }, bridge);
        Assert.Null(mediaVm.PosterImageBytes);
        await mediaVm.FetchMediaBlobAsync(e2eeItem with { Kind = FfiItemKind.Video }, bridge);
        Assert.NotNull(mediaVm.PlaybackError);

        await fileVm.FetchFileBlobAsync(e2eeItem with { Kind = FfiItemKind.File }, bridge);
        Assert.NotNull(fileVm.FetchError);

        Assert.Equal(0, server.RequestCount("GET", $"/v1/blobs/{e2eeSha}/thumb"));
        Assert.Equal(0, server.RequestCount("GET", $"/v1/blobs/{e2eeSha}"));

        await using var uploadCoord = new SyncHubCoordinator(bridge);
        using var uploadStore = new WorkspaceStore(bridge, uploadCoord);
        uploadStore.BootstrapColdStart();
        uploadStore.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_viewers", "win-view"));

        await Assert.ThrowsAsync<VaultIsolationException>(() =>
            uploadStore.CreateBlobItemAndUploadAsync(
                title: "Vault Media",
                filename: "vault.png",
                mimeType: "image/png",
                bytes: [1, 2, 3],
                kind: FfiItemKind.Image,
                folderId: vaultChild.Id,
                thumbnailBytes: [4, 5, 6],
                thumbnailMimeType: "image/png"));

        var uploadedBytes = Encoding.UTF8.GetBytes("imported-media-file-payload");
        var uploadedSha = Convert.ToHexString(SHA256.HashData(uploadedBytes)).ToLowerInvariant();
        var uploadedThumb = new byte[] { 0x89, 0x50, 0x4E, 0x47, 0xCA, 0xFE };
        var createdItem = await uploadStore.CreateBlobItemAndUploadAsync(
            title: "Imported Photo",
            filename: "photo.png",
            mimeType: "image/png",
            bytes: uploadedBytes,
            kind: FfiItemKind.Image,
            thumbnailBytes: uploadedThumb,
            thumbnailMimeType: "image/png");
        Assert.NotNull(createdItem);
        Assert.Equal(uploadedSha, createdItem.Item.BlobSha256);
        Assert.Equal(uploadedBytes, server.StoredBlob(uploadedSha));
        Assert.Equal(uploadedThumb, server.StoredThumbnail(uploadedSha));
    }

    [Fact]
    public async Task ImportFileAsyncRoutesTextFormatsToInlineContentAndBinaryFormatsToBlobUpload()
    {
        using var server = new MockSyncHttpAndWsServer("pat_import");
        using var bridge = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "import.db"),
            Path.Combine(_tempRoot, "import-blobs"));
        await using var syncCoord = new SyncHubCoordinator(bridge);
        using var store = new WorkspaceStore(bridge, syncCoord);
        store.BootstrapColdStart();
        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_import", "win-import"));

        var textCases = new (string Filename, string? MimeType, string Body, FfiItemKind ExpectedKind)[]
        {
            ("notes.txt", "text/plain", "Plain text body", FfiItemKind.Plaintext),
            ("readme.md", "text/markdown", "# Heading\nBody", FfiItemKind.Markdown),
            ("config.json", "application/json", "{\"enabled\":true}", FfiItemKind.Json),
            ("events.jsonl", "application/x-ndjson", "{\"seq\":1}\n{\"seq\":2}", FfiItemKind.Jsonl),
            ("feed.xml", "application/xml", "<feed><item>1</item></feed>", FfiItemKind.Xml),
            ("page.html", "text/html", "<p>Hello</p>", FfiItemKind.Html),
        };

        foreach (var (filename, mimeType, body, expectedKind) in textCases)
        {
            var rawBytes = Encoding.UTF8.GetBytes(body);
            var imported = await store.ImportFileAsync(
                filename: filename,
                mimeType: mimeType,
                bytes: rawBytes,
                title: filename,
                tagNames: ["imported"]);
            Assert.NotNull(imported);
            Assert.Equal(expectedKind, imported.Item.Kind);
            Assert.Equal(body, imported.Item.ContentInline);
            Assert.Null(imported.Item.BlobSha256);
            var sha = Convert.ToHexString(SHA256.HashData(rawBytes)).ToLowerInvariant();
            Assert.Null(server.StoredBlob(sha));
        }

        var invalidUtf8Bytes = new byte[] { 0xFF, 0xFE, 0x00, 0x01 };
        var fallbackFile = await store.ImportFileAsync(
            filename: "broken.txt",
            mimeType: "text/plain",
            bytes: invalidUtf8Bytes,
            title: "broken.txt");
        Assert.NotNull(fallbackFile);
        Assert.Equal(FfiItemKind.File, fallbackFile.Item.Kind);
        var fallbackSha = Convert.ToHexString(SHA256.HashData(invalidUtf8Bytes)).ToLowerInvariant();
        Assert.Equal(fallbackSha, fallbackFile.Item.BlobSha256);
        Assert.Equal(invalidUtf8Bytes, server.StoredBlob(fallbackSha));

        var pngBytes = new byte[] { 0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A };
        var pngThumb = new byte[] { 0x52, 0x49, 0x46, 0x46, 0x11, 0x22 };
        var pngSha = Convert.ToHexString(SHA256.HashData(pngBytes)).ToLowerInvariant();
        var importedImage = await store.ImportFileAsync(
            filename: "photo.png",
            mimeType: "image/png",
            bytes: pngBytes,
            title: "photo.png",
            thumbnailBytes: pngThumb,
            thumbnailMimeType: "image/webp");
        Assert.NotNull(importedImage);
        Assert.Equal(FfiItemKind.Image, importedImage.Item.Kind);
        Assert.Equal(pngSha, importedImage.Item.BlobSha256);
        Assert.Equal(pngBytes, server.StoredBlob(pngSha));
        Assert.Equal(pngThumb, server.StoredThumbnail(pngSha));

        bridge.SetupVault("import-vault-pass");
        store.BootstrapColdStart();
        var realVaultFolder = store.CreateFolder("Vault Root", isVault: true);
        Assert.NotNull(realVaultFolder);
        var vaultTextBytes = Encoding.UTF8.GetBytes("Encrypted note import");
        var vaultText = await store.ImportFileAsync(
            filename: "secret.md",
            mimeType: "text/markdown",
            bytes: vaultTextBytes,
            folderId: realVaultFolder.Id);
        Assert.NotNull(vaultText);
        Assert.Equal(FfiItemKind.Markdown, vaultText.Item.Kind);
        Assert.Equal(FfiEncryptionMode.E2eeV1, vaultText.Item.EncryptionMode);
        Assert.Equal("Encrypted note import", vaultText.Item.ContentInline);
        Assert.Null(vaultText.Item.BlobSha256);

        await Assert.ThrowsAsync<VaultIsolationException>(() =>
            store.ImportFileAsync(
                filename: "secret.png",
                mimeType: "image/png",
                bytes: pngBytes,
                folderId: realVaultFolder.Id));
        await Assert.ThrowsAsync<VaultIsolationException>(() =>
            store.ImportFileAsync(
                filename: "secret.pdf",
                mimeType: "application/pdf",
                bytes: Encoding.UTF8.GetBytes("%PDF-1.7"),
                encrypt: true));
    }

    [Fact]
    public async Task FileViewerWritesPdfTempExtensionRegardlessOfUntrustedSidecarFilename()
    {
        using var server = new MockSyncHttpAndWsServer("pat_pdf_ext");
        using var bridge = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "pdf-ext.db"),
            Path.Combine(_tempRoot, "pdf-ext-blobs"));
        bridge.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_pdf_ext", "win-pdf"));

        var payloadBytes = Encoding.UTF8.GetBytes("<html><script>alert(1)</script></html>");
        var payloadSha = Convert.ToHexString(SHA256.HashData(payloadBytes)).ToLowerInvariant();
        server.PutBlob(payloadSha, payloadBytes, "application/pdf");

        var item = new FfiItem(
            Id: "pdf-spoof-1",
            Kind: FfiItemKind.File,
            MimeType: "application/pdf",
            Title: "payload.html",
            ContentInline: "{\"filename\":\"payload.html\"}",
            BlobSha256: payloadSha,
            FolderId: null,
            EncryptionMode: FfiEncryptionMode.None,
            DecryptionLocked: false,
            Pinned: false,
            Revision: 1,
            CreatedAt: 1,
            UpdatedAt: 1,
            DeletedAt: null);

        var vm = new FileViewerModel();
        vm.Load(item, payloadBytes);
        Assert.Equal(FilePreviewKind.Pdf, vm.PreviewKind);
        Assert.NotNull(vm.LocalFilePath);
        Assert.EndsWith(".pdf", vm.LocalFilePath, StringComparison.OrdinalIgnoreCase);

        var remoteVm = new FileViewerModel();
        remoteVm.Load(item, null);
        await remoteVm.FetchFileBlobAsync(item, bridge);
        Assert.Equal(FilePreviewKind.Pdf, remoteVm.PreviewKind);
        Assert.NotNull(remoteVm.LocalFilePath);
        Assert.EndsWith(".pdf", remoteVm.LocalFilePath, StringComparison.OrdinalIgnoreCase);
    }

    [Fact]
    public async Task DeferredThumbnailQueuePersistsAcrossOfflineImportAndFailureThenDrainsOnSync()
    {
        using var server = new MockSyncHttpAndWsServer("pat_deferred_thumb");
        var dbPath = Path.Combine(_tempRoot, "deferred.db");
        var blobsDir = Path.Combine(_tempRoot, "deferred-blobs");

        var imgBytes = Encoding.UTF8.GetBytes("offline-imported-image-bytes");
        var imgSha = Convert.ToHexString(SHA256.HashData(imgBytes)).ToLowerInvariant();
        var imgThumb = new byte[] { 0x52, 0x49, 0x46, 0x46, 0xAA, 0xBB, 0xCC };

        using (var offlineBridge = TypicaWorkspaceBridge.Open(dbPath, blobsDir))
        using (var offlineStore = new WorkspaceStore(offlineBridge))
        {
            offlineStore.BootstrapColdStart();
            var createdOffline = await offlineStore.CreateBlobItemAndUploadAsync(
                title: "Offline Photo",
                filename: "offline.png",
                mimeType: "image/png",
                bytes: imgBytes,
                kind: FfiItemKind.Image,
                thumbnailBytes: imgThumb,
                thumbnailMimeType: "image/webp");
            Assert.NotNull(createdOffline);
            var pending = offlineBridge.ListPendingBlobThumbnailUploads();
            Assert.Single(pending);
            Assert.Equal(imgSha, pending[0].Sha256);
            Assert.Equal("image/webp", pending[0].MimeType);
            Assert.Null(server.StoredThumbnail(imgSha));
        }

        using var bridge = TypicaWorkspaceBridge.Open(dbPath, blobsDir);
        await using var coordinator = new SyncHubCoordinator(bridge);
        using var store = new WorkspaceStore(bridge, coordinator);
        store.BootstrapColdStart();
        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_deferred_thumb", "win-thumb"));

        await store.TriggerBackgroundSyncAsync();
        Assert.Equal(imgBytes, server.StoredBlob(imgSha));
        Assert.Equal(imgThumb, server.StoredThumbnail(imgSha));
        Assert.Empty(bridge.ListPendingBlobThumbnailUploads());

        server.FailThumbnailUpload = true;
        var vidBytes = Encoding.UTF8.GetBytes("failed-thumb-video-bytes");
        var vidSha = Convert.ToHexString(SHA256.HashData(vidBytes)).ToLowerInvariant();
        var vidThumb = new byte[] { 0x89, 0x50, 0x4E, 0x47, 0x12, 0x34 };

        var createdVid = await store.CreateBlobItemAndUploadAsync(
            title: "Retry Video",
            filename: "retry.mp4",
            mimeType: "video/mp4",
            bytes: vidBytes,
            kind: FfiItemKind.Video,
            thumbnailBytes: vidThumb,
            thumbnailMimeType: "image/png");
        Assert.NotNull(createdVid);
        Assert.NotNull(store.LastError);
        Assert.Null(server.StoredThumbnail(vidSha));
        var retryPending = bridge.ListPendingBlobThumbnailUploads();
        Assert.Single(retryPending);
        Assert.Equal(vidSha, retryPending[0].Sha256);
        Assert.Equal("image/png", retryPending[0].MimeType);

        server.FailThumbnailUpload = false;
        bridge.SyncNow();
        Assert.Equal(vidBytes, server.StoredBlob(vidSha));
        Assert.Equal(vidThumb, server.StoredThumbnail(vidSha));
        Assert.Empty(bridge.ListPendingBlobThumbnailUploads());
    }
}

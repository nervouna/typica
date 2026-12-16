using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Typica.Core;
using Typica.Core.Ffi;
using Typica.Core.Share;
using Xunit;

namespace Typica.Core.Tests.Share;

public sealed class ShareIngestionTests : IDisposable
{
    private sealed class MockShareBlobUploadTransport : IShareBlobUploadTransport
    {
        public readonly Dictionary<string, byte[]> UploadedBytes = new(StringComparer.Ordinal);
        public readonly Dictionary<string, Uri> UploadedUris = new(StringComparer.Ordinal);
        public readonly HashSet<string> CommittedShas = new(StringComparer.Ordinal);
        public string? PresignUploadUrlOverride { get; set; }

        public Task<(HttpStatusCode StatusCode, string Body)> SendAsync(
            HttpMethod method,
            Uri requestUri,
            string bearerToken,
            byte[]? body,
            string? contentType,
            CancellationToken cancellationToken)
        {
            var path = requestUri.AbsolutePath;
            if (path == "/v1/blobs/presign")
            {
                using var doc = JsonDocument.Parse(body!);
                var sha = doc.RootElement.GetProperty("sha256").GetString()!;
                var uploadUrl = PresignUploadUrlOverride ?? $"/v1/blobs/upload/{sha}";
                return Task.FromResult((HttpStatusCode.OK, $"{{\"exists\":false,\"upload_url\":\"{uploadUrl}\"}}"));
            }

            if (path.StartsWith("/v1/blobs/upload/", StringComparison.Ordinal))
            {
                var sha = path["/v1/blobs/upload/".Length..];
                UploadedBytes[sha] = body ?? [];
                UploadedUris[sha] = requestUri;
                return Task.FromResult((HttpStatusCode.Created, $"{{\"sha256\":\"{sha}\",\"uploaded\":true}}"));
            }

            if (path == "/v1/blobs/commit")
            {
                using var doc = JsonDocument.Parse(body!);
                var sha = doc.RootElement.GetProperty("sha256").GetString()!;
                CommittedShas.Add(sha);
                return Task.FromResult((HttpStatusCode.Created, $"{{\"sha256\":\"{sha}\",\"committed\":true}}"));
            }

            return Task.FromResult((HttpStatusCode.NotFound, "{}"));
        }
    }

    private readonly string _tempRoot;
    private readonly StorageLocations _locations;
    private readonly TypicaWorkspaceBridge _bridge;
    private readonly ShareIngestionCoordinator _coordinator;

    public ShareIngestionTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-share-{Guid.NewGuid():N}");
        _locations = TypicaWorkspaceBridge.DefaultStorageLocations(_tempRoot);
        _bridge = TypicaWorkspaceBridge.Open(_locations);
        _coordinator = new ShareIngestionCoordinator(_bridge, Path.Combine(_tempRoot, "staged-blobs"));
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
    public void PayloadClassifierAndQuickCaptureDetectionCoverAllKinds()
    {
        Assert.Equal(FfiItemKind.Markdown, SharePayloadClassifier.ClassifyKind(null, "notes.md"));
        Assert.Equal(FfiItemKind.Plaintext, SharePayloadClassifier.ClassifyKind("text/plain", "clip.txt"));
        Assert.Equal(FfiItemKind.Json, SharePayloadClassifier.ClassifyKind("application/json", "cfg.json"));
        Assert.Equal(FfiItemKind.Jsonl, SharePayloadClassifier.ClassifyKind(null, "events.jsonl"));
        Assert.Equal(FfiItemKind.Xml, SharePayloadClassifier.ClassifyKind("application/xml", "feed.xml"));
        Assert.Equal(FfiItemKind.Html, SharePayloadClassifier.ClassifyKind("text/html", "page.html"));
        Assert.Equal(FfiItemKind.Image, SharePayloadClassifier.ClassifyKind("image/png", "photo.png"));
        Assert.Equal(FfiItemKind.Audio, SharePayloadClassifier.ClassifyKind("audio/mpeg", "memo.mp3"));
        Assert.Equal(FfiItemKind.Video, SharePayloadClassifier.ClassifyKind("video/mp4", "clip.mp4"));
        Assert.Equal(FfiItemKind.File, SharePayloadClassifier.ClassifyKind("application/pdf", "paper.pdf"));

        var detectedUrl = SharePayloadClassifier.DetectQuickCapturePayload("https://typica.dev/spec\nReading notes");
        Assert.IsType<ShareIngestionPayload.UrlPayload>(detectedUrl);

        var detectedMd = SharePayloadClassifier.DetectQuickCapturePayload("# Heading\nBody");
        Assert.IsType<ShareIngestionPayload.MarkdownPayload>(detectedMd);
    }

    [Fact]
    public void ShareIngestionWritesAllPayloadsDirectlyToSqliteOutboxAndStagedBlobDir()
    {
        var inbox = _bridge.CreateFolder("Inbox");

        var urlResult = _coordinator.Ingest(
            new ShareIngestionPayload.UrlPayload(new Uri("https://typica.dev/notes"), "Typica Notes", "Clipped from Edge"),
            folderId: inbox.Id,
            tagNames: ["shared", "web"]);
        Assert.Equal(FfiItemKind.Link, urlResult.Item.Item.Kind);
        Assert.Null(urlResult.StagedBlob);
        Assert.Contains("https://typica.dev/notes", urlResult.Item.Item.ContentInline);

        var mdResult = _coordinator.Ingest(
            new ShareIngestionPayload.MarkdownPayload("# Shared Markdown\n\nBody with 中文", "Shared Markdown"),
            folderId: inbox.Id,
            tagNames: ["markdown"]);
        Assert.Equal(FfiItemKind.Markdown, mdResult.Item.Item.Kind);

        var pngBytes = new byte[] { 0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A };
        var expectedSha = Convert.ToHexString(SHA256.HashData(pngBytes)).ToLowerInvariant();
        var imgResult = _coordinator.Ingest(
            new ShareIngestionPayload.ImagePayload(pngBytes, "shot.png", "image/png", "Window screenshot"),
            folderId: inbox.Id,
            tagNames: ["media"]);
        Assert.Equal(FfiItemKind.Image, imgResult.Item.Item.Kind);
        Assert.Equal(expectedSha, imgResult.StagedBlob?.Sha256);
        Assert.Equal(expectedSha, imgResult.Item.Item.BlobSha256);
        Assert.Equal(pngBytes, _bridge.GetCachedBlob(expectedSha));

        var jsonText = Encoding.UTF8.GetBytes("{\"hello\":\"windows\"}");
        var inlineJsonResult = _coordinator.Ingest(
            new ShareIngestionPayload.FilePayload(jsonText, "payload.json", "application/json", null));
        Assert.Equal(FfiItemKind.Json, inlineJsonResult.Item.Item.Kind);
        Assert.Null(inlineJsonResult.StagedBlob);

        var pdfBytes = Encoding.UTF8.GetBytes("%PDF-1.7\n1 0 obj");
        var pdfResult = _coordinator.Ingest(
            new ShareIngestionPayload.FilePayload(pdfBytes, "spec.pdf", "application/pdf", "Spec PDF"));
        Assert.Equal(FfiItemKind.File, pdfResult.Item.Item.Kind);
        Assert.NotNull(pdfResult.StagedBlob);

        Assert.Equal(2, _coordinator.PendingStagedBlobs().Count);
        Assert.True(_bridge.OutboxPendingCount() >= 5);
    }

    [Fact]
    public async Task BackgroundUploaderEnforcesEndpointSecurityAndCommitsStagedBlobs()
    {
        var payload = Encoding.UTF8.GetBytes("windows-staged-blob-payload");
        var expectedSha = Convert.ToHexString(SHA256.HashData(payload)).ToLowerInvariant();
        _coordinator.Ingest(new ShareIngestionPayload.FilePayload(payload, "clip.pdf", "application/pdf", null));

        var transport = new MockShareBlobUploadTransport();
        var uploader = new ShareBackgroundUploader(_coordinator, transport);

        await Assert.ThrowsAsync<EndpointValidationException>(() =>
            uploader.UploadPendingBlobsAsync("http://notes.example.com", "tok_test"));
        Assert.Single(_coordinator.PendingStagedBlobs());

        var uploaded = await uploader.UploadPendingBlobsAsync("https://notes.example.com", "tok_test");
        Assert.Equal(1, uploaded);
        Assert.Equal(payload, transport.UploadedBytes[expectedSha]);
        Assert.Contains(expectedSha, transport.CommittedShas);
        Assert.Empty(_coordinator.PendingStagedBlobs());
    }
}

using System.Diagnostics;
using System.Text;
using System.Text.Json;
using Typica.Core.Ffi;
using Typica.Core.Security;

namespace Typica.Core.Share;

public sealed class ShareIngestionCoordinator
{
    public const int InlineTextMaxBytes = 256 * 1024;
    public const string DefaultShareActor = "windows_share";

    private readonly TypicaWorkspaceBridge _bridge;
    private readonly string _stagedBlobsDirectory;
    private readonly IShareThumbnailGenerator? _thumbnailGenerator;

    public ShareIngestionCoordinator(
        TypicaWorkspaceBridge bridge,
        string stagedBlobsDirectory,
        IShareThumbnailGenerator? thumbnailGenerator = null)
    {
        _bridge = bridge ?? throw new ArgumentNullException(nameof(bridge));
        if (string.IsNullOrWhiteSpace(stagedBlobsDirectory))
        {
            throw new ArgumentException("Staged blobs directory must not be empty.", nameof(stagedBlobsDirectory));
        }
        _stagedBlobsDirectory = Path.GetFullPath(stagedBlobsDirectory);
        _thumbnailGenerator = thumbnailGenerator;
        Directory.CreateDirectory(_stagedBlobsDirectory);
    }

    public TypicaWorkspaceBridge Bridge => _bridge;

    public string StagedBlobsDirectory => _stagedBlobsDirectory;

    public bool IsVaultFolder(string? folderId)
    {
        if (string.IsNullOrWhiteSpace(folderId))
        {
            return false;
        }
        var folders = _bridge.ListFolders(includeDeleted: true);
        var byId = folders.ToDictionary(f => f.Id, StringComparer.Ordinal);
        var current = folderId;
        var visited = new HashSet<string>(StringComparer.Ordinal);
        while (!string.IsNullOrWhiteSpace(current) && visited.Add(current))
        {
            if (!byId.TryGetValue(current, out var folder))
            {
                break;
            }
            if (folder.IsVault)
            {
                return true;
            }
            current = folder.ParentId;
        }
        return false;
    }

    public ShareIngestionResult Ingest(
        ShareIngestionPayload payload,
        string? titleOverride = null,
        string? folderId = null,
        IReadOnlyList<string>? tagNames = null,
        bool pinned = false,
        bool encrypt = false)
    {
        ArgumentNullException.ThrowIfNull(payload);
        var stopwatch = Stopwatch.StartNew();
        var itemId = Guid.NewGuid().ToString("D").ToLowerInvariant();
        var effectiveTitle = string.IsNullOrWhiteSpace(titleOverride)
            ? payload.DefaultTitle
            : titleOverride.Trim();
        var isVaultTarget = encrypt || IsVaultFolder(folderId);

        FfiItemKind kind;
        string? contentInline;
        StagedShareBlobDescriptor? stagedBlob = null;

        switch (payload)
        {
            case ShareIngestionPayload.UrlPayload url:
            {
                kind = FfiItemKind.Link;
                var dict = new Dictionary<string, object?> { ["url"] = url.Url.AbsoluteUri };
                if (!string.IsNullOrWhiteSpace(url.Url.Host))
                {
                    dict["site_name"] = url.Url.Host;
                }
                if (!string.IsNullOrWhiteSpace(url.Notes))
                {
                    dict["notes"] = url.Notes.Trim();
                }
                contentInline = JsonSerializer.Serialize(dict);
                break;
            }

            case ShareIngestionPayload.MarkdownPayload md:
                kind = FfiItemKind.Markdown;
                contentInline = md.Body;
                break;

            case ShareIngestionPayload.TextPayload txt:
                kind = FfiItemKind.Plaintext;
                contentInline = txt.Body;
                break;

            case ShareIngestionPayload.ImagePayload img:
                EnsureNonVaultBlobAllowed(isVaultTarget);
                kind = FfiItemKind.Image;
                stagedBlob = StageBlob(img.Data, img.Filename, img.MimeType, itemId, (blobPath, sha) =>
                    TryGenerateImageThumbnail(img.Data, img.MimeType, sha));
                contentInline = BuildBlobMetadataJson(img.Filename, img.MimeType, img.Data.Length, stagedBlob, "caption", img.Caption);
                break;

            case ShareIngestionPayload.AudioPayload aud:
                EnsureNonVaultBlobAllowed(isVaultTarget);
                kind = FfiItemKind.Audio;
                stagedBlob = StageBlob(aud.Data, aud.Filename, aud.MimeType, itemId, null);
                contentInline = BuildBlobMetadataJson(aud.Filename, aud.MimeType, aud.Data.Length, stagedBlob, "notes", aud.Notes);
                break;

            case ShareIngestionPayload.VideoPayload vid:
                EnsureNonVaultBlobAllowed(isVaultTarget);
                kind = FfiItemKind.Video;
                stagedBlob = StageBlob(vid.Data, vid.Filename, vid.MimeType, itemId, (blobPath, sha) =>
                    TryGenerateVideoPoster(blobPath, vid.MimeType, sha));
                contentInline = BuildBlobMetadataJson(vid.Filename, vid.MimeType, vid.Data.Length, stagedBlob, "notes", vid.Notes);
                break;

            case ShareIngestionPayload.FilePayload file:
            {
                var classified = SharePayloadClassifier.ClassifyKind(file.MimeType, file.Filename);
                var isInlineTextKind = classified is
                    FfiItemKind.Json or
                    FfiItemKind.Jsonl or
                    FfiItemKind.Xml or
                    FfiItemKind.Html or
                    FfiItemKind.Markdown or
                    FfiItemKind.Plaintext;

                if (isInlineTextKind && file.Data.Length <= InlineTextMaxBytes && TryDecodeUtf8(file.Data, out var textBody))
                {
                    kind = classified;
                    contentInline = textBody;
                }
                else
                {
                    EnsureNonVaultBlobAllowed(isVaultTarget);
                    kind = FfiItemKind.File;
                    stagedBlob = StageBlob(file.Data, file.Filename, file.MimeType, itemId, null);
                    contentInline = BuildBlobMetadataJson(file.Filename, file.MimeType, file.Data.Length, stagedBlob, "notes", file.Notes);
                }
                break;
            }

            default:
                throw new NotSupportedException($"Unsupported payload type: {payload.GetType().Name}");
        }

        var create = new FfiItemCreate(
            Id: itemId,
            Kind: kind,
            Title: effectiveTitle,
            ContentInline: contentInline,
            FolderId: folderId,
            TagNames: tagNames ?? Array.Empty<string>(),
            Pinned: pinned,
            Encrypt: encrypt);

        var created = stagedBlob is not null
            ? _bridge.CreateItemWithBlob(create, stagedBlob.Sha256, stagedBlob.MimeType, DefaultShareActor)
            : _bridge.CreateItem(create, DefaultShareActor);

        if (stagedBlob is not null)
        {
            PersistStagedManifest(stagedBlob);
        }

        var pending = _bridge.OutboxPendingCount();
        stopwatch.Stop();
        return new ShareIngestionResult(created, stagedBlob, stopwatch.Elapsed.TotalMilliseconds, pending);
    }

    public IReadOnlyList<StagedShareBlobDescriptor> PendingStagedBlobs()
    {
        if (!Directory.Exists(_stagedBlobsDirectory))
        {
            return Array.Empty<StagedShareBlobDescriptor>();
        }

        var list = new List<StagedShareBlobDescriptor>();
        foreach (var path in Directory.EnumerateFiles(_stagedBlobsDirectory, "*.json"))
        {
            try
            {
                var descriptor = JsonSerializer.Deserialize<StagedShareBlobDescriptor>(File.ReadAllText(path));
                if (descriptor is not null)
                {
                    list.Add(descriptor);
                }
            }
            catch (JsonException)
            {
            }
        }
        return list.OrderBy(d => d.CreatedAtMs).ToList();
    }

    public byte[] ReadStagedBlobBytes(StagedShareBlobDescriptor descriptor)
    {
        ArgumentNullException.ThrowIfNull(descriptor);
        if (!TypicaWorkspaceBridge.IsValidSha256(descriptor.Sha256))
        {
            throw new ArgumentException("Invalid SHA-256 digest in staged descriptor.", nameof(descriptor));
        }
        var blobPath = Path.Combine(_stagedBlobsDirectory, $"{descriptor.Sha256}.blob");
        return File.ReadAllBytes(blobPath);
    }

    public GeneratedThumbnail? ReadStagedThumbnail(StagedShareBlobDescriptor descriptor)
    {
        ArgumentNullException.ThrowIfNull(descriptor);
        if (descriptor.IsEncrypted || !TypicaWorkspaceBridge.IsValidSha256(descriptor.Sha256))
        {
            return null;
        }
        if (string.IsNullOrWhiteSpace(descriptor.ThumbRelativePath))
        {
            return null;
        }
        var thumbPath = Path.Combine(_stagedBlobsDirectory, $"{descriptor.Sha256}.thumb");
        if (!File.Exists(thumbPath))
        {
            return null;
        }
        var bytes = File.ReadAllBytes(thumbPath);
        if (bytes.Length == 0)
        {
            return null;
        }
        var mime = string.IsNullOrWhiteSpace(descriptor.ThumbMimeType)
            ? "image/webp"
            : descriptor.ThumbMimeType.Trim();
        return new GeneratedThumbnail(bytes, mime);
    }

    public void MarkStagedBlobUploaded(string sha256)
    {
        if (!TypicaWorkspaceBridge.IsValidSha256(sha256))
        {
            throw new ArgumentException("Invalid SHA-256 digest.", nameof(sha256));
        }
        var manifestPath = Path.Combine(_stagedBlobsDirectory, $"{sha256}.json");
        var blobPath = Path.Combine(_stagedBlobsDirectory, $"{sha256}.blob");
        var thumbPath = Path.Combine(_stagedBlobsDirectory, $"{sha256}.thumb");
        if (File.Exists(manifestPath))
        {
            File.Delete(manifestPath);
        }
        if (File.Exists(blobPath))
        {
            File.Delete(blobPath);
        }
        if (File.Exists(thumbPath))
        {
            File.Delete(thumbPath);
        }
    }

    private StagedShareBlobDescriptor StageBlob(
        byte[] data,
        string filename,
        string mimeType,
        string itemId,
        Func<string, string, (string RelativePath, string MimeType)?>? generateThumb)
    {
        var effectiveMime = string.IsNullOrWhiteSpace(mimeType) ? "application/octet-stream" : mimeType.Trim();
        var sha256 = _bridge.RegisterLocalBlob(effectiveMime, data, pinned: true);
        var blobPath = Path.Combine(_stagedBlobsDirectory, $"{sha256}.blob");
        if (!File.Exists(blobPath))
        {
            var tempPath = Path.Combine(_stagedBlobsDirectory, $"{sha256}.{Guid.NewGuid():N}.tmp");
            File.WriteAllBytes(tempPath, data);
            File.Move(tempPath, blobPath, overwrite: true);
        }

        string? thumbRelativePath = null;
        string? thumbMimeType = null;
        if (generateThumb is not null)
        {
            var thumbInfo = generateThumb(blobPath, sha256);
            if (thumbInfo is not null)
            {
                thumbRelativePath = thumbInfo.Value.RelativePath;
                thumbMimeType = thumbInfo.Value.MimeType;
            }
        }

        return new StagedShareBlobDescriptor(
            sha256,
            effectiveMime,
            data.Length,
            $"{sha256}.blob",
            filename,
            itemId,
            DateTimeOffset.UtcNow.ToUnixTimeMilliseconds(),
            ThumbRelativePath: thumbRelativePath,
            ThumbMimeType: thumbMimeType,
            IsEncrypted: false);
    }

    private (string RelativePath, string MimeType)? TryGenerateImageThumbnail(byte[] data, string mimeType, string sha256)
    {
        if (_thumbnailGenerator is null)
        {
            return null;
        }
        try
        {
            var thumb = _thumbnailGenerator.GenerateImageThumbnail(data, mimeType);
            return thumb is { Bytes.Length: > 0 } ? PersistStagedThumbnail(sha256, thumb) : null;
        }
        catch
        {
            return null;
        }
    }

    private (string RelativePath, string MimeType)? TryGenerateVideoPoster(string videoPath, string mimeType, string sha256)
    {
        if (_thumbnailGenerator is null)
        {
            return null;
        }
        try
        {
            var thumb = _thumbnailGenerator.GenerateVideoPoster(videoPath, mimeType);
            return thumb is { Bytes.Length: > 0 } ? PersistStagedThumbnail(sha256, thumb) : null;
        }
        catch
        {
            return null;
        }
    }

    private (string RelativePath, string MimeType) PersistStagedThumbnail(string sha256, GeneratedThumbnail thumb)
    {
        var thumbPath = Path.Combine(_stagedBlobsDirectory, $"{sha256}.thumb");
        var tempPath = Path.Combine(_stagedBlobsDirectory, $"{sha256}.{Guid.NewGuid():N}.thumb.tmp");
        File.WriteAllBytes(tempPath, thumb.Bytes);
        File.Move(tempPath, thumbPath, overwrite: true);
        try
        {
            _bridge.PutCachedBlobThumbnail(sha256, thumb.Bytes);
        }
        catch
        {
        }
        var mime = string.IsNullOrWhiteSpace(thumb.MimeType) ? "image/webp" : thumb.MimeType.Trim();
        return ($"{sha256}.thumb", mime);
    }

    private void PersistStagedManifest(StagedShareBlobDescriptor descriptor)
    {
        var manifestPath = Path.Combine(_stagedBlobsDirectory, $"{descriptor.Sha256}.json");
        var tempPath = Path.Combine(_stagedBlobsDirectory, $"{descriptor.Sha256}.{Guid.NewGuid():N}.json.tmp");
        File.WriteAllText(tempPath, JsonSerializer.Serialize(descriptor));
        File.Move(tempPath, manifestPath, overwrite: true);
    }

    private static void EnsureNonVaultBlobAllowed(bool isVaultTarget)
    {
        if (isVaultTarget)
        {
            throw new VaultIsolationException("Privacy Vault items cannot stage unencrypted blobs or thumbnails.");
        }
    }

    private static string BuildBlobMetadataJson(
        string filename,
        string mimeType,
        int byteSize,
        StagedShareBlobDescriptor descriptor,
        string extraKey,
        string? extraValue)
    {
        var dict = new Dictionary<string, object?>
        {
            ["filename"] = filename,
            ["mime_type"] = mimeType,
            ["byte_size"] = byteSize,
            ["blob_sha256"] = descriptor.Sha256,
            ["staged_blob_path"] = descriptor.RelativePath
        };
        if (!string.IsNullOrWhiteSpace(extraValue))
        {
            dict[extraKey] = extraValue;
        }
        return JsonSerializer.Serialize(dict);
    }

    private static bool TryDecodeUtf8(byte[] data, out string text)
    {
        try
        {
            var utf8 = new UTF8Encoding(encoderShouldEmitUTF8Identifier: false, throwOnInvalidBytes: true);
            text = utf8.GetString(data);
            return !text.Contains('\0');
        }
        catch (DecoderFallbackException)
        {
            text = string.Empty;
            return false;
        }
    }
}

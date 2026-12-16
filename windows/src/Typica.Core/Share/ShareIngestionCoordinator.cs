using System.Diagnostics;
using System.Text;
using System.Text.Json;
using Typica.Core.Ffi;

namespace Typica.Core.Share;

public sealed class ShareIngestionCoordinator
{
    public const int InlineTextMaxBytes = 256 * 1024;
    public const string DefaultShareActor = "windows_share";

    private readonly TypicaWorkspaceBridge _bridge;
    private readonly string _stagedBlobsDirectory;

    public ShareIngestionCoordinator(TypicaWorkspaceBridge bridge, string stagedBlobsDirectory)
    {
        _bridge = bridge ?? throw new ArgumentNullException(nameof(bridge));
        if (string.IsNullOrWhiteSpace(stagedBlobsDirectory))
        {
            throw new ArgumentException("Staged blobs directory must not be empty.", nameof(stagedBlobsDirectory));
        }
        _stagedBlobsDirectory = Path.GetFullPath(stagedBlobsDirectory);
        Directory.CreateDirectory(_stagedBlobsDirectory);
    }

    public string StagedBlobsDirectory => _stagedBlobsDirectory;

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
                kind = FfiItemKind.Image;
                stagedBlob = StageBlob(img.Data, img.Filename, img.MimeType, itemId);
                contentInline = BuildBlobMetadataJson(img.Filename, img.MimeType, img.Data.Length, stagedBlob, "caption", img.Caption);
                break;

            case ShareIngestionPayload.AudioPayload aud:
                kind = FfiItemKind.Audio;
                stagedBlob = StageBlob(aud.Data, aud.Filename, aud.MimeType, itemId);
                contentInline = BuildBlobMetadataJson(aud.Filename, aud.MimeType, aud.Data.Length, stagedBlob, "notes", aud.Notes);
                break;

            case ShareIngestionPayload.VideoPayload vid:
                kind = FfiItemKind.Video;
                stagedBlob = StageBlob(vid.Data, vid.Filename, vid.MimeType, itemId);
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
                    kind = FfiItemKind.File;
                    stagedBlob = StageBlob(file.Data, file.Filename, file.MimeType, itemId);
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
        if (!IsValidSha256(descriptor.Sha256))
        {
            throw new ArgumentException("Invalid SHA-256 digest in staged descriptor.", nameof(descriptor));
        }
        var blobPath = Path.Combine(_stagedBlobsDirectory, $"{descriptor.Sha256}.blob");
        return File.ReadAllBytes(blobPath);
    }

    public void MarkStagedBlobUploaded(string sha256)
    {
        if (!IsValidSha256(sha256))
        {
            throw new ArgumentException("Invalid SHA-256 digest.", nameof(sha256));
        }
        var manifestPath = Path.Combine(_stagedBlobsDirectory, $"{sha256}.json");
        var blobPath = Path.Combine(_stagedBlobsDirectory, $"{sha256}.blob");
        if (File.Exists(manifestPath))
        {
            File.Delete(manifestPath);
        }
        if (File.Exists(blobPath))
        {
            File.Delete(blobPath);
        }
    }

    private StagedShareBlobDescriptor StageBlob(byte[] data, string filename, string mimeType, string itemId)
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

        return new StagedShareBlobDescriptor(
            sha256,
            effectiveMime,
            data.Length,
            $"{sha256}.blob",
            filename,
            itemId,
            DateTimeOffset.UtcNow.ToUnixTimeMilliseconds());
    }

    private void PersistStagedManifest(StagedShareBlobDescriptor descriptor)
    {
        var manifestPath = Path.Combine(_stagedBlobsDirectory, $"{descriptor.Sha256}.json");
        var tempPath = Path.Combine(_stagedBlobsDirectory, $"{descriptor.Sha256}.{Guid.NewGuid():N}.json.tmp");
        File.WriteAllText(tempPath, JsonSerializer.Serialize(descriptor));
        File.Move(tempPath, manifestPath, overwrite: true);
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

    private static bool IsValidSha256(string value)
    {
        if (string.IsNullOrEmpty(value) || value.Length != 64)
        {
            return false;
        }
        foreach (var ch in value)
        {
            var isHexDigit = (ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'f');
            if (!isHexDigit)
            {
                return false;
            }
        }
        return true;
    }
}

using System.Globalization;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using Typica.Core.Ffi;

namespace Typica.Core.Viewers;

public sealed class ViewerDraftSyncCoordinator
{
    private string? _pendingModelDraft;
    private string? _loadedBaselineDraft;

    public void RecordLoadedBaseline(string serialized)
    {
        _pendingModelDraft = null;
        _loadedBaselineDraft = serialized;
    }

    public string PushModelDraft(string serialized, string currentSourceText)
    {
        if (_loadedBaselineDraft is not null && string.Equals(serialized, _loadedBaselineDraft, StringComparison.Ordinal))
        {
            return currentSourceText;
        }
        _loadedBaselineDraft = null;
        if (string.Equals(serialized, currentSourceText, StringComparison.Ordinal))
        {
            return currentSourceText;
        }
        _pendingModelDraft = serialized;
        return serialized;
    }

    public bool ShouldReloadForSourceTextChange(string newValue)
    {
        if (_pendingModelDraft is { } pending)
        {
            _pendingModelDraft = null;
            if (string.Equals(pending, newValue, StringComparison.Ordinal))
            {
                return false;
            }
        }
        return true;
    }

    public void Reset()
    {
        _pendingModelDraft = null;
        _loadedBaselineDraft = null;
    }
}

public static class BlobPreviewTempStore
{
    public static string FileExtensionForMime(string mimeType, string? filename = null)
    {
        if (!string.IsNullOrWhiteSpace(filename))
        {
            var ext = Path.GetExtension(filename).TrimStart('.');
            if (!string.IsNullOrEmpty(ext))
            {
                return ext;
            }
        }

        return (mimeType ?? string.Empty).ToLowerInvariant() switch
        {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/webp" => "webp",
            "image/heic" => "heic",
            "image/gif" => "gif",
            "image/svg+xml" => "svg",
            "audio/m4a" or "audio/mp4" => "m4a",
            "audio/mpeg" => "mp3",
            "audio/wav" => "wav",
            "audio/ogg" => "ogg",
            "video/mp4" => "mp4",
            "video/quicktime" => "mov",
            "video/webm" => "webm",
            "application/pdf" => "pdf",
            "text/csv" => "csv",
            "text/tab-separated-values" => "tsv",
            _ => "bin"
        };
    }

    public static string? WriteCachedFile(byte[] bytes, string itemId, string extension)
    {
        try
        {
            var dir = Path.Combine(Path.GetTempPath(), "typica-blob-preview");
            Directory.CreateDirectory(dir);
            var safeId = string.Concat(itemId.Select(ch => Path.GetInvalidFileNameChars().Contains(ch) ? '_' : ch));
            var safeExt = string.IsNullOrWhiteSpace(extension) ? "bin" : extension.TrimStart('.');
            var target = Path.Combine(dir, $"{safeId}.{safeExt}");
            File.WriteAllBytes(target, bytes);
            return target;
        }
        catch
        {
            return null;
        }
    }
}

public sealed class ImageViewerModel
{
    private static readonly HashSet<string> KnownKeys = new(StringComparer.Ordinal)
    {
        "caption", "alt", "alt_text", "ocr_text", "ocr", "url", "blob_url"
    };

    private readonly Dictionary<string, JsonNode?> _extraFields = new(StringComparer.Ordinal);
    private string? _activeItemId;
    private string? _activeBlobSha256;

    public double ZoomScale { get; private set; } = 1.0;
    public string Caption { get; set; } = string.Empty;
    public string AltText { get; set; } = string.Empty;
    public string OcrText { get; set; } = string.Empty;
    public Uri? SourceUrl { get; set; }
    public string MimeType { get; private set; } = "image/png";
    public string? BlobSha256 { get; private set; }
    public byte[]? ImageBytes { get; private set; }
    public byte[]? ThumbnailBytes { get; private set; }
    public bool IsThumbnailFromLocalCache { get; private set; }
    public bool IsLoadingThumbnail { get; private set; }
    public bool IsFetchingFullImage { get; private set; }
    public string? FetchError { get; private set; }

    public void Load(FfiItem item, byte[]? cachedBlobBytes, string? contentOverride = null)
    {
        var isProtected = item.EncryptionMode == FfiEncryptionMode.E2eeV1 || item.DecryptionLocked;
        var sameTarget = !isProtected
            && string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)
            && string.Equals(_activeBlobSha256, item.BlobSha256, StringComparison.Ordinal);
        _activeItemId = item.Id;
        _activeBlobSha256 = item.BlobSha256;
        MimeType = item.MimeType;
        BlobSha256 = item.BlobSha256;
        ImageBytes = cachedBlobBytes;
        if (!sameTarget)
        {
            ThumbnailBytes = null;
            IsThumbnailFromLocalCache = false;
            IsLoadingThumbnail = false;
            IsFetchingFullImage = false;
            FetchError = null;
        }
        _extraFields.Clear();

        var raw = contentOverride ?? item.ContentInline ?? string.Empty;
        var trimmed = raw.Trim();
        if (trimmed.StartsWith('{'))
        {
            try
            {
                if (JsonNode.Parse(trimmed) is JsonObject obj)
                {
                    Caption = obj["caption"]?.GetValue<string>() ?? string.Empty;
                    AltText = obj["alt"]?.GetValue<string>() ?? obj["alt_text"]?.GetValue<string>() ?? string.Empty;
                    OcrText = obj["ocr_text"]?.GetValue<string>() ?? obj["ocr"]?.GetValue<string>() ?? string.Empty;
                    var rawUrl = obj["url"]?.GetValue<string>() ?? obj["blob_url"]?.GetValue<string>();
                    SourceUrl = Uri.TryCreate(rawUrl, UriKind.Absolute, out var parsed) ? parsed : null;

                    foreach (var kv in obj)
                    {
                        if (!KnownKeys.Contains(kv.Key))
                        {
                            _extraFields[kv.Key] = kv.Value?.DeepClone();
                        }
                    }
                    return;
                }
            }
            catch (JsonException)
            {
            }
        }

        if ((trimmed.StartsWith("http://", StringComparison.OrdinalIgnoreCase) ||
             trimmed.StartsWith("https://", StringComparison.OrdinalIgnoreCase)) &&
            Uri.TryCreate(trimmed, UriKind.Absolute, out var uri))
        {
            SourceUrl = uri;
            Caption = string.Empty;
        }
        else
        {
            SourceUrl = null;
            Caption = raw;
        }

        AltText = string.Empty;
        OcrText = string.Empty;
    }

    public void ZoomIn() => ZoomScale = Math.Min(8.0, ZoomScale * 1.25);

    public void ZoomOut() => ZoomScale = Math.Max(0.25, ZoomScale / 1.25);

    public void ResetZoom() => ZoomScale = 1.0;

    public string SerializedContentInline()
    {
        var obj = new JsonObject();
        foreach (var kv in _extraFields)
        {
            obj[kv.Key] = kv.Value?.DeepClone();
        }
        if (!string.IsNullOrEmpty(Caption))
        {
            obj["caption"] = Caption;
        }
        if (!string.IsNullOrEmpty(AltText))
        {
            obj["alt"] = AltText;
        }
        if (!string.IsNullOrEmpty(OcrText))
        {
            obj["ocr_text"] = OcrText;
        }
        if (SourceUrl is not null)
        {
            obj["url"] = SourceUrl.AbsoluteUri;
        }
        return obj.ToJsonString(new JsonSerializerOptions { WriteIndented = true });
    }

    public async Task LoadThumbnailAsync(
        FfiItem item,
        TypicaWorkspaceBridge? bridge,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(item);
        _activeItemId = item.Id;
        _activeBlobSha256 = item.BlobSha256;
        if (item.EncryptionMode == FfiEncryptionMode.E2eeV1 || item.DecryptionLocked)
        {
            ThumbnailBytes = null;
            IsThumbnailFromLocalCache = false;
            return;
        }
        if (bridge is null || string.IsNullOrWhiteSpace(item.BlobSha256))
        {
            return;
        }
        IsLoadingThumbnail = true;
        try
        {
            var result = await bridge.LoadBlobThumbnailAsync(item.BlobSha256, cancellationToken)
                .ConfigureAwait(false);
            if (cancellationToken.IsCancellationRequested
                || !string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)
                || !string.Equals(_activeBlobSha256, item.BlobSha256, StringComparison.Ordinal))
            {
                return;
            }
            if (result is not null)
            {
                ThumbnailBytes = result.Bytes;
                IsThumbnailFromLocalCache = result.FromCache;
            }
        }
        catch (OperationCanceledException)
        {
        }
        catch
        {
        }
        finally
        {
            if (string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)
                && string.Equals(_activeBlobSha256, item.BlobSha256, StringComparison.Ordinal))
            {
                IsLoadingThumbnail = false;
            }
        }
    }

    public async Task FetchFullImageAsync(
        FfiItem item,
        TypicaWorkspaceBridge? bridge,
        bool pinned = false,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(item);
        _activeItemId = item.Id;
        _activeBlobSha256 = item.BlobSha256;
        if (item.EncryptionMode == FfiEncryptionMode.E2eeV1 || item.DecryptionLocked)
        {
            FetchError = "Privacy Vault items cannot fetch unencrypted blobs from remote routes.";
            return;
        }
        if (bridge is null || string.IsNullOrWhiteSpace(item.BlobSha256))
        {
            return;
        }
        IsFetchingFullImage = true;
        FetchError = null;
        try
        {
            var data = await bridge.FetchBlobAsync(item.BlobSha256, pinned, cancellationToken)
                .ConfigureAwait(false);
            if (cancellationToken.IsCancellationRequested
                || !string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)
                || !string.Equals(_activeBlobSha256, item.BlobSha256, StringComparison.Ordinal))
            {
                return;
            }
            ImageBytes = data;
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex)
        {
            if (string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)
                && string.Equals(_activeBlobSha256, item.BlobSha256, StringComparison.Ordinal))
            {
                FetchError = ex.Message;
            }
        }
        finally
        {
            if (string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)
                && string.Equals(_activeBlobSha256, item.BlobSha256, StringComparison.Ordinal))
            {
                IsFetchingFullImage = false;
            }
        }
    }
}

public sealed record MediaTranscriptSegment(
    int Index,
    double TimestampSeconds,
    string FormattedTimestamp,
    string Text
);

public sealed class MediaViewerModel
{
    private readonly Dictionary<string, JsonNode?> _extraFields = new(StringComparer.Ordinal);
    private string _urlFieldKey = "url";
    private string? _posterFieldKey;
    private string _transcriptText = string.Empty;
    private string? _activeItemId;
    private string? _activeBlobSha256;

    public MediaViewerModel(FfiItemKind kind)
    {
        Kind = kind;
    }

    public FfiItemKind Kind { get; }
    public Uri? SourceUrl { get; private set; }
    public Uri? PlaybackUri { get; private set; }
    public Uri? PosterUrl { get; private set; }
    public bool IsUsingLocalCache { get; private set; }
    public byte[]? PosterImageBytes { get; private set; }
    public bool IsPosterFromLocalCache { get; private set; }
    public bool IsLoadingPoster { get; private set; }
    public bool IsFetchingMediaBlob { get; private set; }
    public string? PlaybackError { get; private set; }
    public double CurrentTimeSeconds { get; private set; }
    public double DurationSeconds { get; private set; }
    public double PlaybackRate { get; set; } = 1.0;
    public string NotesText { get; set; } = string.Empty;
    public IReadOnlyList<MediaTranscriptSegment> Segments { get; private set; } = Array.Empty<MediaTranscriptSegment>();

    public string TranscriptText
    {
        get => _transcriptText;
        set
        {
            _transcriptText = value ?? string.Empty;
            Segments = ParseTranscriptSegments(_transcriptText);
        }
    }

    public void Load(FfiItem item, TypicaWorkspaceBridge? bridge, string? contentOverride = null)
    {
        var isProtected = item.EncryptionMode == FfiEncryptionMode.E2eeV1 || item.DecryptionLocked;
        var sameTarget = !isProtected
            && string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)
            && string.Equals(_activeBlobSha256, item.BlobSha256, StringComparison.Ordinal);
        _activeItemId = item.Id;
        _activeBlobSha256 = item.BlobSha256;
        _extraFields.Clear();
        SourceUrl = null;
        PlaybackUri = null;
        PosterUrl = null;
        _urlFieldKey = "url";
        _posterFieldKey = null;
        DurationSeconds = 0;
        IsUsingLocalCache = false;
        PlaybackError = null;
        if (!sameTarget)
        {
            PosterImageBytes = null;
            IsPosterFromLocalCache = false;
            IsLoadingPoster = false;
            IsFetchingMediaBlob = false;
        }

        var raw = contentOverride ?? item.ContentInline ?? string.Empty;
        var trimmed = raw.Trim();
        var parsedObject = false;
        if (trimmed.StartsWith('{'))
        {
            try
            {
                if (JsonNode.Parse(trimmed) is JsonObject obj)
                {
                    parsedObject = true;
                    _transcriptText = obj["transcript"]?.GetValue<string>() ?? string.Empty;
                    NotesText = obj["notes"]?.GetValue<string>() ?? string.Empty;
                    if (obj["duration"] is JsonValue durVal && durVal.TryGetValue<double>(out var dur))
                    {
                        DurationSeconds = dur;
                    }
                    if (obj["url"]?.GetValue<string>() is { } urlStr && Uri.TryCreate(urlStr, UriKind.Absolute, out var u1))
                    {
                        SourceUrl = u1;
                        _urlFieldKey = "url";
                    }
                    else if (obj["stream_url"]?.GetValue<string>() is { } streamStr && Uri.TryCreate(streamStr, UriKind.Absolute, out var u2))
                    {
                        SourceUrl = u2;
                        _urlFieldKey = "stream_url";
                    }
                    if (obj["poster_url"]?.GetValue<string>() is { } posterStr && Uri.TryCreate(posterStr, UriKind.Absolute, out var p1))
                    {
                        PosterUrl = p1;
                        _posterFieldKey = "poster_url";
                    }
                    else if (obj["thumb_url"]?.GetValue<string>() is { } thumbStr && Uri.TryCreate(thumbStr, UriKind.Absolute, out var p2))
                    {
                        PosterUrl = p2;
                        _posterFieldKey = "thumb_url";
                    }
                    PlaybackUri = SourceUrl;

                    foreach (var kv in obj)
                    {
                        if (kv.Key is not ("transcript" or "notes" or "duration")
                            && kv.Key != _urlFieldKey
                            && kv.Key != _posterFieldKey)
                        {
                            _extraFields[kv.Key] = kv.Value?.DeepClone();
                        }
                    }
                }
            }
            catch (JsonException)
            {
            }
        }

        if (!parsedObject)
        {
            if ((trimmed.StartsWith("http://", StringComparison.OrdinalIgnoreCase) ||
                 trimmed.StartsWith("https://", StringComparison.OrdinalIgnoreCase)) &&
                Uri.TryCreate(trimmed, UriKind.Absolute, out var uri))
            {
                SourceUrl = uri;
                PlaybackUri = uri;
                _transcriptText = string.Empty;
                NotesText = string.Empty;
            }
            else
            {
                _transcriptText = raw;
                NotesText = string.Empty;
            }
        }

        if (!string.IsNullOrWhiteSpace(item.BlobSha256) &&
            bridge?.GetCachedBlob(item.BlobSha256) is { } cachedBytes)
        {
            var ext = BlobPreviewTempStore.FileExtensionForMime(item.MimeType);
            if (BlobPreviewTempStore.WriteCachedFile(cachedBytes, item.Id, ext) is { } localPath)
            {
                PlaybackUri = new Uri(localPath);
                IsUsingLocalCache = true;
            }
        }

        Segments = ParseTranscriptSegments(_transcriptText);
    }

    public void Seek(double seconds) => CurrentTimeSeconds = Math.Max(0, seconds);

    public void InsertTimestampAtCurrentTime()
    {
        var stamp = FormatTimestamp(CurrentTimeSeconds);
        if (string.IsNullOrWhiteSpace(_transcriptText))
        {
            TranscriptText = $"[{stamp}] ";
        }
        else
        {
            var suffix = _transcriptText.EndsWith('\n') ? string.Empty : "\n";
            TranscriptText = $"{_transcriptText}{suffix}[{stamp}] ";
        }
    }

    public static string BuildHttpRangeHeaderValue(long startByte, long? endByte = null)
    {
        var safeStart = Math.Max(0L, startByte);
        return endByte is { } end && end >= safeStart
            ? $"bytes={safeStart}-{end}"
            : $"bytes={safeStart}-";
    }

    public string SerializedContentInline()
    {
        var obj = new JsonObject();
        foreach (var kv in _extraFields)
        {
            obj[kv.Key] = kv.Value?.DeepClone();
        }
        if (SourceUrl is not null && !SourceUrl.IsFile)
        {
            obj[_urlFieldKey] = SourceUrl.AbsoluteUri;
        }
        if (PosterUrl is not null && _posterFieldKey is not null)
        {
            obj[_posterFieldKey] = PosterUrl.AbsoluteUri;
        }
        if (!string.IsNullOrEmpty(_transcriptText))
        {
            obj["transcript"] = _transcriptText;
        }
        if (!string.IsNullOrEmpty(NotesText))
        {
            obj["notes"] = NotesText;
        }
        if (DurationSeconds > 0)
        {
            obj["duration"] = DurationSeconds;
        }
        return obj.ToJsonString(new JsonSerializerOptions { WriteIndented = true });
    }

    public async Task LoadPosterThumbnailAsync(
        FfiItem item,
        TypicaWorkspaceBridge? bridge,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(item);
        _activeItemId = item.Id;
        _activeBlobSha256 = item.BlobSha256;
        if (item.EncryptionMode == FfiEncryptionMode.E2eeV1 || item.DecryptionLocked)
        {
            PosterImageBytes = null;
            IsPosterFromLocalCache = false;
            return;
        }
        if (bridge is null || string.IsNullOrWhiteSpace(item.BlobSha256))
        {
            return;
        }
        IsLoadingPoster = true;
        try
        {
            var result = await bridge.LoadBlobThumbnailAsync(item.BlobSha256, cancellationToken)
                .ConfigureAwait(false);
            if (cancellationToken.IsCancellationRequested
                || !string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)
                || !string.Equals(_activeBlobSha256, item.BlobSha256, StringComparison.Ordinal))
            {
                return;
            }
            if (result is not null)
            {
                PosterImageBytes = result.Bytes;
                IsPosterFromLocalCache = result.FromCache;
            }
        }
        catch (OperationCanceledException)
        {
        }
        catch
        {
        }
        finally
        {
            if (string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)
                && string.Equals(_activeBlobSha256, item.BlobSha256, StringComparison.Ordinal))
            {
                IsLoadingPoster = false;
            }
        }
    }

    public async Task FetchMediaBlobAsync(
        FfiItem item,
        TypicaWorkspaceBridge? bridge,
        bool pinned = true,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(item);
        _activeItemId = item.Id;
        _activeBlobSha256 = item.BlobSha256;
        if (item.EncryptionMode == FfiEncryptionMode.E2eeV1 || item.DecryptionLocked)
        {
            PlaybackError = "Privacy Vault items cannot fetch unencrypted blobs from remote routes.";
            return;
        }
        if (bridge is null || string.IsNullOrWhiteSpace(item.BlobSha256))
        {
            return;
        }
        IsFetchingMediaBlob = true;
        PlaybackError = null;
        try
        {
            var data = await bridge.FetchBlobAsync(item.BlobSha256, pinned, cancellationToken)
                .ConfigureAwait(false);
            if (cancellationToken.IsCancellationRequested
                || !string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)
                || !string.Equals(_activeBlobSha256, item.BlobSha256, StringComparison.Ordinal))
            {
                return;
            }
            var ext = BlobPreviewTempStore.FileExtensionForMime(item.MimeType);
            if (BlobPreviewTempStore.WriteCachedFile(data, item.Id, ext) is { } localPath)
            {
                PlaybackUri = new Uri(localPath);
                IsUsingLocalCache = true;
            }
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex)
        {
            if (string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)
                && string.Equals(_activeBlobSha256, item.BlobSha256, StringComparison.Ordinal))
            {
                PlaybackError = ex.Message;
            }
        }
        finally
        {
            if (string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)
                && string.Equals(_activeBlobSha256, item.BlobSha256, StringComparison.Ordinal))
            {
                IsFetchingMediaBlob = false;
            }
        }
    }

    public static string FormatTimestamp(double seconds)
    {
        var total = (long)Math.Floor(Math.Max(0.0, seconds));
        var hrs = total / 3600;
        var mins = (total % 3600) / 60;
        var secs = total % 60;
        return hrs > 0
            ? $"{hrs:D2}:{mins:D2}:{secs:D2}"
            : $"{mins:D2}:{secs:D2}";
    }

    public static IReadOnlyList<MediaTranscriptSegment> ParseTranscriptSegments(string text)
    {
        if (string.IsNullOrEmpty(text))
        {
            return Array.Empty<MediaTranscriptSegment>();
        }

        var segments = new List<MediaTranscriptSegment>();
        var lines = text.Replace("\r\n", "\n", StringComparison.Ordinal).Split('\n');
        for (var i = 0; i < lines.Length; i++)
        {
            var trimmed = lines[i].Trim();
            if (!trimmed.StartsWith('['))
            {
                continue;
            }
            var closeIdx = trimmed.IndexOf(']');
            if (closeIdx <= 1)
            {
                continue;
            }
            var stamp = trimmed[1..closeIdx];
            if (TryParseTimestampSeconds(stamp, out var seconds))
            {
                var body = trimmed[(closeIdx + 1)..].Trim();
                segments.Add(new MediaTranscriptSegment(i, seconds, stamp, body));
            }
        }
        return segments;
    }

    private static bool TryParseTimestampSeconds(string raw, out double seconds)
    {
        seconds = 0;
        var parts = raw.Split(':');
        if (parts.Length is < 2 or > 3)
        {
            return false;
        }
        var nums = new double[parts.Length];
        for (var i = 0; i < parts.Length; i++)
        {
            if (!double.TryParse(parts[i], NumberStyles.Float, CultureInfo.InvariantCulture, out nums[i]))
            {
                return false;
            }
        }
        seconds = parts.Length == 2
            ? nums[0] * 60.0 + nums[1]
            : nums[0] * 3600.0 + nums[1] * 60.0 + nums[2];
        return true;
    }
}

public sealed record CsvTableData(
    IReadOnlyList<string> Headers,
    IReadOnlyList<IReadOnlyList<string>> Rows
);

public static class CsvTableParser
{
    public static CsvTableData Parse(string text, char delimiter = ',')
    {
        var normalized = (text ?? string.Empty)
            .Replace("\r\n", "\n", StringComparison.Ordinal)
            .Replace('\r', '\n');
        var allRows = new List<List<string>>();
        var currentRow = new List<string>();
        var field = new StringBuilder();
        var inQuotes = false;

        for (var i = 0; i < normalized.Length; i++)
        {
            var ch = normalized[i];
            if (inQuotes)
            {
                if (ch == '"')
                {
                    if (i + 1 < normalized.Length && normalized[i + 1] == '"')
                    {
                        field.Append('"');
                        i++;
                    }
                    else
                    {
                        inQuotes = false;
                    }
                }
                else
                {
                    field.Append(ch);
                }
            }
            else if (ch == '"')
            {
                inQuotes = true;
            }
            else if (ch == delimiter)
            {
                currentRow.Add(field.ToString());
                field.Clear();
            }
            else if (ch == '\n')
            {
                currentRow.Add(field.ToString());
                field.Clear();
                if (!(currentRow.Count == 1 && currentRow[0].Length == 0))
                {
                    allRows.Add(currentRow);
                    currentRow = new List<string>();
                }
                else
                {
                    currentRow.Clear();
                }
            }
            else
            {
                field.Append(ch);
            }
        }

        if (field.Length > 0 || currentRow.Count > 0)
        {
            currentRow.Add(field.ToString());
            allRows.Add(currentRow);
        }

        if (allRows.Count == 0)
        {
            return new CsvTableData(Array.Empty<string>(), Array.Empty<IReadOnlyList<string>>());
        }

        return new CsvTableData(allRows[0], allRows.Skip(1).Cast<IReadOnlyList<string>>().ToList());
    }
}

public enum FilePreviewKind
{
    Pdf,
    Csv,
    Text,
    Binary
}

public sealed class FileViewerModel
{
    private readonly Dictionary<string, JsonNode?> _extraFields = new(StringComparer.Ordinal);
    private string? _activeItemId;
    private string? _activeBlobSha256;
    private bool _hasLoadedTarget;

    public FilePreviewKind PreviewKind { get; private set; } = FilePreviewKind.Binary;
    public string Filename { get; set; } = string.Empty;
    public string MimeType { get; private set; } = "application/octet-stream";
    public ulong ByteSize { get; private set; }
    public string NotesText { get; set; } = string.Empty;
    public CsvTableData? CsvData { get; private set; }
    public string? TextPreview { get; private set; }
    public string? LocalFilePath { get; private set; }
    public bool IsFetchingFileBlob { get; private set; }
    public string? FetchError { get; private set; }

    public void Load(
        FfiItem item,
        byte[]? cachedBlobBytes,
        string? mimeTypeOverride = null,
        string? contentOverride = null)
    {
        var isProtected = item.EncryptionMode == FfiEncryptionMode.E2eeV1 || item.DecryptionLocked;
        var sameTarget = !isProtected
            && string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)
            && string.Equals(_activeBlobSha256, item.BlobSha256, StringComparison.Ordinal);
        _activeItemId = item.Id;
        _activeBlobSha256 = item.BlobSha256;
        _hasLoadedTarget = true;
        if (!sameTarget)
        {
            IsFetchingFileBlob = false;
            FetchError = null;
        }
        var effectiveMime = (mimeTypeOverride ?? item.MimeType ?? "application/octet-stream").ToLowerInvariant();
        MimeType = effectiveMime;
        _extraFields.Clear();

        var raw = contentOverride ?? item.ContentInline ?? string.Empty;
        var trimmed = raw.Trim();
        var isSidecar = false;
        if (trimmed.StartsWith('{'))
        {
            try
            {
                if (JsonNode.Parse(trimmed) is JsonObject obj)
                {
                    isSidecar = true;
                    Filename = obj["filename"]?.GetValue<string>() ?? item.Title;
                    NotesText = obj["notes"]?.GetValue<string>() ?? string.Empty;
                    foreach (var kv in obj)
                    {
                        if (kv.Key is not ("filename" or "notes"))
                        {
                            _extraFields[kv.Key] = kv.Value?.DeepClone();
                        }
                    }
                }
            }
            catch (JsonException)
            {
            }
        }

        if (!isSidecar)
        {
            Filename = item.Title;
            NotesText = raw;
        }

        byte[]? effectiveBytes = cachedBlobBytes;
        if (effectiveBytes is null && !isSidecar && !string.IsNullOrEmpty(raw))
        {
            effectiveBytes = Encoding.UTF8.GetBytes(raw);
        }

        ApplyBlobPreview(item.Id, effectiveMime, effectiveBytes);
    }

    private void ApplyBlobPreview(string itemId, string effectiveMime, byte[]? effectiveBytes)
    {
        CsvData = null;
        TextPreview = null;
        LocalFilePath = null;
        ByteSize = effectiveBytes is null ? 0UL : (ulong)effectiveBytes.Length;

        var lowerName = Filename.ToLowerInvariant();
        if (effectiveMime == "application/pdf" || lowerName.EndsWith(".pdf", StringComparison.Ordinal))
        {
            PreviewKind = FilePreviewKind.Pdf;
        }
        else if (effectiveMime.Contains("csv", StringComparison.Ordinal) ||
                 effectiveMime.Contains("tab-separated", StringComparison.Ordinal) ||
                 lowerName.EndsWith(".csv", StringComparison.Ordinal) ||
                 lowerName.EndsWith(".tsv", StringComparison.Ordinal))
        {
            PreviewKind = FilePreviewKind.Csv;
            if (effectiveBytes is not null)
            {
                var text = Encoding.UTF8.GetString(effectiveBytes);
                var delim = (effectiveMime.Contains("tab-separated", StringComparison.Ordinal) ||
                             lowerName.EndsWith(".tsv", StringComparison.Ordinal))
                    ? '\t'
                    : ',';
                CsvData = CsvTableParser.Parse(text, delim);
            }
        }
        else if (effectiveBytes is not null && TryDecodeUtf8Text(effectiveBytes, out var decodedText))
        {
            PreviewKind = FilePreviewKind.Text;
            TextPreview = decodedText;
        }
        else
        {
            PreviewKind = FilePreviewKind.Binary;
        }

        if (effectiveBytes is not null)
        {
            var ext = PreviewKind == FilePreviewKind.Pdf
                ? "pdf"
                : BlobPreviewTempStore.FileExtensionForMime(effectiveMime, Filename);
            LocalFilePath = BlobPreviewTempStore.WriteCachedFile(effectiveBytes, itemId, ext);
        }
    }

    public string SerializedContentInline()
    {
        var obj = new JsonObject();
        foreach (var kv in _extraFields)
        {
            obj[kv.Key] = kv.Value?.DeepClone();
        }
        if (!string.IsNullOrEmpty(Filename))
        {
            obj["filename"] = Filename;
        }
        if (!string.IsNullOrEmpty(NotesText))
        {
            obj["notes"] = NotesText;
        }
        return obj.ToJsonString(new JsonSerializerOptions { WriteIndented = true });
    }

    public async Task FetchFileBlobAsync(
        FfiItem item,
        TypicaWorkspaceBridge? bridge,
        bool pinned = true,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(item);
        var isProtected = item.EncryptionMode == FfiEncryptionMode.E2eeV1 || item.DecryptionLocked;
        if (!isProtected && (!_hasLoadedTarget || !string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)))
        {
            Load(item, null);
        }
        _activeItemId = item.Id;
        _activeBlobSha256 = item.BlobSha256;
        if (isProtected)
        {
            FetchError = "Privacy Vault items cannot fetch unencrypted blobs from remote routes.";
            return;
        }
        if (bridge is null || string.IsNullOrWhiteSpace(item.BlobSha256))
        {
            return;
        }
        IsFetchingFileBlob = true;
        FetchError = null;
        try
        {
            var data = await bridge.FetchBlobAsync(item.BlobSha256, pinned, cancellationToken)
                .ConfigureAwait(false);
            if (cancellationToken.IsCancellationRequested
                || !string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)
                || !string.Equals(_activeBlobSha256, item.BlobSha256, StringComparison.Ordinal))
            {
                return;
            }
            ApplyBlobPreview(item.Id, MimeType, data);
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex)
        {
            if (string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)
                && string.Equals(_activeBlobSha256, item.BlobSha256, StringComparison.Ordinal))
            {
                FetchError = ex.Message;
            }
        }
        finally
        {
            if (string.Equals(_activeItemId, item.Id, StringComparison.Ordinal)
                && string.Equals(_activeBlobSha256, item.BlobSha256, StringComparison.Ordinal))
            {
                IsFetchingFileBlob = false;
            }
        }
    }

    private static bool TryDecodeUtf8Text(byte[] bytes, out string text)
    {
        try
        {
            var utf8 = new UTF8Encoding(encoderShouldEmitUTF8Identifier: false, throwOnInvalidBytes: true);
            text = utf8.GetString(bytes);
            return !text.Contains('\0');
        }
        catch (DecoderFallbackException)
        {
            text = string.Empty;
            return false;
        }
    }
}

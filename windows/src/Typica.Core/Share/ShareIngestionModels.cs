using Typica.Core.Ffi;

namespace Typica.Core.Share;

public abstract record ShareIngestionPayload
{
    public sealed record UrlPayload(Uri Url, string? Title = null, string? Notes = null) : ShareIngestionPayload;
    public sealed record MarkdownPayload(string Body, string? Title = null) : ShareIngestionPayload;
    public sealed record TextPayload(string Body, string? Title = null) : ShareIngestionPayload;
    public sealed record ImagePayload(byte[] Data, string Filename, string MimeType, string? Caption = null) : ShareIngestionPayload;
    public sealed record AudioPayload(byte[] Data, string Filename, string MimeType, string? Notes = null) : ShareIngestionPayload;
    public sealed record VideoPayload(byte[] Data, string Filename, string MimeType, string? Notes = null) : ShareIngestionPayload;
    public sealed record FilePayload(byte[] Data, string Filename, string MimeType, string? Notes = null) : ShareIngestionPayload;

    public string DefaultTitle => this switch
    {
        UrlPayload u when !string.IsNullOrWhiteSpace(u.Title) => u.Title.Trim(),
        UrlPayload u => string.IsNullOrEmpty(u.Url.Host) ? u.Url.AbsoluteUri : u.Url.Host,
        MarkdownPayload m when !string.IsNullOrWhiteSpace(m.Title) => m.Title.Trim(),
        MarkdownPayload m => FirstNonEmptyLine(m.Body, "Shared Markdown"),
        TextPayload t when !string.IsNullOrWhiteSpace(t.Title) => t.Title.Trim(),
        TextPayload t => FirstNonEmptyLine(t.Body, "Shared Note"),
        ImagePayload img => string.IsNullOrWhiteSpace(img.Filename) ? "Shared Image" : img.Filename,
        AudioPayload aud => string.IsNullOrWhiteSpace(aud.Filename) ? "Shared Audio" : aud.Filename,
        VideoPayload vid => string.IsNullOrWhiteSpace(vid.Filename) ? "Shared Video" : vid.Filename,
        FilePayload f => string.IsNullOrWhiteSpace(f.Filename) ? "Shared File" : f.Filename,
        _ => "Shared Item"
    };

    private static string FirstNonEmptyLine(string text, string fallback)
    {
        var line = (text ?? string.Empty)
            .Replace("\r\n", "\n", StringComparison.Ordinal)
            .Split('\n')
            .Select(l => l.Trim().TrimStart('#', ' '))
            .FirstOrDefault(l => !string.IsNullOrEmpty(l));
        if (string.IsNullOrEmpty(line))
        {
            return fallback;
        }
        return line.Length > 80 ? line[..80] : line;
    }
}

public sealed record StagedShareBlobDescriptor(
    string Sha256,
    string MimeType,
    int ByteSize,
    string RelativePath,
    string Filename,
    string ItemId,
    long CreatedAtMs
);

public sealed record ShareIngestionResult(
    FfiItemDetail Item,
    StagedShareBlobDescriptor? StagedBlob,
    double ElapsedMilliseconds,
    ulong OutboxPendingCount
);

public static class SharePayloadClassifier
{
    public static FfiItemKind ClassifyKind(string? mimeType, string? filename)
    {
        var ext = string.IsNullOrWhiteSpace(filename)
            ? string.Empty
            : Path.GetExtension(filename).TrimStart('.').ToLowerInvariant();

        switch (ext)
        {
            case "md" or "markdown":
                return FfiItemKind.Markdown;
            case "jsonl" or "ndjson":
                return FfiItemKind.Jsonl;
            case "json":
                return FfiItemKind.Json;
            case "xml" or "svg":
                return FfiItemKind.Xml;
            case "html" or "htm":
                return FfiItemKind.Html;
            case "txt":
                return FfiItemKind.Plaintext;
            case "png" or "jpg" or "jpeg" or "webp" or "heic" or "gif":
                return FfiItemKind.Image;
            case "m4a" or "mp3" or "wav" or "ogg" or "aac":
                return FfiItemKind.Audio;
            case "mp4" or "mov" or "webm":
                return FfiItemKind.Video;
        }

        var lowerMime = (mimeType ?? string.Empty).Trim().ToLowerInvariant();
        if (lowerMime.Contains("markdown", StringComparison.Ordinal)) return FfiItemKind.Markdown;
        if (lowerMime.Contains("ndjson", StringComparison.Ordinal) || lowerMime.Contains("jsonl", StringComparison.Ordinal)) return FfiItemKind.Jsonl;
        if (lowerMime.Contains("json", StringComparison.Ordinal)) return FfiItemKind.Json;
        if (lowerMime.Contains("xml", StringComparison.Ordinal) || lowerMime.Contains("svg", StringComparison.Ordinal)) return FfiItemKind.Xml;
        if (lowerMime.Contains("html", StringComparison.Ordinal)) return FfiItemKind.Html;
        if (lowerMime.StartsWith("image/", StringComparison.Ordinal)) return FfiItemKind.Image;
        if (lowerMime.StartsWith("audio/", StringComparison.Ordinal)) return FfiItemKind.Audio;
        if (lowerMime.StartsWith("video/", StringComparison.Ordinal)) return FfiItemKind.Video;
        if (lowerMime.StartsWith("text/plain", StringComparison.Ordinal)) return FfiItemKind.Plaintext;

        return FfiItemKind.File;
    }

    public static string DefaultMimeType(FfiItemKind kind) => kind switch
    {
        FfiItemKind.Markdown => "text/markdown",
        FfiItemKind.Plaintext => "text/plain",
        FfiItemKind.Link => "application/vnd.typica.link+json",
        FfiItemKind.Html => "text/html",
        FfiItemKind.Json => "application/json",
        FfiItemKind.Jsonl => "application/x-ndjson",
        FfiItemKind.Xml => "application/xml",
        FfiItemKind.Image => "image/png",
        FfiItemKind.Audio => "audio/m4a",
        FfiItemKind.Video => "video/mp4",
        _ => "application/octet-stream"
    };

    public static ShareIngestionPayload DetectQuickCapturePayload(
        string rawInput,
        FfiItemKind? explicitKind = null,
        string? titleOverride = null)
    {
        var text = rawInput ?? string.Empty;
        var normalized = text.Replace("\r\n", "\n", StringComparison.Ordinal).Trim();
        var firstLineEnd = normalized.IndexOf('\n');
        var firstLine = firstLineEnd >= 0 ? normalized[..firstLineEnd].Trim() : normalized;
        var rest = firstLineEnd >= 0 ? normalized[(firstLineEnd + 1)..].Trim() : string.Empty;

        if (explicitKind == FfiItemKind.Link ||
            (explicitKind is null &&
             (firstLine.StartsWith("https://", StringComparison.OrdinalIgnoreCase) ||
              firstLine.StartsWith("http://", StringComparison.OrdinalIgnoreCase)) &&
             Uri.TryCreate(firstLine, UriKind.Absolute, out _)))
        {
            if (Uri.TryCreate(firstLine, UriKind.Absolute, out var uri))
            {
                return new ShareIngestionPayload.UrlPayload(uri, titleOverride, string.IsNullOrEmpty(rest) ? null : rest);
            }
        }

        if (explicitKind == FfiItemKind.Plaintext)
        {
            return new ShareIngestionPayload.TextPayload(text, titleOverride);
        }

        if (explicitKind == FfiItemKind.Markdown ||
            normalized.StartsWith('#') ||
            normalized.Contains("```", StringComparison.Ordinal) ||
            normalized.Contains("[[", StringComparison.Ordinal))
        {
            return new ShareIngestionPayload.MarkdownPayload(text, titleOverride);
        }

        return new ShareIngestionPayload.TextPayload(text, titleOverride);
    }
}

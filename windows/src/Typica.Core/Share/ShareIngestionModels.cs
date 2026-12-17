using System.Net;
using System.Text;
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

public sealed record GeneratedThumbnail(
    byte[] Bytes,
    string MimeType
);

public interface IShareThumbnailGenerator
{
    GeneratedThumbnail? GenerateImageThumbnail(byte[] imageBytes, string mimeType, int maxDimensionPx = 512);
    GeneratedThumbnail? GenerateVideoPoster(string videoFilePath, string mimeType, int maxDimensionPx = 512);
}

public sealed record StagedShareBlobDescriptor(
    string Sha256,
    string MimeType,
    int ByteSize,
    string RelativePath,
    string Filename,
    string ItemId,
    long CreatedAtMs,
    string? ThumbRelativePath = null,
    string? ThumbMimeType = null,
    bool IsEncrypted = false
);

public sealed record ShareIngestionResult(
    FfiItemDetail Item,
    StagedShareBlobDescriptor? StagedBlob,
    double ElapsedMilliseconds,
    ulong OutboxPendingCount
);

public sealed record ExtractedShareFormats(
    Uri? WebLink = null,
    string? Text = null,
    string? HtmlFragment = null,
    string? Title = null,
    string? Description = null,
    ShareIngestionPayload.ImagePayload? Bitmap = null,
    IReadOnlyList<ShareIngestionPayload>? StorageItems = null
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

    public static bool IsInlineTextKind(FfiItemKind kind) => kind is
        FfiItemKind.Json or
        FfiItemKind.Jsonl or
        FfiItemKind.Xml or
        FfiItemKind.Html or
        FfiItemKind.Markdown or
        FfiItemKind.Plaintext;

    public static bool TryDecodeInlineText(byte[]? data, FfiItemKind kind, int maxBytes, out string text)
    {
        if (!IsInlineTextKind(kind) || data is null || data.Length > maxBytes)
        {
            text = string.Empty;
            return false;
        }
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

    public static IReadOnlyList<ShareIngestionPayload> SelectPayloads(ExtractedShareFormats formats)
    {
        ArgumentNullException.ThrowIfNull(formats);
        var results = new List<ShareIngestionPayload>();

        var webLink = formats.WebLink;
        if (webLink is not null)
        {
            results.Add(new ShareIngestionPayload.UrlPayload(webLink, formats.Title, formats.Description));
        }

        var hasText = !string.IsNullOrWhiteSpace(formats.Text);
        var hasHtml = !string.IsNullOrWhiteSpace(formats.HtmlFragment);

        if (webLink is not null && hasText && IsDuplicateTextOfWebLink(formats.Text!, webLink, formats.Title, formats.Description))
        {
            hasText = false;
        }

        if (webLink is not null && hasHtml && IsDuplicateHtmlOfWebLink(formats.HtmlFragment!, webLink, formats.Title, formats.Description))
        {
            hasHtml = false;
        }

        if (hasHtml && hasText)
        {
            var htmlPlain = StripHtmlToPlainText(formats.HtmlFragment!);
            var normalizedText = CollapseWhitespace(formats.Text!);
            if (!string.IsNullOrEmpty(htmlPlain) &&
                string.Equals(htmlPlain, normalizedText, StringComparison.Ordinal))
            {
                hasText = false;
            }
        }

        if (hasText)
        {
            results.Add(DetectQuickCapturePayload(formats.Text!, explicitKind: null, titleOverride: formats.Title));
        }

        if (hasHtml)
        {
            var bytes = Encoding.UTF8.GetBytes(formats.HtmlFragment!);
            results.Add(new ShareIngestionPayload.FilePayload(bytes, "shared.html", "text/html", formats.Title));
        }

        var hasStorageImage = false;
        if (formats.StorageItems is { Count: > 0 } storageItems)
        {
            foreach (var item in storageItems)
            {
                if (item is ShareIngestionPayload.ImagePayload)
                {
                    hasStorageImage = true;
                }
                results.Add(item);
            }
        }

        if (formats.Bitmap is { } bitmap && !hasStorageImage)
        {
            results.Add(bitmap);
        }

        return results;
    }

    private static bool IsDuplicateTextOfWebLink(string text, Uri webLink, string? title, string? description)
    {
        var normalized = text.Replace("\r\n", "\n", StringComparison.Ordinal).Trim();
        var firstLineEnd = normalized.IndexOf('\n');
        var firstLine = firstLineEnd >= 0 ? normalized[..firstLineEnd].Trim() : normalized;
        var rest = firstLineEnd >= 0 ? normalized[(firstLineEnd + 1)..].Trim() : string.Empty;

        if (!Uri.TryCreate(firstLine, UriKind.Absolute, out var candidateUri) ||
            !AreEquivalentUris(webLink, candidateUri))
        {
            return false;
        }

        if (string.IsNullOrEmpty(rest))
        {
            return true;
        }

        var trimmedTitle = title?.Trim();
        var trimmedDesc = description?.Trim();
        return string.Equals(rest, trimmedTitle, StringComparison.Ordinal) ||
               string.Equals(rest, trimmedDesc, StringComparison.Ordinal);
    }

    private static bool IsDuplicateHtmlOfWebLink(string htmlFragment, Uri webLink, string? title, string? description)
    {
        var plain = StripHtmlToPlainText(htmlFragment);
        if (string.IsNullOrEmpty(plain))
        {
            return false;
        }

        if (Uri.TryCreate(plain, UriKind.Absolute, out var plainUri) && AreEquivalentUris(webLink, plainUri))
        {
            return true;
        }

        var trimmedTitle = CollapseWhitespace(title);
        var trimmedDesc = CollapseWhitespace(description);
        var containsWebLink = htmlFragment.Contains(webLink.AbsoluteUri, StringComparison.OrdinalIgnoreCase) ||
                              htmlFragment.Contains(webLink.OriginalString, StringComparison.OrdinalIgnoreCase);

        return containsWebLink &&
               ((!string.IsNullOrEmpty(trimmedTitle) && string.Equals(plain, trimmedTitle, StringComparison.Ordinal)) ||
                (!string.IsNullOrEmpty(trimmedDesc) && string.Equals(plain, trimmedDesc, StringComparison.Ordinal)) ||
                string.Equals(plain, webLink.Host, StringComparison.OrdinalIgnoreCase));
    }

    private static bool AreEquivalentUris(Uri a, Uri b) =>
        string.Equals(a.AbsoluteUri.TrimEnd('/'), b.AbsoluteUri.TrimEnd('/'), StringComparison.OrdinalIgnoreCase);

    private static string StripHtmlToPlainText(string html)
    {
        var sb = new StringBuilder(html.Length);
        var i = 0;
        while (i < html.Length)
        {
            if (html[i] == '<')
            {
                var close = html.IndexOf('>', i + 1);
                if (close < 0)
                {
                    break;
                }
                var tagBody = html.AsSpan(i + 1, close - i - 1).Trim();
                if (tagBody.Length > 0 && tagBody[0] == '/')
                {
                    tagBody = tagBody[1..].TrimStart();
                }
                var nameEnd = 0;
                while (nameEnd < tagBody.Length && char.IsLetterOrDigit(tagBody[nameEnd]))
                {
                    nameEnd++;
                }
                var tagName = tagBody[..nameEnd].ToString().ToLowerInvariant();
                if (tagName is "p" or "div" or "br" or "li" or "tr" or "td" or "th" or "blockquote" or "pre" or "hr" or
                    "h1" or "h2" or "h3" or "h4" or "h5" or "h6" or "section" or "article" or "header" or "footer")
                {
                    sb.Append(' ');
                }
                i = close + 1;
                continue;
            }
            sb.Append(html[i]);
            i++;
        }

        var decoded = WebUtility.HtmlDecode(sb.ToString());
        return CollapseWhitespace(decoded);
    }

    private static string CollapseWhitespace(string? value)
    {
        if (string.IsNullOrWhiteSpace(value))
        {
            return string.Empty;
        }

        var sb = new StringBuilder(value.Length);
        var pendingSpace = false;
        foreach (var ch in value)
        {
            if (char.IsWhiteSpace(ch) || ch == '\u00A0')
            {
                if (sb.Length > 0)
                {
                    pendingSpace = true;
                }
            }
            else
            {
                if (pendingSpace)
                {
                    sb.Append(' ');
                    pendingSpace = false;
                }
                sb.Append(ch);
            }
        }
        return sb.ToString();
    }
}

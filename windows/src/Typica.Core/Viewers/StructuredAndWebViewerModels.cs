using System.Net;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Xml;
using System.Xml.Linq;
using Typica.Core.Editor;
using Typica.Core.Ffi;

namespace Typica.Core.Viewers;

public sealed class PlaintextViewerModel
{
    public string Content { get; private set; } = string.Empty;
    public string MimeType { get; private set; } = "text/plain";
    public string LanguageLabel { get; private set; } = "Plain Text";
    public int LineCount { get; private set; }
    public int CharacterCount { get; private set; }

    public void Load(string content, string? mimeType = null)
    {
        Content = content ?? string.Empty;
        MimeType = string.IsNullOrWhiteSpace(mimeType) ? "text/plain" : mimeType.Trim();
        LanguageLabel = ResolveLanguageLabel(MimeType);
        CharacterCount = Content.Length;
        LineCount = string.IsNullOrEmpty(Content) ? 0 : Content.Split('\n').Length;
    }

    private static string ResolveLanguageLabel(string mime)
    {
        var lower = mime.ToLowerInvariant();
        if (lower.Contains("rust")) return "Rust";
        if (lower.Contains("csharp") || lower.Contains("c#")) return "C#";
        if (lower.Contains("typescript")) return "TypeScript";
        if (lower.Contains("javascript")) return "JavaScript";
        if (lower.Contains("python")) return "Python";
        if (lower.Contains("shell") || lower.Contains("sh")) return "Shell";
        return "Plain Text";
    }
}

public enum LinkViewerMode
{
    Card,
    ReaderSnapshot,
    Raw
}

public sealed class LinkViewerModel
{
    private static readonly HashSet<string> KnownKeys = new(StringComparer.Ordinal)
    {
        "url", "final_url", "site_name", "description", "notes", "snapshot_html", "snapshot_markdown"
    };

    private readonly Dictionary<string, JsonNode?> _extraFields = new(StringComparer.Ordinal);

    public LinkViewerMode Mode { get; set; } = LinkViewerMode.Card;
    public string Url { get; set; } = string.Empty;
    public string? FinalUrl { get; set; }
    public string SiteName { get; set; } = string.Empty;
    public string Description { get; set; } = string.Empty;
    public string Notes { get; private set; } = string.Empty;
    public List<string> Tags { get; } = new();
    public string? SnapshotHtml { get; set; }
    public string? SnapshotMarkdown { get; set; }
    public IReadOnlyList<FfiExtractedLink> ExtractedLinks { get; private set; } = Array.Empty<FfiExtractedLink>();

    public bool HasOfflineSnapshot =>
        !string.IsNullOrWhiteSpace(SnapshotMarkdown) || !string.IsNullOrWhiteSpace(SnapshotHtml);

    public Uri? OpenableUrl
    {
        get
        {
            var candidate = !string.IsNullOrWhiteSpace(FinalUrl) ? FinalUrl! : Url;
            if (Uri.TryCreate(candidate.Trim(), UriKind.Absolute, out var uri) &&
                (uri.Scheme.Equals("http", StringComparison.OrdinalIgnoreCase) ||
                 uri.Scheme.Equals("https", StringComparison.OrdinalIgnoreCase)))
            {
                return uri;
            }
            return null;
        }
    }

    public void Load(string contentInline, IEnumerable<string> tags)
    {
        Tags.Clear();
        Tags.AddRange(tags);
        _extraFields.Clear();

        var trimmed = (contentInline ?? string.Empty).Trim();
        if (trimmed.StartsWith('{'))
        {
            try
            {
                if (JsonNode.Parse(trimmed) is JsonObject obj)
                {
                    Url = obj["url"]?.GetValue<string>() ?? string.Empty;
                    FinalUrl = obj["final_url"]?.GetValue<string>();
                    SiteName = obj["site_name"]?.GetValue<string>() ?? string.Empty;
                    Description = obj["description"]?.GetValue<string>() ?? string.Empty;
                    Notes = obj["notes"]?.GetValue<string>() ?? string.Empty;
                    SnapshotHtml = obj["snapshot_html"]?.GetValue<string>();
                    SnapshotMarkdown = obj["snapshot_markdown"]?.GetValue<string>();

                    foreach (var kv in obj)
                    {
                        if (!KnownKeys.Contains(kv.Key))
                        {
                            _extraFields[kv.Key] = kv.Value?.DeepClone();
                        }
                    }

                    RefreshExtractedLinks();
                    return;
                }
            }
            catch (JsonException)
            {
            }
        }

        var lines = (contentInline ?? string.Empty).Replace("\r\n", "\n", StringComparison.Ordinal).Split('\n');
        var first = lines.Length > 0 ? lines[0].Trim() : string.Empty;
        if (first.StartsWith("http://", StringComparison.OrdinalIgnoreCase) ||
            first.StartsWith("https://", StringComparison.OrdinalIgnoreCase))
        {
            Url = first;
            Notes = string.Join('\n', lines.Skip(1)).TrimStart('\n');
        }
        else
        {
            Url = string.Empty;
            Notes = contentInline ?? string.Empty;
        }

        FinalUrl = null;
        SiteName = string.Empty;
        Description = string.Empty;
        SnapshotHtml = null;
        SnapshotMarkdown = null;
        RefreshExtractedLinks();
    }

    public void SetNotes(string notes)
    {
        Notes = notes ?? string.Empty;
        RefreshExtractedLinks();
    }

    public void AddTag(string tag)
    {
        var trimmed = tag?.Trim() ?? string.Empty;
        if (!string.IsNullOrEmpty(trimmed) && !Tags.Contains(trimmed, StringComparer.Ordinal))
        {
            Tags.Add(trimmed);
        }
    }

    public void RemoveTag(string tag)
    {
        Tags.RemoveAll(t => string.Equals(t, tag, StringComparison.Ordinal));
    }

    public void RefreshExtractedLinks()
    {
        ExtractedLinks = TypicaWorkspaceBridge.ExtractLinks(Notes);
    }

    public string SnapshotPlainPreview()
    {
        if (!string.IsNullOrWhiteSpace(SnapshotMarkdown))
        {
            return SnapshotMarkdown!;
        }
        if (!string.IsNullOrWhiteSpace(SnapshotHtml))
        {
            return HtmlSanitizer.Sanitize(SnapshotHtml!).PlainPreview;
        }
        return string.Empty;
    }

    public string SerializedContentInline()
    {
        var obj = new JsonObject();
        foreach (var kv in _extraFields)
        {
            obj[kv.Key] = kv.Value?.DeepClone();
        }
        obj["url"] = Url;
        if (!string.IsNullOrEmpty(FinalUrl))
        {
            obj["final_url"] = FinalUrl;
        }
        if (!string.IsNullOrEmpty(SiteName))
        {
            obj["site_name"] = SiteName;
        }
        if (!string.IsNullOrEmpty(Description))
        {
            obj["description"] = Description;
        }
        if (!string.IsNullOrEmpty(Notes))
        {
            obj["notes"] = Notes;
        }
        if (!string.IsNullOrEmpty(SnapshotHtml))
        {
            obj["snapshot_html"] = SnapshotHtml;
        }
        if (!string.IsNullOrEmpty(SnapshotMarkdown))
        {
            obj["snapshot_markdown"] = SnapshotMarkdown;
        }
        return obj.ToJsonString(new JsonSerializerOptions { WriteIndented = true });
    }
}

public enum HtmlViewerMode
{
    Preview,
    Source,
    Split
}

public enum HtmlBlockKind
{
    Heading,
    Paragraph,
    Code,
    Quote,
    ListItem
}

public sealed record HtmlPreviewBlock(HtmlBlockKind Kind, string Text, int HeadingLevel = 0);

public sealed record SanitizedHtmlResult(
    string SanitizedHtml,
    string PlainPreview,
    IReadOnlyList<HtmlPreviewBlock> Blocks,
    int StrippedElements,
    int StrippedAttributes
);

public static class HtmlSanitizer
{
    private static readonly HashSet<string> BlockedContainerTags = new(StringComparer.OrdinalIgnoreCase)
    {
        "script", "style", "iframe", "object", "embed", "applet", "frame", "frameset"
    };

    private static readonly HashSet<string> BlockedVoidTags = new(StringComparer.OrdinalIgnoreCase)
    {
        "base", "link"
    };

    private static readonly HashSet<string> UrlAttributes = new(StringComparer.OrdinalIgnoreCase)
    {
        "href", "src", "xlink:href", "action", "poster"
    };

    public static SanitizedHtmlResult Sanitize(string raw)
    {
        var source = raw ?? string.Empty;
        var strippedElements = 0;
        var strippedAttributes = 0;
        var sb = new StringBuilder(source.Length);
        var pos = 0;

        while (pos < source.Length)
        {
            var ltPos = source.IndexOf('<', pos);
            if (ltPos < 0)
            {
                sb.Append(source, pos, source.Length - pos);
                break;
            }
            sb.Append(source, pos, ltPos - pos);

            if (source.AsSpan(ltPos).StartsWith("<!--", StringComparison.Ordinal))
            {
                var endIdx = source.IndexOf("-->", ltPos + 4, StringComparison.Ordinal);
                pos = endIdx >= 0 ? endIdx + 3 : source.Length;
                strippedElements++;
                continue;
            }

            var gtPos = FindTagEnd(source, ltPos);
            if (gtPos < 0)
            {
                sb.Append(source, ltPos, source.Length - ltPos);
                break;
            }

            var inside = source[(ltPos + 1)..gtPos].Trim();
            var isClosing = inside.StartsWith('/');
            var body = isClosing ? inside[1..].Trim() : inside;
            var tagName = ExtractTagName(body);

            if (BlockedContainerTags.Contains(tagName))
            {
                strippedElements++;
                if (!isClosing)
                {
                    var closePattern = $"</{tagName}";
                    var closeStart = source.IndexOf(closePattern, gtPos + 1, StringComparison.OrdinalIgnoreCase);
                    if (closeStart >= 0)
                    {
                        var closeGt = FindTagEnd(source, closeStart);
                        if (closeGt >= 0)
                        {
                            pos = closeGt + 1;
                            continue;
                        }
                    }
                }
                pos = gtPos + 1;
                continue;
            }

            if (BlockedVoidTags.Contains(tagName) ||
                (tagName.Equals("meta", StringComparison.OrdinalIgnoreCase) &&
                 body.Contains("refresh", StringComparison.OrdinalIgnoreCase)))
            {
                strippedElements++;
                pos = gtPos + 1;
                continue;
            }

            if (isClosing)
            {
                sb.Append($"</{tagName}>");
            }
            else
            {
                var (tagOut, attrRemoved) = SanitizeOpenTag(body);
                strippedAttributes += attrRemoved;
                sb.Append(tagOut);
            }

            pos = gtPos + 1;
        }

        var sanitizedHtml = sb.ToString();
        var blocks = ExtractBlocks(sanitizedHtml);
        var plainPreview = string.Join("\n\n", blocks.Select(b => b.Text));
        return new SanitizedHtmlResult(sanitizedHtml, plainPreview, blocks, strippedElements, strippedAttributes);
    }

    public static string SanitizeSvg(string raw) => Sanitize(raw).SanitizedHtml;

    private static int FindTagEnd(string source, int start)
    {
        char quote = '\0';
        for (var i = start; i < source.Length; i++)
        {
            var ch = source[i];
            if (quote != '\0')
            {
                if (ch == quote)
                {
                    quote = '\0';
                }
            }
            else if (ch == '"' || ch == '\'')
            {
                quote = ch;
            }
            else if (ch == '>')
            {
                return i;
            }
        }
        return -1;
    }

    private static string ExtractTagName(string body)
    {
        var end = 0;
        while (end < body.Length && !char.IsWhiteSpace(body[end]) && body[end] != '/')
        {
            end++;
        }
        return body[..end].ToLowerInvariant();
    }

    private static (string TagHtml, int RemovedCount) SanitizeOpenTag(string body)
    {
        var selfClosing = body.TrimEnd().EndsWith('/');
        var trimmed = selfClosing ? body.TrimEnd()[..^1].Trim() : body.Trim();
        var nameEnd = 0;
        while (nameEnd < trimmed.Length && !char.IsWhiteSpace(trimmed[nameEnd]))
        {
            nameEnd++;
        }

        var tagName = trimmed[..nameEnd].ToLowerInvariant();
        var rest = trimmed[nameEnd..];
        var attrs = ParseAttributes(rest);
        var kept = new List<(string Key, string Value)>();
        var removed = 0;

        foreach (var (name, val) in attrs)
        {
            var lower = name.ToLowerInvariant();
            if (lower.StartsWith("on", StringComparison.Ordinal) ||
                lower is "srcdoc" or "formaction" or "style")
            {
                removed++;
                continue;
            }
            if (UrlAttributes.Contains(lower) && !IsSafeUrl(val))
            {
                removed++;
                continue;
            }
            kept.Add((lower, val));
        }

        var sb = new StringBuilder();
        sb.Append('<').Append(tagName);
        foreach (var (k, v) in kept)
        {
            sb.Append(' ').Append(k).Append("=\"").Append(v.Replace("\"", "&quot;", StringComparison.Ordinal)).Append('"');
        }
        sb.Append(selfClosing ? " />" : ">");
        return (sb.ToString(), removed);
    }

    private static List<(string Name, string Value)> ParseAttributes(string raw)
    {
        var list = new List<(string, string)>();
        var i = 0;
        while (i < raw.Length)
        {
            while (i < raw.Length && char.IsWhiteSpace(raw[i]))
            {
                i++;
            }
            if (i >= raw.Length)
            {
                break;
            }
            var nameStart = i;
            while (i < raw.Length && !char.IsWhiteSpace(raw[i]) && raw[i] != '=')
            {
                i++;
            }
            var name = raw[nameStart..i].Trim();
            if (string.IsNullOrEmpty(name))
            {
                break;
            }
            while (i < raw.Length && char.IsWhiteSpace(raw[i]))
            {
                i++;
            }
            if (i >= raw.Length || raw[i] != '=')
            {
                list.Add((name, string.Empty));
                continue;
            }
            i++;
            while (i < raw.Length && char.IsWhiteSpace(raw[i]))
            {
                i++;
            }
            if (i >= raw.Length)
            {
                list.Add((name, string.Empty));
                break;
            }

            string val;
            if (raw[i] == '"' || raw[i] == '\'')
            {
                var q = raw[i++];
                var vStart = i;
                while (i < raw.Length && raw[i] != q)
                {
                    i++;
                }
                val = raw[vStart..i];
                if (i < raw.Length)
                {
                    i++;
                }
            }
            else
            {
                var vStart = i;
                while (i < raw.Length && !char.IsWhiteSpace(raw[i]))
                {
                    i++;
                }
                val = raw[vStart..i];
            }
            list.Add((name, val));
        }
        return list;
    }

    private static bool IsSafeUrl(string raw)
    {
        var normalized = new string(raw.Where(c => !char.IsControl(c) && !char.IsWhiteSpace(c)).ToArray())
            .ToLowerInvariant();
        if (string.IsNullOrEmpty(normalized))
        {
            return true;
        }
        if (normalized.StartsWith('#') || normalized.StartsWith('/'))
        {
            return !normalized.StartsWith("//", StringComparison.Ordinal);
        }
        if (normalized.StartsWith("http://", StringComparison.Ordinal) ||
            normalized.StartsWith("https://", StringComparison.Ordinal) ||
            normalized.StartsWith("mailto:", StringComparison.Ordinal))
        {
            return true;
        }
        if (normalized.StartsWith("data:image/png;base64,", StringComparison.Ordinal) ||
            normalized.StartsWith("data:image/jpeg;base64,", StringComparison.Ordinal) ||
            normalized.StartsWith("data:image/webp;base64,", StringComparison.Ordinal) ||
            normalized.StartsWith("data:image/gif;base64,", StringComparison.Ordinal))
        {
            return true;
        }
        return !normalized.Contains(':');
    }

    private static IReadOnlyList<HtmlPreviewBlock> ExtractBlocks(string sanitizedHtml)
    {
        var text = StripTags(sanitizedHtml);
        if (string.IsNullOrWhiteSpace(text))
        {
            return Array.Empty<HtmlPreviewBlock>();
        }
        var lines = text.Split('\n', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
        return lines.Select(line => new HtmlPreviewBlock(HtmlBlockKind.Paragraph, line)).ToList();
    }

    private static string StripTags(string html)
    {
        var sb = new StringBuilder(html.Length);
        var inTag = false;
        foreach (var ch in html)
        {
            if (ch == '<')
            {
                inTag = true;
            }
            else if (ch == '>')
            {
                inTag = false;
                sb.Append(' ');
            }
            else if (!inTag)
            {
                sb.Append(ch);
            }
        }
        return WebUtility.HtmlDecode(sb.ToString()).Trim();
    }
}

public sealed class HtmlViewerModel
{
    public HtmlViewerMode Mode { get; set; } = HtmlViewerMode.Preview;
    public bool JavaScriptEnabled { get; set; }
    public bool AllowExternalNavigation { get; set; }
    public string SanitizedHtml { get; private set; } = string.Empty;
    public string PlainPreview { get; private set; } = string.Empty;
    public IReadOnlyList<HtmlPreviewBlock> Blocks { get; private set; } = Array.Empty<HtmlPreviewBlock>();
    public int StrippedElements { get; private set; }
    public int StrippedAttributes { get; private set; }

    public void Load(string source)
    {
        var result = HtmlSanitizer.Sanitize(source ?? string.Empty);
        SanitizedHtml = result.SanitizedHtml;
        PlainPreview = result.PlainPreview;
        Blocks = result.Blocks;
        StrippedElements = result.StrippedElements;
        StrippedAttributes = result.StrippedAttributes;
    }

    public string BuildSandboxedDocument(string rawHtml)
    {
        var body = JavaScriptEnabled ? rawHtml : HtmlSanitizer.Sanitize(rawHtml).SanitizedHtml;
        var scriptPolicy = JavaScriptEnabled ? "'unsafe-inline'" : "'none'";
        var csp = $"<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; script-src {scriptPolicy}; style-src 'unsafe-inline'; img-src https: http: data:;\">";
        return $"<!DOCTYPE html><html><head><meta charset=\"utf-8\">{csp}</head><body>{body}</body></html>";
    }

    public bool ShouldAllowNavigation(Uri? uri, bool isUserInitiated)
    {
        if (AllowExternalNavigation)
        {
            return true;
        }
        if (uri is null)
        {
            return !isUserInitiated;
        }
        if (uri.AbsoluteUri.Equals("about:blank", StringComparison.OrdinalIgnoreCase))
        {
            return !isUserInitiated;
        }
        if (uri.Scheme.Equals("about", StringComparison.OrdinalIgnoreCase) ||
            uri.Scheme.Equals("data", StringComparison.OrdinalIgnoreCase))
        {
            return !isUserInitiated;
        }
        return false;
    }
}

public enum StructuredViewerMode
{
    Tree,
    Source,
    Split
}

public enum JsonValueKind
{
    Object,
    Array,
    String,
    Number,
    Bool,
    Null
}

public sealed record JsonTreeNode(
    string Id,
    string Key,
    JsonValueKind ValueKind,
    string Summary,
    string? RawScalar,
    IReadOnlyList<JsonTreeNode> Children
);

public sealed class JsonTreeModel
{
    public StructuredViewerMode Mode { get; set; } = StructuredViewerMode.Tree;
    public bool IsValid { get; private set; } = true;
    public string? ValidationError { get; private set; }
    public string JsonPathQuery { get; set; } = "$";
    public string JsonPathResult { get; private set; } = string.Empty;
    public string? JsonPathError { get; private set; }
    public IReadOnlyList<JsonTreeNode> Roots { get; private set; } = Array.Empty<JsonTreeNode>();
    public HashSet<string> ExpandedIds { get; } = new(StringComparer.Ordinal) { "$" };

    public void Load(string text)
    {
        var trimmed = (text ?? string.Empty).Trim();
        if (string.IsNullOrEmpty(trimmed))
        {
            IsValid = true;
            ValidationError = null;
            Roots = Array.Empty<JsonTreeNode>();
            JsonPathResult = string.Empty;
            JsonPathError = null;
            return;
        }

        try
        {
            TypicaWorkspaceBridge.ValidateJson(trimmed);
            using var doc = JsonDocument.Parse(trimmed);
            Roots = [BuildNode("$", "$", doc.RootElement)];
            IsValid = true;
            ValidationError = null;
            if (ExpandedIds.Count == 0)
            {
                ExpandedIds.Add("$");
            }
            EvaluateQuery(trimmed);
        }
        catch (Exception ex)
        {
            IsValid = false;
            ValidationError = ex.Message;
            Roots = Array.Empty<JsonTreeNode>();
            JsonPathResult = string.Empty;
        }
    }

    public string? FormatSource(string text, bool pretty)
    {
        try
        {
            var formatted = TypicaWorkspaceBridge.FormatJson(text ?? string.Empty, pretty);
            IsValid = true;
            ValidationError = null;
            return formatted;
        }
        catch (Exception ex)
        {
            IsValid = false;
            ValidationError = ex.Message;
            return null;
        }
    }

    public string? ApplyPatch(string text, string patchJson)
    {
        try
        {
            var updated = TypicaWorkspaceBridge.ApplyJsonPatch(text ?? string.Empty, patchJson);
            IsValid = true;
            ValidationError = null;
            return updated;
        }
        catch (Exception ex)
        {
            ValidationError = ex.Message;
            return null;
        }
    }

    public void EvaluateQuery(string text)
    {
        var path = JsonPathQuery.Trim();
        var trimmed = (text ?? string.Empty).Trim();
        if (string.IsNullOrEmpty(path) || string.IsNullOrEmpty(trimmed))
        {
            JsonPathResult = string.Empty;
            JsonPathError = null;
            return;
        }

        try
        {
            JsonPathResult = TypicaWorkspaceBridge.EvaluateJsonPath(trimmed, path);
            JsonPathError = null;
        }
        catch (Exception ex)
        {
            JsonPathResult = string.Empty;
            JsonPathError = ex.Message;
        }
    }

    public void ToggleNode(string id)
    {
        if (!ExpandedIds.Remove(id))
        {
            ExpandedIds.Add(id);
        }
    }

    public void ExpandAll()
    {
        ExpandedIds.Clear();
        void Collect(IReadOnlyList<JsonTreeNode> nodes)
        {
            foreach (var node in nodes)
            {
                if (node.Children.Count > 0)
                {
                    ExpandedIds.Add(node.Id);
                    Collect(node.Children);
                }
            }
        }
        Collect(Roots);
    }

    public void CollapseAll()
    {
        ExpandedIds.Clear();
        ExpandedIds.Add("$");
    }

    private static JsonTreeNode BuildNode(string key, string path, JsonElement element)
    {
        switch (element.ValueKind)
        {
            case System.Text.Json.JsonValueKind.Object:
            {
                var props = element.EnumerateObject()
                    .OrderBy(p => p.Name, StringComparer.Ordinal)
                    .Select(p => BuildNode(p.Name, $"{path}.{p.Name}", p.Value))
                    .ToList();
                var noun = props.Count == 1 ? "key" : "keys";
                return new JsonTreeNode(path, key, JsonValueKind.Object, $"{{{props.Count} {noun}}}", null, props);
            }
            case System.Text.Json.JsonValueKind.Array:
            {
                var items = element.EnumerateArray()
                    .Select((el, idx) => BuildNode($"[{idx}]", $"{path}[{idx}]", el))
                    .ToList();
                var noun = items.Count == 1 ? "item" : "items";
                return new JsonTreeNode(path, key, JsonValueKind.Array, $"[{items.Count} {noun}]", null, items);
            }
            case System.Text.Json.JsonValueKind.String:
            {
                var s = element.GetString() ?? string.Empty;
                return new JsonTreeNode(path, key, JsonValueKind.String, $"\"{s}\"", s, Array.Empty<JsonTreeNode>());
            }
            case System.Text.Json.JsonValueKind.Number:
            {
                var n = element.GetRawText();
                return new JsonTreeNode(path, key, JsonValueKind.Number, n, n, Array.Empty<JsonTreeNode>());
            }
            case System.Text.Json.JsonValueKind.True:
                return new JsonTreeNode(path, key, JsonValueKind.Bool, "true", "true", Array.Empty<JsonTreeNode>());
            case System.Text.Json.JsonValueKind.False:
                return new JsonTreeNode(path, key, JsonValueKind.Bool, "false", "false", Array.Empty<JsonTreeNode>());
            default:
                return new JsonTreeNode(path, key, JsonValueKind.Null, "null", "null", Array.Empty<JsonTreeNode>());
        }
    }
}

public enum JsonlViewerMode
{
    Table,
    Source,
    Split
}

public enum JsonlFilterOperator
{
    Eq,
    Neq,
    Contains,
    Gt,
    Gte,
    Lt,
    Lte,
    Exists
}

public static class JsonlFilterOperatorExtensions
{
    public static string ToOpToken(this JsonlFilterOperator op) => op switch
    {
        JsonlFilterOperator.Eq => "eq",
        JsonlFilterOperator.Neq => "neq",
        JsonlFilterOperator.Contains => "contains",
        JsonlFilterOperator.Gt => "gt",
        JsonlFilterOperator.Gte => "gte",
        JsonlFilterOperator.Lt => "lt",
        JsonlFilterOperator.Lte => "lte",
        JsonlFilterOperator.Exists => "exists",
        _ => "eq"
    };

    public static string DisplayTitle(this JsonlFilterOperator op) => op switch
    {
        JsonlFilterOperator.Eq => "=",
        JsonlFilterOperator.Neq => "!=",
        JsonlFilterOperator.Contains => "contains",
        JsonlFilterOperator.Gt => ">",
        JsonlFilterOperator.Gte => ">=",
        JsonlFilterOperator.Lt => "<",
        JsonlFilterOperator.Lte => "<=",
        JsonlFilterOperator.Exists => "exists",
        _ => "="
    };
}

public sealed record JsonlColumnDescriptor(string Name, string FieldType, bool Nullable, ulong PresentCount);

public sealed record JsonlViewportRow(int RowIndex, string RawJson, IReadOnlyDictionary<string, string> Cells);

public sealed class JsonlTableModel
{
    private sealed record JsonlSourceRowSpan(int RowIndex, int Start, int Length);

    private readonly List<JsonlSourceRowSpan> _inlineRowSpans = new();
    private string _rawInlineText = string.Empty;
    private string _inlineText = string.Empty;
    private string? _activeFilePath;

    public JsonlTableModel(ulong pageSize = 50)
    {
        PageSize = Math.Max(1UL, pageSize);
    }

    public JsonlViewerMode Mode { get; set; } = JsonlViewerMode.Table;
    public ulong PageSize { get; }
    public ulong Offset { get; private set; }
    public ulong TotalLines { get; private set; }
    public ulong MatchedRows { get; private set; }
    public IReadOnlyList<JsonlColumnDescriptor> Columns { get; private set; } = Array.Empty<JsonlColumnDescriptor>();
    public IReadOnlyList<JsonlViewportRow> Rows { get; private set; } = Array.Empty<JsonlViewportRow>();
    public string? ErrorMessage { get; private set; }
    public string FilterField { get; private set; } = string.Empty;
    public JsonlFilterOperator FilterOperator { get; private set; } = JsonlFilterOperator.Eq;
    public string FilterValue { get; private set; } = string.Empty;
    public List<string> ProjectedFields { get; } = new();

    public bool IsFileBacked => _activeFilePath is not null;

    public string RawInlineText => _rawInlineText;

    public int CurrentPage => (int)(Offset / Math.Max(1UL, PageSize)) + 1;

    public int TotalPages => MatchedRows == 0
        ? 1
        : (int)((MatchedRows + PageSize - 1) / PageSize);

    public bool CanGoPrevious => Offset > 0;

    public bool CanGoNext => Offset + PageSize < MatchedRows;

    public IReadOnlyList<string> DisplayedColumns
    {
        get
        {
            if (ProjectedFields.Count > 0)
            {
                return ProjectedFields;
            }
            if (Columns.Count > 0)
            {
                return Columns.Select(c => c.Name).ToList();
            }
            var set = new SortedSet<string>(StringComparer.Ordinal);
            foreach (var row in Rows)
            {
                foreach (var k in row.Cells.Keys)
                {
                    set.Add(k);
                }
            }
            return set.ToList();
        }
    }

    public static string NormalizeLineEndings(string? raw) =>
        string.IsNullOrEmpty(raw)
            ? string.Empty
            : raw.Replace("\r\n", "\n", StringComparison.Ordinal).Replace('\r', '\n');

    public static int MapRawOffsetToLf(string? raw, int rawOffset)
    {
        if (string.IsNullOrEmpty(raw) || rawOffset <= 0)
        {
            return 0;
        }

        var clampedOffset = Math.Min(rawOffset, raw.Length);
        var lfOffset = 0;
        var i = 0;
        while (i < clampedOffset)
        {
            if (raw[i] == '\r' && i + 1 < raw.Length && raw[i + 1] == '\n')
            {
                if (i + 1 < clampedOffset)
                {
                    lfOffset++;
                    i += 2;
                    continue;
                }
                break;
            }
            lfOffset++;
            i++;
        }
        return lfOffset;
    }

    public static int MapLfOffsetToRaw(string? raw, int lfOffset)
    {
        if (string.IsNullOrEmpty(raw) || lfOffset <= 0)
        {
            return 0;
        }

        var rawOffset = 0;
        var lfPos = 0;
        while (rawOffset < raw.Length && lfPos < lfOffset)
        {
            if (raw[rawOffset] == '\r' && rawOffset + 1 < raw.Length && raw[rawOffset + 1] == '\n')
            {
                rawOffset += 2;
            }
            else
            {
                rawOffset++;
            }
            lfPos++;
        }
        return rawOffset;
    }

    public static Utf16Range MapRawRangeToLf(string? raw, int start, int length)
    {
        if (string.IsNullOrEmpty(raw))
        {
            return new Utf16Range(0, 0);
        }

        var safeStart = Math.Clamp(start, 0, raw.Length);
        var safeLength = Math.Clamp(length, 0, raw.Length - safeStart);
        var lfStart = MapRawOffsetToLf(raw, safeStart);
        var lfEnd = MapRawOffsetToLf(raw, safeStart + safeLength);
        return new Utf16Range(lfStart, Math.Max(0, lfEnd - lfStart));
    }

    public static Utf16Range MapLfRangeToRaw(string? raw, int start, int length)
    {
        if (string.IsNullOrEmpty(raw))
        {
            return new Utf16Range(0, 0);
        }

        var safeStart = Math.Max(0, start);
        var safeLength = Math.Max(0, length);
        var lfEnd = (int)Math.Min((long)safeStart + safeLength, int.MaxValue);
        var rawStart = MapLfOffsetToRaw(raw, safeStart);
        var rawEnd = MapLfOffsetToRaw(raw, lfEnd);
        return new Utf16Range(rawStart, Math.Max(0, rawEnd - rawStart));
    }

    public Utf16Range MapDraftRangeToLf(int start, int length) =>
        MapRawRangeToLf(_rawInlineText, start, length);

    public Utf16Range MapLfRangeToDraft(int start, int length) =>
        MapLfRangeToRaw(_rawInlineText, start, length);

    public Utf16Range MapDraftRangeToViewer(string? viewerText, int draftStart, int draftLength)
    {
        var lfRange = MapDraftRangeToLf(draftStart, draftLength);
        return MapLfRangeToRaw(viewerText, lfRange.Start, lfRange.Length);
    }

    public Utf16Range MapViewerRangeToDraft(string? viewerText, int viewerStart, int viewerLength)
    {
        var lfRange = MapRawRangeToLf(viewerText, viewerStart, viewerLength);
        return MapLfRangeToDraft(lfRange.Start, lfRange.Length);
    }

    public void LoadInline(string text)
    {
        _rawInlineText = text ?? string.Empty;
        _inlineText = NormalizeLineEndings(_rawInlineText);
        _activeFilePath = null;
        Columns = Array.Empty<JsonlColumnDescriptor>();
        Offset = 0;
        RebuildInlineRowSpans();
        ReloadViewport();
    }

    public void LoadFile(string path)
    {
        _activeFilePath = path;
        _rawInlineText = string.Empty;
        _inlineText = string.Empty;
        _inlineRowSpans.Clear();
        Offset = 0;
        try
        {
            var schema = TypicaFfiMethods.SniffJsonlSchemaFromFile(path, 200);
            Columns = schema.Select(s => new JsonlColumnDescriptor(s.Path, s.FieldType, s.Nullable, s.PresentCount)).ToList();
            ErrorMessage = null;
        }
        catch (Exception ex)
        {
            Columns = Array.Empty<JsonlColumnDescriptor>();
            ErrorMessage = ex.Message;
        }
        ReloadViewport();
    }

    public void NextPage()
    {
        if (CanGoNext)
        {
            Offset += PageSize;
            ReloadViewport();
        }
    }

    public void PreviousPage()
    {
        if (CanGoPrevious)
        {
            Offset = Offset > PageSize ? Offset - PageSize : 0;
            ReloadViewport();
        }
    }

    public void GoToPage(int page)
    {
        var clamped = Math.Clamp(page, 1, TotalPages);
        Offset = (ulong)(clamped - 1) * PageSize;
        ReloadViewport();
    }

    public void ApplyFilter(
        string field,
        JsonlFilterOperator op,
        string value,
        IEnumerable<string>? projectedFields = null)
    {
        FilterField = field ?? string.Empty;
        FilterOperator = op;
        FilterValue = value ?? string.Empty;
        ProjectedFields.Clear();
        if (projectedFields is not null)
        {
            ProjectedFields.AddRange(projectedFields.Select(f => f.Trim()).Where(f => !string.IsNullOrEmpty(f)));
        }
        Offset = 0;
        ReloadViewport();
    }

    public void ClearFilter()
    {
        FilterField = string.Empty;
        FilterOperator = JsonlFilterOperator.Eq;
        FilterValue = string.Empty;
        ProjectedFields.Clear();
        Offset = 0;
        ReloadViewport();
    }

    public JsonlViewportRow? RevealSourceRange(int start, int length)
    {
        if (_activeFilePath is not null
            || _inlineRowSpans.Count == 0
            || !string.IsNullOrWhiteSpace(FilterField))
        {
            return null;
        }

        var safeStart = Math.Clamp(start, 0, _inlineText.Length);
        JsonlSourceRowSpan? target = null;
        foreach (var span in _inlineRowSpans)
        {
            if (safeStart <= span.Start + span.Length)
            {
                target = span;
                break;
            }
        }
        target ??= _inlineRowSpans[^1];

        var targetPage = (int)(((ulong)(target.RowIndex - 1) / PageSize) + 1);
        if (CurrentPage != targetPage)
        {
            GoToPage(targetPage);
        }
        return Rows.FirstOrDefault(r => r.RowIndex == target.RowIndex);
    }

    public JsonlViewportRow? RevealDraftRange(int draftStart, int draftLength)
    {
        var lfRange = MapDraftRangeToLf(draftStart, draftLength);
        return RevealSourceRange(lfRange.Start, lfRange.Length);
    }

    public bool TryGetSourceRangeForRow(int rowIndex, out Utf16Range range)
    {
        if (_activeFilePath is null
            && string.IsNullOrWhiteSpace(FilterField)
            && rowIndex >= 1
            && rowIndex <= _inlineRowSpans.Count)
        {
            var span = _inlineRowSpans[rowIndex - 1];
            range = new Utf16Range(span.Start, span.Length);
            return true;
        }
        range = default;
        return false;
    }

    public bool TryGetDraftRangeForRow(int rowIndex, out Utf16Range range)
    {
        if (TryGetSourceRangeForRow(rowIndex, out var lfRange))
        {
            range = MapLfRangeToDraft(lfRange.Start, lfRange.Length);
            return true;
        }
        range = default;
        return false;
    }

    private void RebuildInlineRowSpans()
    {
        _inlineRowSpans.Clear();
        if (string.IsNullOrEmpty(_inlineText))
        {
            return;
        }

        var rowNumber = 0;
        var lineStart = 0;
        while (lineStart <= _inlineText.Length)
        {
            var newlineIdx = _inlineText.IndexOf('\n', lineStart);
            var contentEnd = newlineIdx >= 0 ? newlineIdx : _inlineText.Length;

            var length = contentEnd - lineStart;
            if (length > 0 && !_inlineText.AsSpan(lineStart, length).IsWhiteSpace())
            {
                rowNumber++;
                _inlineRowSpans.Add(new JsonlSourceRowSpan(rowNumber, lineStart, length));
            }

            if (newlineIdx < 0)
            {
                break;
            }
            lineStart = newlineIdx + 1;
        }
    }

    public void ReloadViewport()
    {
        var trimmedField = FilterField.Trim();
        var hasFilter = !string.IsNullOrEmpty(trimmedField);
        var fields = ProjectedFields.ToList();

        try
        {
            FfiJsonlViewport viewport;
            if (_activeFilePath is { } path)
            {
                if (!hasFilter)
                {
                    viewport = TypicaFfiMethods.QueryJsonlViewportFromFile(path, Offset, PageSize, fields);
                }
                else
                {
                    viewport = StreamFilterFile(
                        path,
                        trimmedField,
                        FilterOperator.ToOpToken(),
                        FilterOperator == JsonlFilterOperator.Exists ? null : FilterValue,
                        fields,
                        Offset,
                        PageSize);
                }
            }
            else
            {
                if (string.IsNullOrWhiteSpace(_inlineText))
                {
                    TotalLines = 0;
                    MatchedRows = 0;
                    Rows = Array.Empty<JsonlViewportRow>();
                    Columns = Array.Empty<JsonlColumnDescriptor>();
                    ErrorMessage = null;
                    return;
                }

                viewport = TypicaWorkspaceBridge.QueryJsonlText(
                    _inlineText,
                    hasFilter ? trimmedField : null,
                    hasFilter ? FilterOperator.ToOpToken() : null,
                    hasFilter && FilterOperator != JsonlFilterOperator.Exists ? FilterValue : null,
                    fields,
                    Offset,
                    PageSize);
            }

            TotalLines = viewport.TotalLines;
            MatchedRows = viewport.MatchedRows;
            Rows = viewport.Rows.Select((raw, idx) =>
            {
                var rowIndex = (int)Offset + idx + 1;
                return new JsonlViewportRow(rowIndex, raw, DecodeCells(raw));
            }).ToList();

            if (Columns.Count == 0 && Rows.Count > 0)
            {
                Columns = InferColumns(Rows);
            }
            ErrorMessage = null;
        }
        catch (Exception ex)
        {
            TotalLines = 0;
            MatchedRows = 0;
            Rows = Array.Empty<JsonlViewportRow>();
            ErrorMessage = ex.Message;
        }
    }

    private static FfiJsonlViewport StreamFilterFile(
        string path,
        string filterField,
        string filterOp,
        string? filterValue,
        IReadOnlyList<string> fields,
        ulong offset,
        ulong limit)
    {
        ulong totalRows = 0;
        ulong matched = 0;
        var collected = new List<string>();
        var batch = new List<string>(250);

        void Flush()
        {
            if (batch.Count == 0)
            {
                return;
            }
            var chunkText = string.Join('\n', batch);
            batch.Clear();
            var res = TypicaWorkspaceBridge.QueryJsonlText(
                chunkText,
                filterField,
                filterOp,
                filterValue,
                fields,
                0,
                (ulong)Math.Max(1, chunkText.Length));
            totalRows += res.TotalLines;
            foreach (var row in res.Rows)
            {
                if (matched >= offset && (ulong)collected.Count < limit)
                {
                    collected.Add(row);
                }
                matched++;
            }
        }

        using var reader = new StreamReader(path, Encoding.UTF8);
        while (reader.ReadLine() is { } line)
        {
            if (string.IsNullOrWhiteSpace(line))
            {
                continue;
            }
            batch.Add(line);
            if (batch.Count >= 250)
            {
                Flush();
            }
        }
        Flush();

        return new FfiJsonlViewport(totalRows, matched, offset, limit, collected);
    }

    private static IReadOnlyDictionary<string, string> DecodeCells(string rawJson)
    {
        var cells = new Dictionary<string, string>(StringComparer.Ordinal);
        try
        {
            using var doc = JsonDocument.Parse(rawJson);
            if (doc.RootElement.ValueKind == System.Text.Json.JsonValueKind.Object)
            {
                FlattenObject(doc.RootElement, string.Empty, cells);
                return cells;
            }
        }
        catch (JsonException)
        {
        }
        cells["value"] = rawJson;
        return cells;
    }

    private static void FlattenObject(JsonElement obj, string prefix, Dictionary<string, string> output)
    {
        foreach (var prop in obj.EnumerateObject())
        {
            var key = string.IsNullOrEmpty(prefix) ? prop.Name : $"{prefix}.{prop.Name}";
            if (prop.Value.ValueKind == System.Text.Json.JsonValueKind.Object)
            {
                FlattenObject(prop.Value, key, output);
            }
            else if (prop.Value.ValueKind == System.Text.Json.JsonValueKind.String)
            {
                output[key] = prop.Value.GetString() ?? string.Empty;
            }
            else
            {
                output[key] = prop.Value.GetRawText();
            }
        }
    }

    private static IReadOnlyList<JsonlColumnDescriptor> InferColumns(IReadOnlyList<JsonlViewportRow> rows)
    {
        var counts = new SortedDictionary<string, ulong>(StringComparer.Ordinal);
        foreach (var row in rows)
        {
            foreach (var k in row.Cells.Keys)
            {
                counts[k] = counts.TryGetValue(k, out var existing) ? existing + 1 : 1;
            }
        }
        return counts
            .Select(kv => new JsonlColumnDescriptor(kv.Key, "string", kv.Value < (ulong)rows.Count, kv.Value))
            .ToList();
    }
}

public enum XmlViewerMode
{
    Tree,
    Source,
    SvgPreview
}

public sealed record XmlTreeNode(
    string Id,
    string Tag,
    IReadOnlyDictionary<string, string> Attributes,
    string Text,
    IReadOnlyList<XmlTreeNode> Children
);

public sealed class XmlTreeModel
{
    public XmlViewerMode Mode { get; set; } = XmlViewerMode.Tree;
    public XmlTreeNode? Root { get; private set; }
    public string? ParseError { get; private set; }
    public string XPathQuery { get; set; } = "//*";
    public IReadOnlyList<FfiXmlNode> XPathResults { get; private set; } = Array.Empty<FfiXmlNode>();
    public string? XPathError { get; private set; }
    public HashSet<string> ExpandedIds { get; } = new(StringComparer.Ordinal);
    public bool IsSvg { get; private set; }
    public string? SanitizedSvg { get; private set; }

    public void Load(string text, string mimeType = "application/xml")
    {
        var trimmed = (text ?? string.Empty).Trim();
        var mimeIsSvg = mimeType.Contains("svg", StringComparison.OrdinalIgnoreCase);
        if (string.IsNullOrEmpty(trimmed))
        {
            Root = null;
            ParseError = null;
            XPathResults = Array.Empty<FfiXmlNode>();
            XPathError = null;
            IsSvg = mimeIsSvg;
            SanitizedSvg = null;
            return;
        }

        try
        {
            var settings = new XmlReaderSettings
            {
                DtdProcessing = DtdProcessing.Prohibit,
                XmlResolver = null
            };
            using var stringReader = new StringReader(trimmed);
            using var xmlReader = XmlReader.Create(stringReader, settings);
            var doc = XDocument.Load(xmlReader);
            if (doc.Root is null)
            {
                throw new InvalidOperationException("XML document has no root element.");
            }
            var root = ConvertNode(string.Empty, 0, doc.Root);
            Root = root;
            ParseError = null;
            IsSvg = mimeIsSvg || root.Tag.Equals("svg", StringComparison.OrdinalIgnoreCase);
            if (!IsSvg && Mode == XmlViewerMode.SvgPreview)
            {
                Mode = XmlViewerMode.Tree;
            }
            if (ExpandedIds.Count == 0)
            {
                ExpandedIds.Add(root.Id);
            }
            SanitizedSvg = IsSvg ? HtmlSanitizer.SanitizeSvg(trimmed) : null;
            EvaluateXPath(trimmed);
        }
        catch (Exception ex)
        {
            Root = null;
            ParseError = ex.Message;
            XPathResults = Array.Empty<FfiXmlNode>();
            IsSvg = mimeIsSvg;
            SanitizedSvg = null;
        }
    }

    public void EvaluateXPath(string text)
    {
        var query = XPathQuery.Trim();
        var trimmed = (text ?? string.Empty).Trim();
        if (string.IsNullOrEmpty(query) || string.IsNullOrEmpty(trimmed))
        {
            XPathResults = Array.Empty<FfiXmlNode>();
            XPathError = null;
            return;
        }

        try
        {
            XPathResults = TypicaWorkspaceBridge.QueryXmlNodes(trimmed, query);
            XPathError = null;
        }
        catch (Exception ex)
        {
            XPathResults = Array.Empty<FfiXmlNode>();
            XPathError = ex.Message;
        }
    }

    public void ToggleNode(string id)
    {
        if (!ExpandedIds.Remove(id))
        {
            ExpandedIds.Add(id);
        }
    }

    public void ExpandAll()
    {
        ExpandedIds.Clear();
        void Collect(XmlTreeNode node)
        {
            if (node.Children.Count > 0)
            {
                ExpandedIds.Add(node.Id);
                foreach (var child in node.Children)
                {
                    Collect(child);
                }
            }
        }
        if (Root is not null)
        {
            Collect(Root);
        }
    }

    public void CollapseAll()
    {
        ExpandedIds.Clear();
        if (Root is not null)
        {
            ExpandedIds.Add(Root.Id);
        }
    }

    public string BuildSvgPreviewDocument()
    {
        var svg = SanitizedSvg ?? string.Empty;
        const string csp = "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src data:;\">";
        const string style = "<style>html,body{margin:0;padding:16px;display:flex;align-items:center;justify-content:center;min-height:100vh;background:transparent;}svg{max-width:100%;max-height:85vh;height:auto;}</style>";
        return $"<!DOCTYPE html><html><head>{csp}{style}</head><body>{svg}</body></html>";
    }

    private static XmlTreeNode ConvertNode(string parentPath, int index, XElement element)
    {
        var id = $"{parentPath}/{element.Name.LocalName}[{index}]";
        var attrs = new SortedDictionary<string, string>(StringComparer.Ordinal);
        foreach (var attr in element.Attributes())
        {
            attrs[attr.Name.LocalName] = attr.Value;
        }
        var children = element.Elements()
            .Select((child, idx) => ConvertNode(id, idx, child))
            .ToList();
        var directText = string.Concat(element.Nodes().OfType<XText>().Select(t => t.Value)).Trim();
        return new XmlTreeNode(id, element.Name.LocalName, attrs, directText, children);
    }
}

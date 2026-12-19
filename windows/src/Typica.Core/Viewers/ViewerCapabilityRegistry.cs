using Typica.Core.Ffi;

namespace Typica.Core.Viewers;

public sealed record ViewerCapabilityDescriptor(
    FfiItemKind Kind,
    string DisplayName,
    bool SupportsDualModeSourceEdit,
    IReadOnlyList<string> SupportedModes
);

public static class ViewerCapabilityRegistry
{
    private static readonly Dictionary<FfiItemKind, ViewerCapabilityDescriptor> Descriptors = new()
    {
        [FfiItemKind.Markdown] = new(FfiItemKind.Markdown, "Markdown Live Preview", true, ["LivePreview", "Split", "Source"]),
        [FfiItemKind.Plaintext] = new(FfiItemKind.Plaintext, "Plain Text", true, ["Editor"]),
        [FfiItemKind.Link] = new(FfiItemKind.Link, "Link Card & Snapshot", true, ["Card", "ReaderSnapshot", "Raw"]),
        [FfiItemKind.Html] = new(FfiItemKind.Html, "HTML Sandboxed Preview", true, ["Preview", "Source", "Split"]),
        [FfiItemKind.Json] = new(FfiItemKind.Json, "JSON Tree & JSONPath", true, ["Tree", "Source", "Split"]),
        [FfiItemKind.Jsonl] = new(FfiItemKind.Jsonl, "JSONL Virtualized Table", true, ["Table", "Source", "Split"]),
        [FfiItemKind.Xml] = new(FfiItemKind.Xml, "XML DOM & SVG Preview", true, ["Tree", "Source", "SvgPreview"]),
        [FfiItemKind.Image] = new(FfiItemKind.Image, "Image Zoom & Metadata", false, ["Viewer", "Metadata"]),
        [FfiItemKind.Audio] = new(FfiItemKind.Audio, "Audio Stream & Transcript", false, ["Player", "Transcript"]),
        [FfiItemKind.Video] = new(FfiItemKind.Video, "Video Stream & Chapters", false, ["Player", "Chapters"]),
        [FfiItemKind.File] = new(FfiItemKind.File, "File Preview & Metadata", false, ["Preview", "Metadata"])
    };

    public static ViewerCapabilityDescriptor Describe(FfiItemKind kind)
    {
        if (Descriptors.TryGetValue(kind, out var desc))
        {
            return desc;
        }
        return new ViewerCapabilityDescriptor(kind, kind.ToString(), false, ["Default"]);
    }

    public static IReadOnlyList<ViewerCapabilityDescriptor> All() => Descriptors.Values.ToArray();
}

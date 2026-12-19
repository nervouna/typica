using Typica.Core.Ffi;

namespace Typica.Core;

public sealed record StorageLocations(
    string DatabasePath,
    string BlobsDirectory,
    string ConfigDirectory,
    ulong BlobMaxBytes
);

public sealed record ColdStartMetrics(
    double ElapsedMs,
    int RecentItemCount,
    int FolderCount,
    int TagCount,
    ulong OutboxPending,
    ulong LastSyncedSeq,
    bool ZeroNetworkIoOnStartup
);

public sealed record WorkspaceSyncConfiguration(
    string BaseUrl,
    string? BearerToken = null,
    string? DeviceId = null
);

public enum SyncStatusState
{
    Idle,
    Syncing,
    Synced,
    Error,
    Offline
}

public enum SidebarFilterMode
{
    All,
    Pinned,
    Folder,
    Tag,
    Trash
}

public sealed record ConflictNotice(
    string ItemId,
    string Title,
    ulong LocalBaseRevision,
    ulong StoredRevision,
    string Message,
    DateTimeOffset DetectedAt
);

public sealed record ConfigConflictNotice(
    string Key,
    ulong? LocalBaseRevision,
    ulong? ServerRevision,
    string Message,
    DateTimeOffset DetectedAt
);

public sealed record PendingRemoteKeymapOverrides(
    string ValueJson,
    ulong Revision,
    long UpdatedAt,
    string PayloadDigest,
    IReadOnlyList<string> SensitiveCommands
);

public sealed record PaletteCommandEntry(
    string Id,
    string Title,
    string Category,
    string ShortcutHint
);

public sealed record CaptureKindOption(
    FfiItemKind Kind,
    string Label
);

public sealed record BlobThumbnailLoadResult(
    byte[] Bytes,
    bool FromCache
);

public enum WorkspaceSearchMode
{
    Local,
    Hybrid,
    Semantic
}

public sealed record WorkspaceSearchHit(
    string ItemId,
    string Title,
    FfiItemKind Kind,
    string? FolderId,
    string Snippet,
    double Score,
    bool FromVault,
    bool IsRemote = false,
    uint? FtsRank = null,
    uint? VectorRank = null,
    double? VectorScore = null,
    IReadOnlyList<string>? Tags = null)
{
    public static WorkspaceSearchHit FromLocal(FfiSearchHit hit) => new(
        ItemId: hit.ItemId,
        Title: hit.Title,
        Kind: hit.Kind,
        FolderId: hit.FolderId,
        Snippet: hit.Snippet,
        Score: hit.Score,
        FromVault: hit.FromVault,
        IsRemote: false);

    public static WorkspaceSearchHit FromRemote(FfiRemoteSearchHit hit) => new(
        ItemId: hit.ItemId,
        Title: hit.Title,
        Kind: hit.Kind,
        FolderId: hit.FolderId,
        Snippet: hit.Snippet,
        Score: hit.Score,
        FromVault: hit.FromVault,
        IsRemote: true,
        FtsRank: hit.FtsRank,
        VectorRank: hit.VectorRank,
        VectorScore: hit.VectorScore,
        Tags: hit.Tags);
}

public static class ItemDisplayHelpers
{
    public static string GetDisplayTitle(FfiItem item)
    {
        return string.IsNullOrWhiteSpace(item.Title) ? "Untitled" : item.Title;
    }

    public static string GetKindLabel(FfiItemKind kind)
    {
        return kind switch
        {
            FfiItemKind.Markdown => "Markdown",
            FfiItemKind.Plaintext => "Plain Text",
            FfiItemKind.Link => "Link",
            FfiItemKind.Html => "HTML",
            FfiItemKind.Json => "JSON",
            FfiItemKind.Jsonl => "JSONL",
            FfiItemKind.Xml => "XML",
            FfiItemKind.Image => "Image",
            FfiItemKind.Audio => "Audio",
            FfiItemKind.Video => "Video",
            FfiItemKind.File => "File",
            _ => kind.ToString()
        };
    }

    public static string GetKindShortBadge(FfiItemKind kind)
    {
        return kind switch
        {
            FfiItemKind.Markdown => "MD",
            FfiItemKind.Plaintext => "TXT",
            FfiItemKind.Link => "URL",
            FfiItemKind.Html => "HTML",
            FfiItemKind.Json => "JSON",
            FfiItemKind.Jsonl => "JSONL",
            FfiItemKind.Xml => "XML",
            FfiItemKind.Image => "IMG",
            FfiItemKind.Audio => "AUD",
            FfiItemKind.Video => "VID",
            FfiItemKind.File => "FILE",
            _ => "ITEM"
        };
    }

    public static IReadOnlyList<CaptureKindOption> DefaultCaptureKinds { get; } =
    [
        new CaptureKindOption(FfiItemKind.Markdown, "Markdown Note"),
        new CaptureKindOption(FfiItemKind.Plaintext, "Plain Text"),
        new CaptureKindOption(FfiItemKind.Link, "Web Link"),
        new CaptureKindOption(FfiItemKind.Json, "JSON Snippet"),
        new CaptureKindOption(FfiItemKind.Xml, "XML Document")
    ];
}

public enum WorkspaceExportFormat
{
    Markdown,
    Raw,
    Json
}

public static class WorkspaceExportFormatExtensions
{
    public static FfiExportFormat ToFfi(this WorkspaceExportFormat format) => format switch
    {
        WorkspaceExportFormat.Markdown => FfiExportFormat.Markdown,
        WorkspaceExportFormat.Raw => FfiExportFormat.Raw,
        WorkspaceExportFormat.Json => FfiExportFormat.Json,
        _ => throw new ArgumentOutOfRangeException(nameof(format), format, "Unsupported export format.")
    };

    public static WorkspaceExportFormat ToWorkspaceExportFormat(this FfiExportFormat format) => format switch
    {
        FfiExportFormat.Markdown => WorkspaceExportFormat.Markdown,
        FfiExportFormat.Raw => WorkspaceExportFormat.Raw,
        FfiExportFormat.Json => WorkspaceExportFormat.Json,
        _ => throw new ArgumentOutOfRangeException(nameof(format), format, "Unsupported FFI export format.")
    };

    public static string GetDisplayTitle(this WorkspaceExportFormat format) => format switch
    {
        WorkspaceExportFormat.Markdown => "Markdown",
        WorkspaceExportFormat.Raw => "Original File",
        WorkspaceExportFormat.Json => "JSON",
        _ => format.ToString()
    };
}

public sealed record WorkspaceExportedItem(
    string Filename,
    string MimeType,
    byte[] Bytes,
    string? TextPreview = null)
{
    public static WorkspaceExportedItem FromFfi(FfiExportedItem exported)
    {
        ArgumentNullException.ThrowIfNull(exported);
        return new WorkspaceExportedItem(
            Filename: exported.Filename,
            MimeType: exported.MimeType,
            Bytes: exported.Bytes,
            TextPreview: exported.TextPreview);
    }
}

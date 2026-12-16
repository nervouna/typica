using System.Diagnostics;
using Typica.Core.Ffi;

namespace Typica.Core;

public sealed class TypicaWorkspaceBridge : IDisposable
{
    public const ulong DefaultBlobMaxBytes = 512UL * 1024UL * 1024UL;
    public const string DefaultActor = "windows-desktop";

    private readonly TypicaWorkspace _workspace;
    private bool _disposed;

    private TypicaWorkspaceBridge(TypicaWorkspace workspace, string workspaceIdentifier)
    {
        _workspace = workspace;
        WorkspaceIdentifier = workspaceIdentifier;
    }

    public string WorkspaceIdentifier { get; }

    public static StorageLocations DefaultStorageLocations(string? rootDirectory = null)
    {
        var baseRoot = string.IsNullOrWhiteSpace(rootDirectory)
            ? Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "Typica")
            : rootDirectory;

        return new StorageLocations(
            DatabasePath: Path.Combine(baseRoot, "typica.db"),
            BlobsDirectory: Path.Combine(baseRoot, "blobs"),
            ConfigDirectory: Path.Combine(baseRoot, "config"),
            BlobMaxBytes: DefaultBlobMaxBytes
        );
    }

    public static TypicaWorkspaceBridge Open(StorageLocations locations)
    {
        ArgumentNullException.ThrowIfNull(locations);
        var dbDir = Path.GetDirectoryName(locations.DatabasePath);
        if (!string.IsNullOrWhiteSpace(dbDir))
        {
            Directory.CreateDirectory(dbDir);
        }
        Directory.CreateDirectory(locations.BlobsDirectory);
        Directory.CreateDirectory(locations.ConfigDirectory);

        var workspace = TypicaWorkspace.Open(
            locations.DatabasePath,
            locations.BlobsDirectory,
            locations.BlobMaxBytes);
        return new TypicaWorkspaceBridge(workspace, Path.GetFullPath(locations.DatabasePath));
    }

    public static TypicaWorkspaceBridge Open(
        string databasePath,
        string blobsDirectory,
        ulong blobMaxBytes = DefaultBlobMaxBytes)
    {
        var locations = new StorageLocations(
            DatabasePath: databasePath,
            BlobsDirectory: blobsDirectory,
            ConfigDirectory: Path.Combine(Path.GetDirectoryName(databasePath) ?? blobsDirectory, "config"),
            BlobMaxBytes: blobMaxBytes);
        return Open(locations);
    }

    public static TypicaWorkspaceBridge OpenInMemory(string blobsDirectory)
    {
        Directory.CreateDirectory(blobsDirectory);
        var workspace = TypicaWorkspace.OpenInMemory(blobsDirectory);
        return new TypicaWorkspaceBridge(workspace, $"memory:{Path.GetFullPath(blobsDirectory)}");
    }

    public static (TypicaWorkspaceBridge Bridge, FfiColdStartSnapshot Snapshot, double ElapsedMs) OpenAndColdStart(
        StorageLocations locations,
        uint recentLimit = 100)
    {
        var stopwatch = Stopwatch.StartNew();
        var bridge = Open(locations);
        var snapshot = bridge.ColdStartSnapshot(recentLimit);
        stopwatch.Stop();
        return (bridge, snapshot, stopwatch.Elapsed.TotalMilliseconds);
    }

    public FfiColdStartSnapshot ColdStartSnapshot(uint recentLimit = 100)
    {
        ThrowIfDisposed();
        return _workspace.ColdStartSnapshot(recentLimit);
    }

    public IReadOnlyList<FfiItem> ListItems(FfiItemFilter filter)
    {
        ThrowIfDisposed();
        return _workspace.ListItems(filter);
    }

    public IReadOnlyList<FfiItem> ListItemsByTag(
        string tagName,
        uint maxResults = 200,
        bool includeDeleted = false,
        uint pageSize = 200)
    {
        ThrowIfDisposed();
        if (string.IsNullOrWhiteSpace(tagName) || maxResults == 0 || pageSize == 0)
        {
            return [];
        }

        var matched = new List<FfiItem>();
        uint offset = 0;

        while (matched.Count < maxResults)
        {
            var page = _workspace.ListItems(new FfiItemFilter(
                FolderId: null,
                Kind: null,
                PinnedOnly: false,
                Archived: null,
                IncludeDeleted: includeDeleted,
                Limit: pageSize,
                Offset: offset));
            if (page.Count == 0)
            {
                break;
            }

            foreach (var item in page)
            {
                var detail = _workspace.GetItem(item.Id);
                if (detail is not null &&
                    detail.Tags.Any(t => string.Equals(t.Name, tagName, StringComparison.Ordinal)))
                {
                    matched.Add(detail.Item);
                    if (matched.Count >= maxResults)
                    {
                        break;
                    }
                }
            }

            if (page.Count < pageSize)
            {
                break;
            }
            offset += pageSize;
        }

        return matched;
    }

    public FfiItemDetail? GetItem(string id)
    {
        ThrowIfDisposed();
        return _workspace.GetItem(id);
    }

    public FfiItemDetail CreateItem(FfiItemCreate input, string actor = DefaultActor)
    {
        ThrowIfDisposed();
        return _workspace.CreateItem(input, actor);
    }

    public FfiItemDetail CreateItemWithBlob(
        FfiItemCreate input,
        string? blobSha256,
        string? mimeType,
        string actor = DefaultActor)
    {
        ThrowIfDisposed();
        return _workspace.CreateItemWithBlob(input, blobSha256, mimeType, actor);
    }

    public FfiItemDetail PatchItem(string id, FfiItemPatch patch, string actor = DefaultActor)
    {
        ThrowIfDisposed();
        return _workspace.PatchItem(id, patch, actor);
    }

    public void DeleteItem(string id, bool permanent = false, string actor = DefaultActor)
    {
        ThrowIfDisposed();
        _workspace.DeleteItem(id, permanent, actor);
    }

    public IReadOnlyList<FfiItemRevision> ListItemRevisions(string itemId)
    {
        ThrowIfDisposed();
        return _workspace.ListItemRevisions(itemId);
    }

    public FfiItemDetail RestoreItemRevision(string itemId, ulong revision, string actor = DefaultActor)
    {
        ThrowIfDisposed();
        return _workspace.RestoreItemRevision(itemId, revision, actor);
    }

    public IReadOnlyList<FfiItemLinkNeighbor> GetBacklinks(string itemId)
    {
        ThrowIfDisposed();
        return _workspace.GetBacklinks(itemId);
    }

    public IReadOnlyList<FfiFolder> ListFolders(string? parentId = null, bool includeDeleted = false)
    {
        ThrowIfDisposed();
        return _workspace.ListFolders(parentId, includeDeleted);
    }

    public FfiFolder CreateFolder(string name, string? parentId = null, bool isVault = false)
    {
        ThrowIfDisposed();
        return _workspace.CreateFolder(name, parentId, isVault);
    }

    public void DeleteFolder(string id, bool permanent = false)
    {
        ThrowIfDisposed();
        _workspace.DeleteFolder(id, permanent);
    }

    public IReadOnlyList<FfiTag> ListTags(string? query = null, bool includeDeleted = false)
    {
        ThrowIfDisposed();
        return _workspace.ListTags(query, includeDeleted);
    }

    public FfiTag CreateTag(string name, string? color = null)
    {
        ThrowIfDisposed();
        return _workspace.CreateTag(name, color);
    }

    public IReadOnlyList<FfiSearchHit> Search(
        string query,
        FfiItemKind? kind = null,
        string? folderId = null,
        uint limit = 100,
        uint offset = 0)
    {
        ThrowIfDisposed();
        return _workspace.Search(query, kind, folderId, limit, offset);
    }

    public string RegisterLocalBlob(string mimeType, byte[] bytes, bool pinned = false)
    {
        ThrowIfDisposed();
        return _workspace.RegisterLocalBlob(mimeType, bytes, pinned);
    }

    public byte[]? GetCachedBlob(string sha256)
    {
        ThrowIfDisposed();
        return _workspace.GetCachedBlob(sha256);
    }

    public void PutCachedBlob(string expectedSha256, byte[] bytes, bool pinned = false)
    {
        ThrowIfDisposed();
        _workspace.PutCachedBlob(expectedSha256, bytes, pinned);
    }

    public string? GetConfig(string key)
    {
        ThrowIfDisposed();
        return _workspace.GetConfig(key);
    }

    public ulong SetConfig(string key, string valueJson, ulong? baseRevision = null)
    {
        ThrowIfDisposed();
        return _workspace.SetConfig(key, valueJson, baseRevision);
    }

    public void SetLastOpenItemId(string? itemId)
    {
        ThrowIfDisposed();
        _workspace.SetLastOpenItemId(itemId);
    }

    public ulong OutboxPendingCount()
    {
        ThrowIfDisposed();
        return _workspace.OutboxPendingCount();
    }

    public void ConfigureSync(WorkspaceSyncConfiguration config)
    {
        ThrowIfDisposed();
        ArgumentNullException.ThrowIfNull(config);
        var normalizedBaseUrl = EndpointValidator.NormalizeOrThrow(config.BaseUrl);
        _workspace.ConfigureSync(new FfiSyncConfig(normalizedBaseUrl, config.BearerToken, config.DeviceId));
    }

    public FfiSyncReport SyncNow()
    {
        ThrowIfDisposed();
        return _workspace.SyncNow();
    }

    public FfiSyncReport PullNow()
    {
        ThrowIfDisposed();
        return _workspace.PullNow();
    }

    public FfiSyncReport PushNow()
    {
        ThrowIfDisposed();
        return _workspace.PushNow();
    }

    public FfiVaultSetupResult SetupVault(string passphrase)
    {
        ThrowIfDisposed();
        return _workspace.SetupVault(passphrase);
    }

    public bool UnlockVault(string passphrase)
    {
        ThrowIfDisposed();
        return _workspace.UnlockVault(passphrase);
    }

    public bool UnlockVaultWithRecoveryKey(string recoveryKey)
    {
        ThrowIfDisposed();
        return _workspace.UnlockVaultWithRecoveryKey(recoveryKey);
    }

    public FfiVaultSetupResult RecoverVaultWithRecoveryKey(string recoveryKey, string newPassphrase)
    {
        ThrowIfDisposed();
        return _workspace.RecoverVaultWithRecoveryKey(recoveryKey, newPassphrase);
    }

    public void LockVault()
    {
        ThrowIfDisposed();
        _workspace.LockVault();
    }

    public bool IsVaultUnlocked()
    {
        ThrowIfDisposed();
        return _workspace.IsVaultUnlocked();
    }

    public byte[] DeriveVaultDraftKey()
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        return _workspace.DeriveVaultDraftKey();
    }

    public void ImportVaultParams(string vaultKdfSalt, string vaultKeyCheck)
    {
        ThrowIfDisposed();
        _workspace.ImportVaultParams(vaultKdfSalt, vaultKeyCheck);
    }

    public void SetLocalPin(string pin)
    {
        ThrowIfDisposed();
        _workspace.SetLocalPin(pin);
    }

    public bool VerifyLocalPin(string pin)
    {
        ThrowIfDisposed();
        return _workspace.VerifyLocalPin(pin);
    }

    public static FfiMarkdownDocument ParseMarkdown(string source) =>
        FfiMarkdownDocument.Parse(source);

    public static FfiKeymapEngine CreateKeymapEngine(FfiKeymapMode mode) =>
        FfiKeymapEngine.New(mode);

    public static IReadOnlyList<FfiCommandDescriptor> ListKeymapCommands() =>
        TypicaFfiMethods.ListKeymapCommands();

    public static IReadOnlyList<FfiResolvedTheme> BuiltinThemePresets() =>
        TypicaFfiMethods.BuiltinThemePresets();

    public static FfiResolvedTheme ResolveTheme(string id) =>
        TypicaFfiMethods.ResolveTheme(id);

    public static FfiResolvedTheme ResolveCustomThemeJson(string json) =>
        TypicaFfiMethods.ResolveCustomThemeJson(json);

    public static string FormatJson(string input, bool pretty = true) =>
        TypicaFfiMethods.FormatJson(input, pretty);

    public static void ValidateJson(string input) =>
        TypicaFfiMethods.ValidateJson(input);

    public static string EvaluateJsonPath(string input, string path) =>
        TypicaFfiMethods.EvaluateJsonpathJson(input, path);

    public static string ApplyJsonPatch(string input, string patchJson) =>
        TypicaFfiMethods.ApplyJsonPatchJson(input, patchJson);

    public static FfiJsonlViewport QueryJsonlText(
        string input,
        string? filterField,
        string? filterOp,
        string? filterValue,
        IReadOnlyList<string> fields,
        ulong offset,
        ulong limit) =>
        TypicaFfiMethods.QueryJsonlText(input, filterField, filterOp, filterValue, fields, offset, limit);

    public static IReadOnlyList<FfiXmlNode> QueryXmlNodes(string input, string xpath) =>
        TypicaFfiMethods.QueryXmlNodes(input, xpath);

    public static IReadOnlyList<FfiExtractedLink> ExtractLinks(string content) =>
        TypicaFfiMethods.ExtractLinks(content);

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }
        _disposed = true;
        _workspace.Dispose();
    }

    private void ThrowIfDisposed()
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
    }
}

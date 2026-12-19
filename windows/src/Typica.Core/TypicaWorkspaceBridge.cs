using System.Diagnostics;
using System.Text.Json;
using System.Text.Json.Serialization;
using Typica.Core.Ffi;
using Typica.Core.Security;

namespace Typica.Core;

public sealed record PendingThumbnailUploadRecord(
    [property: JsonPropertyName("sha256")] string Sha256,
    [property: JsonPropertyName("mime_type")] string MimeType,
    [property: JsonPropertyName("created_at_ms")] long CreatedAtMs
);

public sealed class TypicaWorkspaceBridge : IDisposable
{
    public const ulong DefaultBlobMaxBytes = 512UL * 1024UL * 1024UL;
    public const string DefaultActor = "windows-desktop";
    private const string AiGlobalEnabledConfigKey = "ai.global_enabled";
    public const string KeymapModeConfigKey = "editor.keymap_mode";
    public const string KeymapModeRemoteConfigKey = "keymap.mode";
    public const string KeymapOverridesConfigKey = "keymap.overrides";

    private readonly record struct ConfigKeyOwnership(ulong MutationEpoch, ulong LastReadSeq, ulong StaleEpoch);

    private readonly TypicaWorkspace _workspace;
    private readonly object _pendingThumbGate = new();
    private readonly object _configCacheGate = new();
    private readonly Dictionary<string, Dictionary<string, FfiConfigEntry>> _endpointConfigCaches = new(StringComparer.OrdinalIgnoreCase);
    private readonly Dictionary<string, Dictionary<string, ConfigKeyOwnership>> _endpointConfigOwnership = new(StringComparer.OrdinalIgnoreCase);
    private string? _activeEndpointKey;
    private ulong _configEndpointGeneration;
    private ulong _nextConfigReadSeq;
    private long _vaultLockEpoch;
    private bool _isSyncConfigured;
    private bool _disposed;

    internal bool IsSyncConfigured => Volatile.Read(ref _isSyncConfigured);

    internal long VaultLockEpoch
    {
        get
        {
            lock (_configCacheGate)
            {
                return _vaultLockEpoch;
            }
        }
    }

    private TypicaWorkspaceBridge(
        TypicaWorkspace workspace,
        string workspaceIdentifier,
        string blobsDirectory,
        string configDirectory)
    {
        _workspace = workspace;
        WorkspaceIdentifier = workspaceIdentifier;
        BlobsDirectory = blobsDirectory;
        ConfigDirectory = configDirectory;
    }

    public string WorkspaceIdentifier { get; }

    public string BlobsDirectory { get; }

    public string ConfigDirectory { get; }

    public string ThumbnailsDirectory => Path.Combine(BlobsDirectory, "thumbs");

    public string PendingThumbnailsDirectory => Path.Combine(BlobsDirectory, "pending-thumbs");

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
        return new TypicaWorkspaceBridge(
            workspace,
            Path.GetFullPath(locations.DatabasePath),
            Path.GetFullPath(locations.BlobsDirectory),
            Path.GetFullPath(locations.ConfigDirectory));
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
        var fullBlobs = Path.GetFullPath(blobsDirectory);
        var workspace = TypicaWorkspace.OpenInMemory(fullBlobs);
        return new TypicaWorkspaceBridge(
            workspace,
            $"memory:{fullBlobs}",
            fullBlobs,
            Path.Combine(fullBlobs, "config"));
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

    public WorkspaceExportedItem ExportItem(string itemId, WorkspaceExportFormat format)
    {
        ThrowIfDisposed();
        ArgumentException.ThrowIfNullOrWhiteSpace(itemId);
        return WorkspaceExportedItem.FromFfi(_workspace.ExportItem(itemId, format.ToFfi()));
    }

    public Task<WorkspaceExportedItem> ExportItemAsync(
        string itemId,
        WorkspaceExportFormat format,
        CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        ArgumentException.ThrowIfNullOrWhiteSpace(itemId);
        return Task.Run(() =>
        {
            cancellationToken.ThrowIfCancellationRequested();
            return ExportItem(itemId, format);
        }, cancellationToken);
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

    public FfiFolder UpdateFolder(string id, FfiFolderPatch patch)
    {
        ThrowIfDisposed();
        ArgumentException.ThrowIfNullOrWhiteSpace(id);
        ArgumentNullException.ThrowIfNull(patch);
        return _workspace.UpdateFolder(id, patch);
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

    public void DeleteTag(string id, bool permanent = false)
    {
        ThrowIfDisposed();
        ArgumentException.ThrowIfNullOrWhiteSpace(id);
        _workspace.DeleteTag(id, permanent);
    }

    public IReadOnlyList<FfiItem> ListTrashedItems(uint maxResults = 200, uint pageSize = 200)
    {
        ThrowIfDisposed();
        if (maxResults == 0 || pageSize == 0)
        {
            return [];
        }

        var trashed = new List<FfiItem>();
        uint offset = 0;

        while (trashed.Count < maxResults)
        {
            var page = _workspace.ListItems(new FfiItemFilter(
                FolderId: null,
                Kind: null,
                PinnedOnly: false,
                Archived: null,
                IncludeDeleted: true,
                Limit: pageSize,
                Offset: offset));
            if (page.Count == 0)
            {
                break;
            }

            foreach (var item in page)
            {
                if (item.DeletedAt is not null)
                {
                    trashed.Add(item);
                    if (trashed.Count >= maxResults)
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

        return trashed;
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

    public bool IsVaultFolder(string? folderId)
    {
        ThrowIfDisposed();
        if (string.IsNullOrWhiteSpace(folderId))
        {
            return false;
        }
        return BuildVaultFolderIdSet().Contains(folderId);
    }

    public bool IsItemVaultProtected(FfiItem item)
    {
        ThrowIfDisposed();
        ArgumentNullException.ThrowIfNull(item);
        return item.EncryptionMode == FfiEncryptionMode.E2eeV1
            || item.DecryptionLocked
            || IsVaultFolder(item.FolderId);
    }

    public bool IsItemIdVaultProtected(string? itemId)
    {
        ThrowIfDisposed();
        if (string.IsNullOrWhiteSpace(itemId))
        {
            return false;
        }
        try
        {
            var detail = _workspace.GetItem(itemId);
            return detail is not null && IsItemVaultProtected(detail.Item);
        }
        catch (FfiException.VaultLocked)
        {
            return true;
        }
        catch (FfiException.Auth)
        {
            return true;
        }
    }

    public FfiRemoteSearchResult RemoteSearch(
        string query,
        FfiRemoteSearchMode mode = FfiRemoteSearchMode.Hybrid,
        string? folderId = null,
        FfiItemKind? kind = null,
        uint limit = 50,
        uint offset = 0)
    {
        ThrowIfDisposed();
        ArgumentException.ThrowIfNullOrWhiteSpace(query);
        if (IsVaultFolder(folderId))
        {
            throw new VaultIsolationException("Privacy Vault folders are excluded from remote search.");
        }

        var vaultFolders = BuildVaultFolderIdSet();
        var raw = _workspace.RemoteSearch(query, mode, folderId, kind, limit, offset);
        var filtered = raw.Results
            .Where(hit => !hit.FromVault
                && !IsItemIdVaultProtected(hit.ItemId)
                && (string.IsNullOrWhiteSpace(hit.FolderId) || !vaultFolders.Contains(hit.FolderId)))
            .ToList();
        var removedCount = (ulong)(raw.Results.Count - filtered.Count);
        var adjustedTotal = raw.Total >= removedCount ? raw.Total - removedCount : (ulong)filtered.Count;
        return raw with
        {
            Total = adjustedTotal,
            Results = filtered
        };
    }

    public Task<FfiRemoteSearchResult> RemoteSearchAsync(
        string query,
        FfiRemoteSearchMode mode = FfiRemoteSearchMode.Hybrid,
        string? folderId = null,
        FfiItemKind? kind = null,
        uint limit = 50,
        uint offset = 0,
        CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        return Task.Run(() => RemoteSearch(query, mode, folderId, kind, limit, offset), cancellationToken);
    }

    public FfiGraphSnapshot QueryGraph(string? folderId = null, bool includeVault = false)
    {
        ThrowIfDisposed();
        var effectiveIncludeVault = includeVault && _workspace.IsVaultUnlocked();
        if (!effectiveIncludeVault && IsVaultFolder(folderId))
        {
            return new FfiGraphSnapshot([], []);
        }
        var snapshot = _workspace.QueryGraph(folderId, effectiveIncludeVault);
        return effectiveIncludeVault ? snapshot : StripVaultNodesFromSnapshot(snapshot);
    }

    public Task<FfiGraphSnapshot> QueryGraphAsync(
        string? folderId = null,
        bool includeVault = false,
        CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        return Task.Run(() => QueryGraph(folderId, includeVault), cancellationToken);
    }

    public FfiGraphSnapshot FetchRemoteGraph(string? folderId = null)
    {
        ThrowIfDisposed();
        if (IsVaultFolder(folderId))
        {
            throw new VaultIsolationException("Privacy Vault folders are excluded from remote graph queries.");
        }
        var snapshot = _workspace.FetchRemoteGraph(folderId);
        return StripVaultNodesFromSnapshot(snapshot);
    }

    public Task<FfiGraphSnapshot> FetchRemoteGraphAsync(
        string? folderId = null,
        CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        return Task.Run(() => FetchRemoteGraph(folderId), cancellationToken);
    }

    public FfiAiIndexStatusResult GetAiIndexStatus(string itemId)
    {
        ThrowIfDisposed();
        ArgumentException.ThrowIfNullOrWhiteSpace(itemId);
        if (IsItemIdVaultProtected(itemId))
        {
            throw new VaultIsolationException("Encrypted Privacy Vault (e2ee_v1) items are excluded from AI indexing.");
        }
        return _workspace.GetAiIndexStatus(itemId);
    }

    public Task<FfiAiIndexStatusResult> GetAiIndexStatusAsync(
        string itemId,
        CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        return Task.Run(() => GetAiIndexStatus(itemId), cancellationToken);
    }

    public FfiAiReindexResult TriggerAiReindex(string itemId)
    {
        ThrowIfDisposed();
        ArgumentException.ThrowIfNullOrWhiteSpace(itemId);
        if (IsItemIdVaultProtected(itemId))
        {
            throw new VaultIsolationException("Encrypted Privacy Vault (e2ee_v1) items are excluded from AI indexing.");
        }
        return _workspace.TriggerAiReindex(itemId);
    }

    public Task<FfiAiReindexResult> TriggerAiReindexAsync(
        string itemId,
        CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        return Task.Run(() => TriggerAiReindex(itemId), cancellationToken);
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
        lock (_configCacheGate)
        {
            if (_activeEndpointKey is not null
                && _endpointConfigCaches.TryGetValue(_activeEndpointKey, out var endpointCache))
            {
                var trimmed = key?.Trim() ?? string.Empty;
                return endpointCache.TryGetValue(trimmed, out var cached) ? cached.ValueJson : null;
            }
        }
        return _workspace.GetConfig(key);
    }

    public ulong SetConfig(string key, string valueJson, ulong? baseRevision = null)
    {
        ThrowIfDisposed();
        lock (_configCacheGate)
        {
            var revision = _workspace.SetConfig(key, valueJson, baseRevision);
            if (_activeEndpointKey is not null)
            {
                var trimmed = key.Trim();
                CommitConfigKeyFromStorageLocked(_activeEndpointKey, trimmed);
                AdvanceConfigMutationEpochLocked(_activeEndpointKey, trimmed);
            }
            return revision;
        }
    }

    public FfiConfigEntry? GetCachedConfig(string key)
    {
        ThrowIfDisposed();
        var trimmed = key?.Trim() ?? string.Empty;
        if (trimmed.Length == 0 || trimmed.Length > 128)
        {
            return _workspace.GetCachedConfig(key);
        }
        lock (_configCacheGate)
        {
            if (_activeEndpointKey is not null
                && _endpointConfigCaches.TryGetValue(_activeEndpointKey, out var endpointCache))
            {
                return endpointCache.TryGetValue(trimmed, out var cached) ? cached : null;
            }
        }
        return _workspace.GetCachedConfig(key);
    }

    public IReadOnlyList<FfiConfigEntry> ListCachedConfigs(string? prefix = null)
    {
        ThrowIfDisposed();
        lock (_configCacheGate)
        {
            if (_activeEndpointKey is not null
                && _endpointConfigCaches.TryGetValue(_activeEndpointKey, out var endpointCache))
            {
                IEnumerable<FfiConfigEntry> entries = endpointCache.Values;
                if (!string.IsNullOrEmpty(prefix))
                {
                    entries = entries.Where(e => e.Key.StartsWith(prefix, StringComparison.Ordinal));
                }
                return entries.OrderBy(e => e.Key, StringComparer.Ordinal).ToList();
            }
        }
        return _workspace.ListCachedConfigs(prefix);
    }

    public FfiAiGlobalPolicy GetCachedAiGlobalEnabled()
    {
        ThrowIfDisposed();
        lock (_configCacheGate)
        {
            if (_activeEndpointKey is not null
                && _endpointConfigCaches.TryGetValue(_activeEndpointKey, out var endpointCache))
            {
                endpointCache.TryGetValue(AiGlobalEnabledConfigKey, out var entry);
                return ParseAiGlobalPolicyFromEntry(entry);
            }
        }
        return _workspace.GetCachedAiGlobalEnabled();
    }

    public FfiAiGlobalPolicy SetLocalAiGlobalEnabled(bool enabled, ulong? baseRevision = null)
    {
        ThrowIfDisposed();
        lock (_configCacheGate)
        {
            var policy = _workspace.SetLocalAiGlobalEnabled(enabled, baseRevision);
            if (_activeEndpointKey is not null)
            {
                CommitConfigKeyFromStorageLocked(_activeEndpointKey, AiGlobalEnabledConfigKey);
                AdvanceConfigMutationEpochLocked(_activeEndpointKey, AiGlobalEnabledConfigKey);
            }
            return policy;
        }
    }

    public FfiConfigEntry? GetRemoteConfig(string key)
    {
        ThrowIfDisposed();
        var trimmedKey = key?.Trim() ?? string.Empty;
        var (opGen, opKey, staleEpochBefore, mutationEpochBefore, readSeq) = CaptureConfigOpContext(trimmedKey);
        var entry = _workspace.GetRemoteConfig(key);
        CommitRemoteConfigEntryIfCurrent(
            opGen,
            opKey,
            staleEpochBefore,
            mutationEpochBefore,
            readSeq,
            trimmedKey,
            entry,
            isMutation: false);
        return entry;
    }

    public Task<FfiConfigEntry?> GetRemoteConfigAsync(string key, CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        return Task.Run(() =>
        {
            cancellationToken.ThrowIfCancellationRequested();
            return GetRemoteConfig(key);
        }, cancellationToken);
    }

    public FfiConfigEntry PutRemoteConfig(string key, string valueJson, ulong? baseRevision = null)
    {
        ThrowIfDisposed();
        var trimmedKey = key?.Trim() ?? string.Empty;
        var (opGen, opKey, staleEpochBefore, mutationEpochBefore, readSeq) = CaptureConfigOpContext(trimmedKey);
        var entry = _workspace.PutRemoteConfig(key, valueJson, baseRevision);
        CommitRemoteConfigEntryIfCurrent(
            opGen,
            opKey,
            staleEpochBefore,
            mutationEpochBefore,
            readSeq,
            entry.Key,
            entry,
            isMutation: true);
        return entry;
    }

    public Task<FfiConfigEntry> PutRemoteConfigAsync(
        string key,
        string valueJson,
        ulong? baseRevision = null,
        CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        return Task.Run(() =>
        {
            cancellationToken.ThrowIfCancellationRequested();
            return PutRemoteConfig(key, valueJson, baseRevision);
        }, cancellationToken);
    }

    public FfiAiGlobalPolicy GetAiGlobalEnabled()
    {
        ThrowIfDisposed();
        var (opGen, opKey, staleEpochBefore, mutationEpochBefore, readSeq) = CaptureConfigOpContext(AiGlobalEnabledConfigKey);
        var policy = _workspace.GetAiGlobalEnabled();
        var fallbackEntry = policy.Configured
            ? new FfiConfigEntry(
                policy.Key,
                policy.Enabled ? "true" : "false",
                policy.Revision ?? 0,
                policy.UpdatedAt ?? 0)
            : null;
        CommitRemoteConfigEntryIfCurrent(
            opGen,
            opKey,
            staleEpochBefore,
            mutationEpochBefore,
            readSeq,
            AiGlobalEnabledConfigKey,
            fallbackEntry,
            isMutation: false);
        return policy;
    }

    public Task<FfiAiGlobalPolicy> GetAiGlobalEnabledAsync(CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        return Task.Run(() =>
        {
            cancellationToken.ThrowIfCancellationRequested();
            return GetAiGlobalEnabled();
        }, cancellationToken);
    }

    public FfiAiGlobalPolicy SetAiGlobalEnabled(bool enabled, ulong? baseRevision = null)
    {
        ThrowIfDisposed();
        var (opGen, opKey, staleEpochBefore, mutationEpochBefore, readSeq) = CaptureConfigOpContext(AiGlobalEnabledConfigKey);
        var policy = _workspace.SetAiGlobalEnabled(enabled, baseRevision);
        var entry = new FfiConfigEntry(
            policy.Key,
            policy.Enabled ? "true" : "false",
            policy.Revision ?? 0,
            policy.UpdatedAt ?? 0);
        CommitRemoteConfigEntryIfCurrent(
            opGen,
            opKey,
            staleEpochBefore,
            mutationEpochBefore,
            readSeq,
            AiGlobalEnabledConfigKey,
            entry,
            isMutation: true);
        return policy;
    }

    public Task<FfiAiGlobalPolicy> SetAiGlobalEnabledAsync(
        bool enabled,
        ulong? baseRevision = null,
        CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        return Task.Run(() =>
        {
            cancellationToken.ThrowIfCancellationRequested();
            return SetAiGlobalEnabled(enabled, baseRevision);
        }, cancellationToken);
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
        lock (_configCacheGate)
        {
            var previousKey = _activeEndpointKey;
            if (previousKey is null)
            {
                var initialEntries = _workspace.ListCachedConfigs(null);
                var seeded = new Dictionary<string, FfiConfigEntry>(StringComparer.Ordinal);
                foreach (var entry in initialEntries)
                {
                    seeded[entry.Key] = entry;
                }
                _endpointConfigCaches[normalizedBaseUrl] = seeded;
                _activeEndpointKey = normalizedBaseUrl;
            }
            else if (!string.Equals(previousKey, normalizedBaseUrl, StringComparison.OrdinalIgnoreCase))
            {
                _configEndpointGeneration++;
                _activeEndpointKey = normalizedBaseUrl;
                if (!_endpointConfigCaches.ContainsKey(normalizedBaseUrl))
                {
                    _endpointConfigCaches[normalizedBaseUrl] = new Dictionary<string, FfiConfigEntry>(StringComparer.Ordinal);
                }
            }
            _workspace.ConfigureSync(new FfiSyncConfig(normalizedBaseUrl, config.BearerToken, config.DeviceId));
            Volatile.Write(ref _isSyncConfigured, true);
        }
    }

    internal void ClearSyncConfigurationState()
    {
        Volatile.Write(ref _isSyncConfigured, false);
    }

    public FfiSyncReport SyncNow()
    {
        ThrowIfDisposed();
        var (opGen, opKey, ownershipBeforeByKey, beforeByKey) = CaptureSyncConfigDiffContext();
        var report = _workspace.SyncNow();
        ReconcileConfigDiffAfterSync(opGen, opKey, ownershipBeforeByKey, beforeByKey);
        DrainPendingBlobThumbnailUploads();
        return report;
    }

    public FfiSyncReport PullNow()
    {
        ThrowIfDisposed();
        var (opGen, opKey, ownershipBeforeByKey, beforeByKey) = CaptureSyncConfigDiffContext();
        var report = _workspace.PullNow();
        ReconcileConfigDiffAfterSync(opGen, opKey, ownershipBeforeByKey, beforeByKey);
        return report;
    }

    public FfiSyncReport PushNow()
    {
        ThrowIfDisposed();
        return _workspace.PushNow();
    }

    public void UploadBlob(string sha256)
    {
        ThrowIfDisposed();
        _workspace.UploadBlob(sha256);
    }

    public Task UploadBlobAsync(string sha256, CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        return Task.Run(() => UploadBlob(sha256), cancellationToken);
    }

    public byte[] FetchBlob(string sha256, bool pinned = false)
    {
        ThrowIfDisposed();
        return _workspace.FetchBlob(sha256, pinned);
    }

    public Task<byte[]> FetchBlobAsync(string sha256, bool pinned = false, CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        return Task.Run(() => FetchBlob(sha256, pinned), cancellationToken);
    }

    public void UploadBlobThumbnail(string sha256, byte[] bytes, string mimeType = "image/webp")
    {
        ThrowIfDisposed();
        _workspace.UploadBlobThumbnail(sha256, bytes, mimeType);
        try
        {
            PutCachedBlobThumbnail(sha256, bytes);
        }
        catch
        {
        }
    }

    public Task UploadBlobThumbnailAsync(
        string sha256,
        byte[] bytes,
        string mimeType = "image/webp",
        CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        return Task.Run(() => UploadBlobThumbnail(sha256, bytes, mimeType), cancellationToken);
    }

    public byte[]? FetchBlobThumbnail(string sha256)
    {
        ThrowIfDisposed();
        var fetched = _workspace.FetchBlobThumbnail(sha256);
        if (fetched is { Length: > 0 })
        {
            try
            {
                PutCachedBlobThumbnail(sha256, fetched);
            }
            catch
            {
            }
        }
        return fetched;
    }

    public Task<byte[]?> FetchBlobThumbnailAsync(string sha256, CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        return Task.Run(() => FetchBlobThumbnail(sha256), cancellationToken);
    }

    public byte[]? GetCachedBlobThumbnail(string sha256)
    {
        ThrowIfDisposed();
        var path = CachedThumbnailPath(sha256);
        if (!File.Exists(path))
        {
            return null;
        }
        var bytes = File.ReadAllBytes(path);
        return bytes.Length > 0 ? bytes : null;
    }

    public void PutCachedBlobThumbnail(string sha256, byte[] bytes)
    {
        ThrowIfDisposed();
        ArgumentNullException.ThrowIfNull(bytes);
        if (bytes.Length == 0)
        {
            throw new ArgumentException("Thumbnail payload must not be empty.", nameof(bytes));
        }
        var path = CachedThumbnailPath(sha256);
        var dir = Path.GetDirectoryName(path);
        if (!string.IsNullOrEmpty(dir))
        {
            Directory.CreateDirectory(dir);
        }
        var tempPath = $"{path}.{Guid.NewGuid():N}.tmp";
        File.WriteAllBytes(tempPath, bytes);
        File.Move(tempPath, path, overwrite: true);
    }

    public void QueuePendingBlobThumbnailUpload(string sha256, string mimeType = "image/webp")
    {
        ThrowIfDisposed();
        if (!IsValidSha256(sha256))
        {
            throw new ArgumentException($"Invalid sha256: {sha256}", nameof(sha256));
        }
        var effectiveMime = string.IsNullOrWhiteSpace(mimeType) ? "image/webp" : mimeType.Trim();
        var record = new PendingThumbnailUploadRecord(
            sha256,
            effectiveMime,
            DateTimeOffset.UtcNow.ToUnixTimeMilliseconds());
        var path = PendingThumbnailRecordPath(sha256);
        lock (_pendingThumbGate)
        {
            Directory.CreateDirectory(PendingThumbnailsDirectory);
            var tempPath = $"{path}.{Guid.NewGuid():N}.tmp";
            File.WriteAllText(tempPath, JsonSerializer.Serialize(record));
            File.Move(tempPath, path, overwrite: true);
        }
    }

    public void ClearPendingBlobThumbnailUpload(string sha256)
    {
        ThrowIfDisposed();
        if (!IsValidSha256(sha256))
        {
            return;
        }
        var path = PendingThumbnailRecordPath(sha256);
        lock (_pendingThumbGate)
        {
            if (File.Exists(path))
            {
                File.Delete(path);
            }
        }
    }

    public IReadOnlyList<PendingThumbnailUploadRecord> ListPendingBlobThumbnailUploads()
    {
        ThrowIfDisposed();
        lock (_pendingThumbGate)
        {
            if (!Directory.Exists(PendingThumbnailsDirectory))
            {
                return Array.Empty<PendingThumbnailUploadRecord>();
            }
            var list = new List<PendingThumbnailUploadRecord>();
            foreach (var file in Directory.EnumerateFiles(PendingThumbnailsDirectory, "*.json"))
            {
                try
                {
                    var rec = JsonSerializer.Deserialize<PendingThumbnailUploadRecord>(File.ReadAllText(file));
                    if (rec is not null && IsValidSha256(rec.Sha256))
                    {
                        list.Add(rec);
                    }
                }
                catch (JsonException)
                {
                }
            }
            return list.OrderBy(r => r.CreatedAtMs).ToList();
        }
    }

    public int DrainPendingBlobThumbnailUploads()
    {
        ThrowIfDisposed();
        var pending = ListPendingBlobThumbnailUploads();
        if (pending.Count == 0)
        {
            return 0;
        }

        var uploadedCount = 0;
        foreach (var record in pending)
        {
            if (IsSha256VaultProtected(record.Sha256))
            {
                ClearPendingBlobThumbnailUpload(record.Sha256);
                continue;
            }

            var thumbBytes = GetCachedBlobThumbnail(record.Sha256);
            if (thumbBytes is null || thumbBytes.Length == 0)
            {
                ClearPendingBlobThumbnailUpload(record.Sha256);
                continue;
            }

            try
            {
                if (GetCachedBlob(record.Sha256) is not null)
                {
                    UploadBlob(record.Sha256);
                }
                UploadBlobThumbnail(record.Sha256, thumbBytes, record.MimeType);
                ClearPendingBlobThumbnailUpload(record.Sha256);
                uploadedCount++;
            }
            catch
            {
            }
        }
        return uploadedCount;
    }

    public Task<int> DrainPendingBlobThumbnailUploadsAsync(CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        return Task.Run(DrainPendingBlobThumbnailUploads, cancellationToken);
    }

    public BlobThumbnailLoadResult? LoadBlobThumbnail(string sha256)
    {
        ThrowIfDisposed();
        var cached = GetCachedBlobThumbnail(sha256);
        if (cached is { Length: > 0 })
        {
            return new BlobThumbnailLoadResult(cached, FromCache: true);
        }
        var fetched = FetchBlobThumbnail(sha256);
        if (fetched is { Length: > 0 })
        {
            return new BlobThumbnailLoadResult(fetched, FromCache: false);
        }
        return null;
    }

    public Task<BlobThumbnailLoadResult?> LoadBlobThumbnailAsync(string sha256, CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        return Task.Run(() => LoadBlobThumbnail(sha256), cancellationToken);
    }

    public FfiWatchReport WatchSyncOnce(ulong? maxEvents = null, ulong? timeoutSecs = null, bool pullOnly = false)
    {
        ThrowIfDisposed();
        var (opGen, opKey, ownershipBeforeByKey, beforeByKey) = CaptureSyncConfigDiffContext();
        var report = _workspace.WatchSyncOnce(maxEvents, timeoutSecs, pullOnly);
        ReconcileConfigDiffAfterSync(opGen, opKey, ownershipBeforeByKey, beforeByKey);
        return report;
    }

    public Task<FfiWatchReport> WatchSyncOnceAsync(
        ulong? maxEvents = null,
        ulong? timeoutSecs = null,
        bool pullOnly = false,
        CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        return Task.Run(() => WatchSyncOnce(maxEvents, timeoutSecs, pullOnly), cancellationToken);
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

    public FfiVaultRotationResult RecoverVaultWithRemoteSync(
        string recoveryKey,
        string newPassphrase,
        string actor = DefaultActor)
    {
        ThrowIfDisposed();
        return _workspace.RecoverVaultWithRemoteSync(recoveryKey, newPassphrase, actor);
    }

    public Task<FfiVaultRotationResult> RecoverVaultWithRemoteSyncAsync(
        string recoveryKey,
        string newPassphrase,
        string actor = DefaultActor,
        CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        cancellationToken.ThrowIfCancellationRequested();
        return Task.Run(() =>
        {
            ThrowIfDisposed();
            cancellationToken.ThrowIfCancellationRequested();
            return _workspace.RecoverVaultWithRemoteSync(recoveryKey, newPassphrase, actor);
        }, cancellationToken);
    }

    public void LockVault()
    {
        ThrowIfDisposed();
        lock (_configCacheGate)
        {
            _configEndpointGeneration++;
            _vaultLockEpoch++;
        }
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

    public static void ValidateKeymapOverridesJson(string json)
    {
        ArgumentNullException.ThrowIfNull(json);
        TypicaFfiMethods.ValidateKeymapOverridesJson(json);
    }

    public static void ValidateRemoteKeymapOverridesJson(string json, bool locallyApproved)
    {
        ArgumentNullException.ThrowIfNull(json);
        TypicaFfiMethods.ValidateRemoteKeymapOverridesJson(json, locallyApproved);
    }

    public static IReadOnlyList<string> ListSensitiveRemoteKeymapCommands(string json)
    {
        ArgumentNullException.ThrowIfNull(json);
        return TypicaFfiMethods.ListSensitiveRemoteKeymapCommands(json);
    }

    public static FfiKeymapMode? ParseKeymapModeJson(string? valueJson)
    {
        if (string.IsNullOrWhiteSpace(valueJson))
        {
            return null;
        }

        try
        {
            var raw = JsonSerializer.Deserialize<string>(valueJson);
            if (string.IsNullOrWhiteSpace(raw))
            {
                return null;
            }
            return raw.Trim().ToLowerInvariant() switch
            {
                "default" => FfiKeymapMode.Default,
                "vim" => FfiKeymapMode.Vim,
                "emacs" => FfiKeymapMode.Emacs,
                _ => null
            };
        }
        catch (JsonException)
        {
            return null;
        }
    }

    public static string SerializeKeymapModeJson(FfiKeymapMode mode) => mode switch
    {
        FfiKeymapMode.Vim => "\"vim\"",
        FfiKeymapMode.Emacs => "\"emacs\"",
        _ => "\"default\""
    };

    public FfiKeymapMode ResolveConfiguredKeymapMode(FfiKeymapMode fallback = FfiKeymapMode.Default)
    {
        ThrowIfDisposed();
        foreach (var key in new[] { KeymapModeRemoteConfigKey, KeymapModeConfigKey })
        {
            var entry = GetCachedConfig(key);
            if (entry is not null && ParseKeymapModeJson(entry.ValueJson) is { } mode)
            {
                return mode;
            }
        }
        return fallback;
    }

    public string? ResolveConfiguredKeymapOverridesJson()
    {
        ThrowIfDisposed();
        var entry = GetCachedConfig(KeymapOverridesConfigKey);
        if (entry is null)
        {
            return null;
        }
        var trimmed = entry.ValueJson.Trim();
        if (string.IsNullOrEmpty(trimmed) || string.Equals(trimmed, "null", StringComparison.Ordinal))
        {
            return null;
        }
        try
        {
            ValidateKeymapOverridesJson(trimmed);
            return trimmed;
        }
        catch
        {
            return null;
        }
    }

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

    private string CachedThumbnailPath(string sha256)
    {
        if (!IsValidSha256(sha256))
        {
            throw new ArgumentException($"Invalid sha256: {sha256}", nameof(sha256));
        }
        return Path.Combine(ThumbnailsDirectory, sha256[..2], sha256[2..4], sha256);
    }

    private string PendingThumbnailRecordPath(string sha256)
    {
        if (!IsValidSha256(sha256))
        {
            throw new ArgumentException($"Invalid sha256: {sha256}", nameof(sha256));
        }
        return Path.Combine(PendingThumbnailsDirectory, $"{sha256}.json");
    }

    private HashSet<string> BuildVaultFolderIdSet()
    {
        var folders = _workspace.ListFolders(parentId: null, includeDeleted: true);
        var folderById = folders.ToDictionary(f => f.Id, StringComparer.Ordinal);
        var vaultFolderIds = new HashSet<string>(StringComparer.Ordinal);
        foreach (var folder in folders)
        {
            var current = folder.Id;
            var visited = new HashSet<string>(StringComparer.Ordinal);
            while (!string.IsNullOrWhiteSpace(current) && visited.Add(current))
            {
                if (!folderById.TryGetValue(current, out var f))
                {
                    break;
                }
                if (f.IsVault)
                {
                    vaultFolderIds.Add(folder.Id);
                    break;
                }
                current = f.ParentId;
            }
        }
        return vaultFolderIds;
    }

    private FfiGraphSnapshot StripVaultNodesFromSnapshot(FfiGraphSnapshot snapshot)
    {
        var vaultFolders = BuildVaultFolderIdSet();
        var allowedNodes = snapshot.Nodes
            .Where(node => !node.FromVault
                && !IsItemIdVaultProtected(node.Id)
                && (string.IsNullOrWhiteSpace(node.FolderId) || !vaultFolders.Contains(node.FolderId)))
            .ToList();
        var allowedIds = allowedNodes.Select(n => n.Id).ToHashSet(StringComparer.Ordinal);
        var allowedEdges = snapshot.Edges
            .Where(edge => allowedIds.Contains(edge.Source) && allowedIds.Contains(edge.Target))
            .ToList();
        return new FfiGraphSnapshot(allowedNodes, allowedEdges);
    }

    private bool IsSha256VaultProtected(string sha256)
    {
        var vaultFolderIds = BuildVaultFolderIdSet();

        const uint pageSize = 200;
        uint offset = 0;
        while (true)
        {
            var items = _workspace.ListItems(new FfiItemFilter(
                FolderId: null,
                Kind: null,
                PinnedOnly: false,
                Archived: null,
                IncludeDeleted: true,
                Limit: pageSize,
                Offset: offset));
            foreach (var item in items)
            {
                if (string.Equals(item.BlobSha256, sha256, StringComparison.OrdinalIgnoreCase)
                    && (item.EncryptionMode == FfiEncryptionMode.E2eeV1
                        || item.DecryptionLocked
                        || (!string.IsNullOrWhiteSpace(item.FolderId) && vaultFolderIds.Contains(item.FolderId))))
                {
                    return true;
                }
            }
            if (items.Count < pageSize)
            {
                break;
            }
            offset += pageSize;
        }
        return false;
    }

    public static bool IsValidSha256(string? sha256)
    {
        if (string.IsNullOrEmpty(sha256) || sha256.Length != 64)
        {
            return false;
        }
        foreach (var ch in sha256)
        {
            if (!((ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'f')))
            {
                return false;
            }
        }
        return true;
    }

    private Dictionary<string, ConfigKeyOwnership> GetOrCreateEndpointOwnershipLocked(string endpointKey)
    {
        if (!_endpointConfigOwnership.TryGetValue(endpointKey, out var byKey))
        {
            byKey = new Dictionary<string, ConfigKeyOwnership>(StringComparer.Ordinal);
            _endpointConfigOwnership[endpointKey] = byKey;
        }
        return byKey;
    }

    private ConfigKeyOwnership GetConfigKeyOwnershipLocked(string? endpointKey, string trimmedKey)
    {
        if (endpointKey is not null
            && _endpointConfigOwnership.TryGetValue(endpointKey, out var byKey)
            && byKey.TryGetValue(trimmedKey, out var ownership))
        {
            return ownership;
        }
        return default;
    }

    private (ulong OpGen, string? OpKey, ulong StaleEpochBefore, ulong MutationEpochBefore, ulong ReadSeq) CaptureConfigOpContext(string trimmedKey)
    {
        lock (_configCacheGate)
        {
            var readSeq = ++_nextConfigReadSeq;
            var ownership = GetConfigKeyOwnershipLocked(_activeEndpointKey, trimmedKey);
            return (_configEndpointGeneration, _activeEndpointKey, ownership.StaleEpoch, ownership.MutationEpoch, readSeq);
        }
    }

    private void AdvanceConfigMutationEpochLocked(string endpointKey, string trimmedKey)
    {
        var byKey = GetOrCreateEndpointOwnershipLocked(endpointKey);
        byKey.TryGetValue(trimmedKey, out var current);
        byKey[trimmedKey] = current with { MutationEpoch = current.MutationEpoch + 1 };
    }

    private void AdvanceConfigStaleEpochLocked(string endpointKey, string trimmedKey)
    {
        var byKey = GetOrCreateEndpointOwnershipLocked(endpointKey);
        byKey.TryGetValue(trimmedKey, out var current);
        byKey[trimmedKey] = current with { StaleEpoch = current.StaleEpoch + 1 };
    }

    private void RecordConfigReadSeqLocked(string endpointKey, string trimmedKey, ulong readSeq)
    {
        var byKey = GetOrCreateEndpointOwnershipLocked(endpointKey);
        byKey.TryGetValue(trimmedKey, out var current);
        if (readSeq > current.LastReadSeq)
        {
            byKey[trimmedKey] = current with { LastReadSeq = readSeq };
        }
    }

    private (ulong OpGen, string? OpKey, Dictionary<string, (ulong MutationEpoch, ulong StaleEpoch)> OwnershipBeforeByKey, Dictionary<string, FfiConfigEntry> BeforeByKey) CaptureSyncConfigDiffContext()
    {
        lock (_configCacheGate)
        {
            var before = new Dictionary<string, FfiConfigEntry>(StringComparer.Ordinal);
            foreach (var entry in _workspace.ListCachedConfigs(null))
            {
                before[entry.Key] = entry;
            }
            var ownershipBeforeByKey = new Dictionary<string, (ulong MutationEpoch, ulong StaleEpoch)>(StringComparer.Ordinal);
            if (_activeEndpointKey is not null
                && _endpointConfigOwnership.TryGetValue(_activeEndpointKey, out var byKey))
            {
                foreach (var kvp in byKey)
                {
                    ownershipBeforeByKey[kvp.Key] = (kvp.Value.MutationEpoch, kvp.Value.StaleEpoch);
                }
            }
            return (_configEndpointGeneration, _activeEndpointKey, ownershipBeforeByKey, before);
        }
    }

    private void CommitConfigKeyFromStorageLocked(string endpointKey, string trimmedKey)
    {
        if (!_endpointConfigCaches.TryGetValue(endpointKey, out var endpointCache))
        {
            endpointCache = new Dictionary<string, FfiConfigEntry>(StringComparer.Ordinal);
            _endpointConfigCaches[endpointKey] = endpointCache;
        }
        var cached = _workspace.GetCachedConfig(trimmedKey);
        if (cached is not null)
        {
            endpointCache[trimmedKey] = cached;
        }
        else
        {
            endpointCache.Remove(trimmedKey);
        }
    }

    private void CommitRemoteConfigEntryIfCurrent(
        ulong opGen,
        string? opKey,
        ulong staleEpochBefore,
        ulong mutationEpochBefore,
        ulong readSeq,
        string trimmedKey,
        FfiConfigEntry? directEntry,
        bool isMutation)
    {
        lock (_configCacheGate)
        {
            if (opGen != _configEndpointGeneration || opKey is null)
            {
                if (_activeEndpointKey is not null)
                {
                    AdvanceConfigStaleEpochLocked(_activeEndpointKey, trimmedKey);
                }
                return;
            }
            if (!_endpointConfigCaches.TryGetValue(opKey, out var endpointCache))
            {
                endpointCache = new Dictionary<string, FfiConfigEntry>(StringComparer.Ordinal);
                _endpointConfigCaches[opKey] = endpointCache;
            }

            var ownership = GetConfigKeyOwnershipLocked(opKey, trimmedKey);

            if (!isMutation)
            {
                if (ownership.MutationEpoch != mutationEpochBefore || readSeq <= ownership.LastReadSeq)
                {
                    AdvanceConfigStaleEpochLocked(opKey, trimmedKey);
                    return;
                }
                RecordConfigReadSeqLocked(opKey, trimmedKey, readSeq);
                if (staleEpochBefore == ownership.StaleEpoch)
                {
                    CommitConfigKeyFromStorageLocked(opKey, trimmedKey);
                    return;
                }
            }
            else
            {
                if (ownership.MutationEpoch != mutationEpochBefore
                    && endpointCache.TryGetValue(trimmedKey, out var existing)
                    && directEntry is not null
                    && directEntry.Revision <= existing.Revision)
                {
                    AdvanceConfigStaleEpochLocked(opKey, trimmedKey);
                    return;
                }
                AdvanceConfigMutationEpochLocked(opKey, trimmedKey);
            }

            if (directEntry is not null)
            {
                endpointCache[trimmedKey] = directEntry;
            }
            else
            {
                endpointCache.Remove(trimmedKey);
            }
        }
    }

    private void ReconcileConfigDiffAfterSync(
        ulong opGen,
        string? opKey,
        Dictionary<string, (ulong MutationEpoch, ulong StaleEpoch)> ownershipBeforeByKey,
        Dictionary<string, FfiConfigEntry> beforeByKey)
    {
        lock (_configCacheGate)
        {
            if (opGen != _configEndpointGeneration || opKey is null)
            {
                return;
            }
            if (!_endpointConfigCaches.TryGetValue(opKey, out var endpointCache))
            {
                endpointCache = new Dictionary<string, FfiConfigEntry>(StringComparer.Ordinal);
                _endpointConfigCaches[opKey] = endpointCache;
            }

            bool IsKeyTouchedDuringSync(string key)
            {
                var current = GetConfigKeyOwnershipLocked(opKey, key);
                ownershipBeforeByKey.TryGetValue(key, out var before);
                return current.MutationEpoch != before.MutationEpoch || current.StaleEpoch != before.StaleEpoch;
            }

            var afterByKey = new Dictionary<string, FfiConfigEntry>(StringComparer.Ordinal);
            foreach (var entry in _workspace.ListCachedConfigs(null))
            {
                afterByKey[entry.Key] = entry;
                if (IsKeyTouchedDuringSync(entry.Key))
                {
                    continue;
                }
                if (!beforeByKey.TryGetValue(entry.Key, out var prev) || !Equals(prev, entry))
                {
                    endpointCache[entry.Key] = entry;
                    AdvanceConfigMutationEpochLocked(opKey, entry.Key);
                }
            }
            foreach (var prevKey in beforeByKey.Keys)
            {
                if (!afterByKey.ContainsKey(prevKey) && !IsKeyTouchedDuringSync(prevKey))
                {
                    endpointCache.Remove(prevKey);
                    AdvanceConfigMutationEpochLocked(opKey, prevKey);
                }
            }
        }
    }

    private static FfiAiGlobalPolicy ParseAiGlobalPolicyFromEntry(FfiConfigEntry? entry)
    {
        if (entry is null)
        {
            return new FfiAiGlobalPolicy(
                AiGlobalEnabledConfigKey,
                Enabled: true,
                Configured: false,
                Revision: null,
                UpdatedAt: null);
        }

        var enabled = true;
        try
        {
            using var doc = JsonDocument.Parse(entry.ValueJson);
            if (doc.RootElement.ValueKind == JsonValueKind.True)
            {
                enabled = true;
            }
            else if (doc.RootElement.ValueKind == JsonValueKind.False)
            {
                enabled = false;
            }
            else if (doc.RootElement.ValueKind == JsonValueKind.Object
                && doc.RootElement.TryGetProperty("enabled", out var prop)
                && (prop.ValueKind == JsonValueKind.True || prop.ValueKind == JsonValueKind.False))
            {
                enabled = prop.GetBoolean();
            }
        }
        catch (JsonException)
        {
        }

        return new FfiAiGlobalPolicy(
            AiGlobalEnabledConfigKey,
            Enabled: enabled,
            Configured: true,
            Revision: entry.Revision,
            UpdatedAt: entry.UpdatedAt);
    }
}

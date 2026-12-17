using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.CompilerServices;
using System.Text.Json;
using Typica.Core.Ffi;
using Typica.Core.Security;
using Typica.Core.Share;

namespace Typica.Core;

public sealed class WorkspaceStore : INotifyPropertyChanged, IDisposable, IAsyncDisposable
{
    public const int DefaultDisplayLimit = 200;

    private readonly TypicaWorkspaceBridge _bridge;
    private SyncHubCoordinator? _syncCoordinator;
    private Action<Action>? _uiDispatcher;

    private FfiItemDetail? _selectedItemDetail;
    private FfiResolvedTheme? _activeTheme;
    private FfiKeymapMode _keymapMode = FfiKeymapMode.Default;
    private string? _selectedFolderId;
    private string? _selectedTagName;
    private bool _pinnedOnlyFilter;
    private FfiItemKind? _selectedKindFilter;
    private string _searchQuery = string.Empty;
    private string _draftTitle = string.Empty;
    private string _draftContent = string.Empty;
    private bool _hasUnsavedChanges;
    private ConflictNotice? _activeConflict;
    private string? _lastError;
    private bool _vaultConfigured;
    private bool _vaultUnlocked;
    private bool _pinConfigured;
    private bool _isVaultLockedScreenActive;
    private ulong _outboxPendingCount;
    private ulong _lastSyncedSeq;
    private double _coldStartLatencyMs;
    private ColdStartMetrics? _lastColdStartMetrics;
    private SyncStatusState _syncStatus = SyncStatusState.Idle;
    private string? _syncStatusMessage;
    private IReadOnlyList<FfiItemRevision> _selectedRevisions = [];
    private bool _isSyncConfigured;
    private bool _isWatching;
    private FfiWatchReport? _lastWatchReport;
    private bool _disposed;

    public WorkspaceStore(
        TypicaWorkspaceBridge bridge,
        SyncHubCoordinator? syncCoordinator = null,
        Action<Action>? uiDispatcher = null)
    {
        _bridge = bridge ?? throw new ArgumentNullException(nameof(bridge));
        _uiDispatcher = uiDispatcher;
        if (syncCoordinator is not null)
        {
            AttachSyncCoordinator(syncCoordinator, uiDispatcher);
        }
    }

    public void AttachSyncCoordinator(SyncHubCoordinator? syncCoordinator, Action<Action>? uiDispatcher = null)
    {
        if (_syncCoordinator is not null)
        {
            _syncCoordinator.SyncCompleted -= OnCoordinatorSyncCompleted;
            _syncCoordinator.SyncFailed -= OnCoordinatorSyncFailed;
            _syncCoordinator.WatchCompleted -= OnCoordinatorWatchCompleted;
            _syncCoordinator.WatchFailed -= OnCoordinatorWatchFailed;
        }

        _syncCoordinator = syncCoordinator;
        if (uiDispatcher is not null)
        {
            _uiDispatcher = uiDispatcher;
        }

        if (_syncCoordinator is not null)
        {
            _syncCoordinator.SyncCompleted += OnCoordinatorSyncCompleted;
            _syncCoordinator.SyncFailed += OnCoordinatorSyncFailed;
            _syncCoordinator.WatchCompleted += OnCoordinatorWatchCompleted;
            _syncCoordinator.WatchFailed += OnCoordinatorWatchFailed;
        }
    }

    public void SetUiDispatcher(Action<Action>? uiDispatcher)
    {
        _uiDispatcher = uiDispatcher;
    }

    public event PropertyChangedEventHandler? PropertyChanged;

    public event Action? FilterUpdated;

    public ObservableCollection<FfiItem> Items { get; } = new();

    public ObservableCollection<FfiFolder> Folders { get; } = new();

    public ObservableCollection<FfiTag> Tags { get; } = new();

    public ObservableCollection<FfiSearchHit> SearchHits { get; } = new();

    public FfiItemDetail? SelectedItemDetail
    {
        get => _selectedItemDetail;
        private set => SetField(ref _selectedItemDetail, value);
    }

    public IReadOnlyList<FfiItemRevision> SelectedRevisions
    {
        get => _selectedRevisions;
        private set => SetField(ref _selectedRevisions, value);
    }

    public FfiResolvedTheme? ActiveTheme
    {
        get => _activeTheme;
        private set => SetField(ref _activeTheme, value);
    }

    public FfiKeymapMode KeymapMode
    {
        get => _keymapMode;
        private set => SetField(ref _keymapMode, value);
    }

    public string? SelectedFolderId
    {
        get => _selectedFolderId;
        private set
        {
            if (SetField(ref _selectedFolderId, value))
            {
                OnPropertyChanged(nameof(FilterMode));
            }
        }
    }

    public string? SelectedTagName
    {
        get => _selectedTagName;
        private set
        {
            if (SetField(ref _selectedTagName, value))
            {
                OnPropertyChanged(nameof(FilterMode));
            }
        }
    }

    public bool PinnedOnlyFilter
    {
        get => _pinnedOnlyFilter;
        private set
        {
            if (SetField(ref _pinnedOnlyFilter, value))
            {
                OnPropertyChanged(nameof(FilterMode));
            }
        }
    }

    public FfiItemKind? SelectedKindFilter
    {
        get => _selectedKindFilter;
        private set => SetField(ref _selectedKindFilter, value);
    }

    public SidebarFilterMode FilterMode
    {
        get
        {
            if (_pinnedOnlyFilter)
            {
                return SidebarFilterMode.Pinned;
            }
            if (!string.IsNullOrWhiteSpace(_selectedTagName))
            {
                return SidebarFilterMode.Tag;
            }
            if (!string.IsNullOrWhiteSpace(_selectedFolderId))
            {
                return SidebarFilterMode.Folder;
            }
            return SidebarFilterMode.All;
        }
    }

    public string SearchQuery
    {
        get => _searchQuery;
        private set => SetField(ref _searchQuery, value);
    }

    public string DraftTitle
    {
        get => _draftTitle;
        private set => SetField(ref _draftTitle, value);
    }

    public string DraftContent
    {
        get => _draftContent;
        private set => SetField(ref _draftContent, value);
    }

    public bool HasUnsavedChanges
    {
        get => _hasUnsavedChanges;
        private set => SetField(ref _hasUnsavedChanges, value);
    }

    public ConflictNotice? ActiveConflict
    {
        get => _activeConflict;
        private set => SetField(ref _activeConflict, value);
    }

    public string? LastError
    {
        get => _lastError;
        private set => SetField(ref _lastError, value);
    }

    public bool VaultConfigured
    {
        get => _vaultConfigured;
        private set => SetField(ref _vaultConfigured, value);
    }

    public bool VaultUnlocked
    {
        get => _vaultUnlocked;
        private set => SetField(ref _vaultUnlocked, value);
    }

    public bool PinConfigured
    {
        get => _pinConfigured;
        private set => SetField(ref _pinConfigured, value);
    }

    public bool IsVaultLockedScreenActive
    {
        get => _isVaultLockedScreenActive;
        private set => SetField(ref _isVaultLockedScreenActive, value);
    }

    public ulong OutboxPendingCount
    {
        get => _outboxPendingCount;
        private set => SetField(ref _outboxPendingCount, value);
    }

    public ulong LastSyncedSeq
    {
        get => _lastSyncedSeq;
        private set => SetField(ref _lastSyncedSeq, value);
    }

    public double ColdStartLatencyMs
    {
        get => _coldStartLatencyMs;
        private set => SetField(ref _coldStartLatencyMs, value);
    }

    public ColdStartMetrics? LastColdStartMetrics
    {
        get => _lastColdStartMetrics;
        private set => SetField(ref _lastColdStartMetrics, value);
    }

    public SyncStatusState SyncStatus
    {
        get => _syncStatus;
        private set => SetField(ref _syncStatus, value);
    }

    public string? SyncStatusMessage
    {
        get => _syncStatusMessage;
        private set => SetField(ref _syncStatusMessage, value);
    }

    public bool IsSyncConfigured
    {
        get => _isSyncConfigured;
        private set => SetField(ref _isSyncConfigured, value);
    }

    public bool IsWatching
    {
        get => _isWatching;
        private set => SetField(ref _isWatching, value);
    }

    public FfiWatchReport? LastWatchReport
    {
        get => _lastWatchReport;
        private set => SetField(ref _lastWatchReport, value);
    }

    public ColdStartMetrics BootstrapColdStart(uint recentLimit = 100)
    {
        var stopwatch = Stopwatch.StartNew();
        var snapshot = _bridge.ColdStartSnapshot(recentLimit);
        ApplyColdStartSnapshot(snapshot);
        stopwatch.Stop();

        ColdStartLatencyMs = stopwatch.Elapsed.TotalMilliseconds;
        var metrics = new ColdStartMetrics(
            ElapsedMs: ColdStartLatencyMs,
            RecentItemCount: snapshot.RecentItems.Count,
            FolderCount: snapshot.Folders.Count,
            TagCount: snapshot.Tags.Count,
            OutboxPending: snapshot.OutboxPending,
            LastSyncedSeq: snapshot.LastSyncedSeq,
            ZeroNetworkIoOnStartup: true);
        LastColdStartMetrics = metrics;
        LastError = null;
        return metrics;
    }

    public void SelectAllItems()
    {
        SelectedFolderId = null;
        SelectedTagName = null;
        PinnedOnlyFilter = false;
        ReloadFilteredItemsSafe();
    }

    public void SelectFolder(string? folderId)
    {
        SelectedFolderId = folderId;
        SelectedTagName = null;
        PinnedOnlyFilter = false;
        ReloadFilteredItemsSafe();
    }

    public void SelectTag(string? tagName)
    {
        SelectedTagName = tagName;
        SelectedFolderId = null;
        PinnedOnlyFilter = false;
        ReloadFilteredItemsSafe();
    }

    public void SelectPinnedFilter()
    {
        SelectedFolderId = null;
        SelectedTagName = null;
        PinnedOnlyFilter = true;
        ReloadFilteredItemsSafe();
    }

    public void SelectKindFilter(FfiItemKind? kind)
    {
        SelectedKindFilter = kind;
        ReloadFilteredItemsSafe();
    }

    public void PerformSearch(string query)
    {
        var nextQuery = query ?? string.Empty;
        var queryChanged = !string.Equals(_searchQuery, nextQuery, StringComparison.Ordinal);
        _searchQuery = nextQuery;
        try
        {
            var hits = QuerySearchHits(nextQuery);
            LastError = null;
            ReplaceCollection(SearchHits, hits);
            OnPropertyChanged(nameof(SearchHits));
        }
        catch (Exception ex)
        {
            SearchHits.Clear();
            LastError = ex.Message;
            OnPropertyChanged(nameof(SearchHits));
        }

        if (queryChanged)
        {
            OnPropertyChanged(nameof(SearchQuery));
        }
    }

    public void SelectItem(string? itemId)
    {
        if (IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(itemId))
        {
            SelectedItemDetail = null;
            SelectedRevisions = [];
            DraftTitle = string.Empty;
            DraftContent = string.Empty;
            HasUnsavedChanges = false;
            ActiveConflict = null;
            return;
        }

        try
        {
            var detail = _bridge.GetItem(itemId);
            ApplySelectedDetail(detail, forceResetDraft: true);
            _bridge.SetLastOpenItemId(detail?.Item.Id);
            LastError = null;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
        }
    }

    public FfiItemDetail? CreateItem(
        string title,
        string? content = null,
        FfiItemKind kind = FfiItemKind.Markdown,
        string? folderId = null,
        IReadOnlyList<string>? tagNames = null,
        bool pinned = false,
        bool encrypt = false)
    {
        try
        {
            var input = new FfiItemCreate(
                Id: null,
                Kind: kind,
                Title: string.IsNullOrWhiteSpace(title) ? "Untitled" : title.Trim(),
                ContentInline: content ?? string.Empty,
                FolderId: folderId,
                TagNames: tagNames ?? [],
                Pinned: pinned,
                Encrypt: encrypt);

            var detail = _bridge.CreateItem(input);
            _bridge.SetLastOpenItemId(detail.Item.Id);
            ReloadMetadataAndItems();
            ApplySelectedDetail(detail, forceResetDraft: true);
            LastError = null;
            return detail;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            return null;
        }
    }

    public void UpdateDraft(string title, string content)
    {
        var changed = !string.Equals(_draftTitle, title, StringComparison.Ordinal)
                      || !string.Equals(_draftContent, content, StringComparison.Ordinal);
        DraftTitle = title;
        DraftContent = content;
        if (changed)
        {
            HasUnsavedChanges = true;
        }
    }

    public void RestoreDraftState(
        string? itemId,
        string title,
        string content,
        bool hasUnsavedChanges,
        ConflictNotice? activeConflict = null)
    {
        if (IsVaultLockedScreenActive)
        {
            return;
        }

        if (!string.IsNullOrEmpty(itemId) && SelectedItemDetail?.Item.Id != itemId)
        {
            SelectItem(itemId);
        }

        DraftTitle = title;
        DraftContent = content;
        HasUnsavedChanges = hasUnsavedChanges;
        ActiveConflict = activeConflict;
    }

    public bool SaveDraft()
    {
        if (SelectedItemDetail is null)
        {
            return false;
        }

        var current = SelectedItemDetail;
        var patch = new FfiItemPatch(
            Title: DraftTitle,
            ContentInline: DraftContent,
            ClearContent: false,
            FolderId: null,
            ClearFolder: false,
            Pinned: null,
            Archived: null,
            TagNames: null,
            BaseRevision: current.Item.Revision);

        try
        {
            var updated = _bridge.PatchItem(current.Item.Id, patch);
            ActiveConflict = null;
            ReloadMetadataAndItems();
            ApplySelectedDetail(updated, forceResetDraft: true);
            LastError = null;
            return true;
        }
        catch (FfiException.Conflict ex)
        {
            var latest = _bridge.GetItem(current.Item.Id);
            var storedRevision = latest?.Item.Revision ?? current.Item.Revision;
            if (latest is not null)
            {
                SelectedItemDetail = latest;
            }
            ActiveConflict = new ConflictNotice(
                ItemId: current.Item.Id,
                Title: DraftTitle,
                LocalBaseRevision: current.Item.Revision,
                StoredRevision: storedRevision,
                Message: ex.Message,
                DetectedAt: DateTimeOffset.UtcNow);
            LastError = ex.Message;
            return false;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            return false;
        }
    }

    public bool ResolveConflictKeepLocalDraft()
    {
        if (SelectedItemDetail is null)
        {
            return false;
        }

        var latest = _bridge.GetItem(SelectedItemDetail.Item.Id);
        if (latest is not null)
        {
            SelectedItemDetail = latest;
        }
        return SaveDraft();
    }

    public void ResolveConflictDiscardLocalDraft()
    {
        if (SelectedItemDetail is null)
        {
            ActiveConflict = null;
            return;
        }

        var latest = _bridge.GetItem(SelectedItemDetail.Item.Id);
        ActiveConflict = null;
        ApplySelectedDetail(latest, forceResetDraft: true);
    }

    public bool TogglePinSelectedItem()
    {
        if (SelectedItemDetail is null)
        {
            return false;
        }

        var item = SelectedItemDetail.Item;
        try
        {
            var updated = _bridge.PatchItem(
                item.Id,
                new FfiItemPatch(
                    Title: null,
                    ContentInline: null,
                    ClearContent: false,
                    FolderId: null,
                    ClearFolder: false,
                    Pinned: !item.Pinned,
                    Archived: null,
                    TagNames: null,
                    BaseRevision: item.Revision));
            ReloadMetadataAndItems();
            ApplySelectedDetail(updated, forceResetDraft: !HasUnsavedChanges);
            LastError = null;
            return true;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            return false;
        }
    }

    public bool DeleteSelectedItem(bool permanent = false)
    {
        if (SelectedItemDetail is null)
        {
            return false;
        }

        var targetId = SelectedItemDetail.Item.Id;
        try
        {
            _bridge.DeleteItem(targetId, permanent);
            ReloadMetadataAndItems();
            var next = Items.Count > 0 ? _bridge.GetItem(Items[0].Id) : null;
            ApplySelectedDetail(next, forceResetDraft: true);
            _bridge.SetLastOpenItemId(next?.Item.Id);
            LastError = null;
            return true;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            return false;
        }
    }

    public FfiFolder? CreateFolder(string name, string? parentId = null, bool isVault = false)
    {
        try
        {
            var folder = _bridge.CreateFolder(name.Trim(), parentId, isVault);
            ReloadFolders();
            OutboxPendingCount = _bridge.OutboxPendingCount();
            LastError = null;
            return folder;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            return null;
        }
    }

    public void ConfigureSync(WorkspaceSyncConfiguration config)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        ArgumentNullException.ThrowIfNull(config);
        if (_syncCoordinator is not null)
        {
            _syncCoordinator.Configure(config);
        }
        else
        {
            _bridge.ConfigureSync(config);
        }
        IsSyncConfigured = true;
    }

    public void ClearSyncConfiguration()
    {
        _syncCoordinator?.ClearConfiguration();
        IsSyncConfigured = false;
        IsWatching = false;
        LastWatchReport = null;
        if (SyncStatus == SyncStatusState.Syncing)
        {
            SyncStatus = OutboxPendingCount > 0 ? SyncStatusState.Offline : SyncStatusState.Idle;
        }
        else
        {
            SyncStatus = OutboxPendingCount > 0 ? SyncStatusState.Offline : SyncStatusState.Idle;
        }
        SyncStatusMessage = OutboxPendingCount > 0
            ? $"{OutboxPendingCount} local change(s)"
            : "Local ready";
    }

    public async Task<FfiWatchReport?> WatchSyncOnceAsync(
        ulong? maxEvents = null,
        ulong? timeoutSecs = 15,
        bool pullOnly = false,
        CancellationToken cancellationToken = default)
    {
        if (_disposed || IsVaultLockedScreenActive || _syncCoordinator is null || _syncCoordinator.CurrentConfiguration is null)
        {
            return null;
        }

        IsWatching = true;
        SyncStatus = SyncStatusState.Syncing;
        SyncStatusMessage = "Watching live sync...";
        try
        {
            return await _syncCoordinator.WatchOnceAsync(maxEvents, timeoutSecs, pullOnly, cancellationToken)
                .ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            return null;
        }
        catch (ObjectDisposedException)
        {
            return null;
        }
        catch
        {
            return null;
        }
        finally
        {
            DispatchToUi(() =>
            {
                IsWatching = _syncCoordinator?.IsWatching == true;
                if (!IsWatching && SyncStatus == SyncStatusState.Syncing)
                {
                    SyncStatus = OutboxPendingCount > 0 ? SyncStatusState.Offline : SyncStatusState.Idle;
                    SyncStatusMessage = OutboxPendingCount > 0
                        ? $"{OutboxPendingCount} local change(s)"
                        : "Local ready";
                }
            });
        }
    }

    public async Task StartBackgroundWatchLoopAsync(
        ulong? maxEvents = 10,
        ulong? timeoutSecs = 15,
        bool pullOnly = false,
        TimeSpan? reconnectBaseDelay = null,
        TimeSpan? reconnectMaxDelay = null,
        CancellationToken cancellationToken = default)
    {
        if (_disposed || IsVaultLockedScreenActive || _syncCoordinator is null || _syncCoordinator.CurrentConfiguration is null)
        {
            return;
        }

        IsWatching = true;
        await _syncCoordinator.StartWatchLoopAsync(
            maxEvents,
            timeoutSecs,
            pullOnly,
            reconnectBaseDelay,
            reconnectMaxDelay,
            cancellationToken).ConfigureAwait(false);
        IsWatching = _syncCoordinator.IsWatching;
    }

    public async Task StopBackgroundWatchLoopAsync()
    {
        if (_syncCoordinator is not null)
        {
            await _syncCoordinator.StopWatchLoopAsync().ConfigureAwait(false);
        }
        IsWatching = false;
    }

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

    public bool IsVaultProtectedItem(FfiItem item)
    {
        ArgumentNullException.ThrowIfNull(item);
        return item.EncryptionMode == FfiEncryptionMode.E2eeV1
            || item.DecryptionLocked
            || IsVaultFolder(item.FolderId);
    }

    public async Task<BlobThumbnailLoadResult?> LoadBlobThumbnailAsync(
        FfiItem item,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(item);
        if (_disposed || IsVaultLockedScreenActive || IsVaultProtectedItem(item) || string.IsNullOrWhiteSpace(item.BlobSha256))
        {
            return null;
        }
        return await _bridge.LoadBlobThumbnailAsync(item.BlobSha256, cancellationToken).ConfigureAwait(false);
    }

    public async Task<byte[]> FetchBlobAsync(
        FfiItem item,
        bool pinned = true,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(item);
        ObjectDisposedException.ThrowIf(_disposed, this);
        if (IsVaultProtectedItem(item))
        {
            throw new VaultIsolationException("Privacy Vault items cannot fetch unencrypted blobs from remote routes.");
        }
        if (string.IsNullOrWhiteSpace(item.BlobSha256))
        {
            throw new InvalidOperationException("Item does not reference a remote blob.");
        }
        return await _bridge.FetchBlobAsync(item.BlobSha256, pinned, cancellationToken).ConfigureAwait(false);
    }

    public async Task UploadBlobAsync(
        FfiItem item,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(item);
        ObjectDisposedException.ThrowIf(_disposed, this);
        if (IsVaultProtectedItem(item))
        {
            throw new VaultIsolationException("Privacy Vault items cannot upload unencrypted blobs.");
        }
        if (string.IsNullOrWhiteSpace(item.BlobSha256))
        {
            throw new InvalidOperationException("Item does not reference a blob.");
        }
        await _bridge.UploadBlobAsync(item.BlobSha256, cancellationToken).ConfigureAwait(false);
    }

    public async Task UploadBlobThumbnailAsync(
        FfiItem item,
        byte[] bytes,
        string mimeType = "image/webp",
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(item);
        ObjectDisposedException.ThrowIf(_disposed, this);
        if (IsVaultProtectedItem(item))
        {
            throw new VaultIsolationException("Privacy Vault items cannot upload unencrypted thumbnails.");
        }
        if (string.IsNullOrWhiteSpace(item.BlobSha256))
        {
            throw new InvalidOperationException("Item does not reference a blob.");
        }
        await _bridge.UploadBlobThumbnailAsync(item.BlobSha256, bytes, mimeType, cancellationToken)
            .ConfigureAwait(false);
        _bridge.ClearPendingBlobThumbnailUpload(item.BlobSha256);
    }

    public async Task<FfiItemDetail?> CreateBlobItemAndUploadAsync(
        string title,
        string filename,
        string mimeType,
        byte[] bytes,
        FfiItemKind kind,
        string? folderId = null,
        IReadOnlyList<string>? tagNames = null,
        bool pinned = false,
        byte[]? thumbnailBytes = null,
        string thumbnailMimeType = "image/webp",
        CancellationToken cancellationToken = default)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        ArgumentNullException.ThrowIfNull(bytes);
        if (IsVaultFolder(folderId))
        {
            throw new VaultIsolationException("Privacy Vault folders cannot store unencrypted blob-backed items or thumbnails.");
        }

        var effectiveMime = string.IsNullOrWhiteSpace(mimeType) ? "application/octet-stream" : mimeType.Trim();
        var effectiveThumbMime = string.IsNullOrWhiteSpace(thumbnailMimeType) ? "image/webp" : thumbnailMimeType.Trim();
        var sha256 = _bridge.RegisterLocalBlob(effectiveMime, bytes, pinned: true);
        if (thumbnailBytes is { Length: > 0 })
        {
            _bridge.PutCachedBlobThumbnail(sha256, thumbnailBytes);
        }

        var contentInline = JsonSerializer.Serialize(new Dictionary<string, object?>
        {
            ["filename"] = filename,
            ["mime_type"] = effectiveMime,
            ["byte_size"] = bytes.Length,
            ["blob_sha256"] = sha256
        });

        var created = _bridge.CreateItemWithBlob(
            new FfiItemCreate(
                Id: null,
                Kind: kind,
                Title: string.IsNullOrWhiteSpace(title) ? filename : title.Trim(),
                ContentInline: contentInline,
                FolderId: folderId,
                TagNames: tagNames ?? [],
                Pinned: pinned,
                Encrypt: false),
            sha256,
            effectiveMime);

        if (thumbnailBytes is { Length: > 0 })
        {
            _bridge.QueuePendingBlobThumbnailUpload(sha256, effectiveThumbMime);
        }

        _bridge.SetLastOpenItemId(created.Item.Id);
        ReloadMetadataAndItems();
        ApplySelectedDetail(created, forceResetDraft: true);
        LastError = null;

        if (_syncCoordinator?.CurrentConfiguration is not null)
        {
            try
            {
                await _bridge.UploadBlobAsync(sha256, cancellationToken).ConfigureAwait(false);
                if (thumbnailBytes is { Length: > 0 })
                {
                    await _bridge.UploadBlobThumbnailAsync(
                        sha256,
                        thumbnailBytes,
                        effectiveThumbMime,
                        cancellationToken).ConfigureAwait(false);
                    _bridge.ClearPendingBlobThumbnailUpload(sha256);
                }
                await TriggerBackgroundSyncAsync(cancellationToken).ConfigureAwait(false);
            }
            catch (Exception ex) when (ex is not OperationCanceledException)
            {
                LastError = ex.Message;
            }
        }

        return created;
    }

    public async Task<FfiItemDetail?> ImportFileAsync(
        string filename,
        string? mimeType,
        byte[] bytes,
        string? title = null,
        string? folderId = null,
        IReadOnlyList<string>? tagNames = null,
        bool pinned = false,
        bool encrypt = false,
        byte[]? thumbnailBytes = null,
        string thumbnailMimeType = "image/webp",
        CancellationToken cancellationToken = default)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        ArgumentNullException.ThrowIfNull(bytes);

        var effectiveFilename = string.IsNullOrWhiteSpace(filename) ? "Imported File" : filename.Trim();
        var effectiveTitle = string.IsNullOrWhiteSpace(title) ? effectiveFilename : title.Trim();
        var classified = SharePayloadClassifier.ClassifyKind(mimeType, effectiveFilename);
        var effectiveMime = string.IsNullOrWhiteSpace(mimeType)
            ? SharePayloadClassifier.DefaultMimeType(classified)
            : mimeType.Trim();

        if (SharePayloadClassifier.TryDecodeInlineText(bytes, classified, ShareIngestionCoordinator.InlineTextMaxBytes, out var textBody))
        {
            var created = CreateItem(
                title: effectiveTitle,
                content: textBody,
                kind: classified,
                folderId: folderId,
                tagNames: tagNames,
                pinned: pinned,
                encrypt: encrypt || IsVaultFolder(folderId));

            if (created is not null && _syncCoordinator?.CurrentConfiguration is not null)
            {
                try
                {
                    await TriggerBackgroundSyncAsync(cancellationToken).ConfigureAwait(false);
                }
                catch (Exception ex) when (ex is not OperationCanceledException)
                {
                    LastError = ex.Message;
                }
            }

            return created;
        }

        if (encrypt)
        {
            throw new VaultIsolationException("Privacy Vault items cannot store unencrypted blob-backed items or thumbnails.");
        }

        var blobKind = SharePayloadClassifier.IsInlineTextKind(classified)
            ? FfiItemKind.File
            : classified;

        return await CreateBlobItemAndUploadAsync(
            title: effectiveTitle,
            filename: effectiveFilename,
            mimeType: effectiveMime,
            bytes: bytes,
            kind: blobKind,
            folderId: folderId,
            tagNames: tagNames,
            pinned: pinned,
            thumbnailBytes: thumbnailBytes,
            thumbnailMimeType: thumbnailMimeType,
            cancellationToken: cancellationToken).ConfigureAwait(false);
    }

    public async Task<FfiSyncReport?> TriggerBackgroundSyncAsync(CancellationToken cancellationToken = default)
    {
        if (_syncCoordinator is null || _syncCoordinator.CurrentConfiguration is null)
        {
            SyncStatus = SyncStatusState.Offline;
            SyncStatusMessage = OutboxPendingCount > 0
                ? $"Offline ({OutboxPendingCount} queued)"
                : "Offline";
            return null;
        }

        SyncStatus = SyncStatusState.Syncing;
        SyncStatusMessage = "Syncing...";
        try
        {
            var report = await _syncCoordinator.TriggerSyncAsync(cancellationToken).ConfigureAwait(false);
            await _bridge.DrainPendingBlobThumbnailUploadsAsync(cancellationToken).ConfigureAwait(false);
            return report;
        }
        catch (OperationCanceledException)
        {
            SyncStatus = OutboxPendingCount > 0 ? SyncStatusState.Offline : SyncStatusState.Idle;
            SyncStatusMessage = OutboxPendingCount > 0
                ? $"{OutboxPendingCount} local change(s)"
                : "Local ready";
            return null;
        }
        catch (ObjectDisposedException ex)
        {
            ApplySyncFailed(ex);
            return null;
        }
        catch
        {
            return null;
        }
    }

    public void RefreshFromStorage()
    {
        try
        {
            if (IsVaultLockedScreenActive)
            {
                ReloadFolders();
                ReloadTags();
                Items.Clear();
                SearchHits.Clear();
                OnPropertyChanged(nameof(Items));
                OnPropertyChanged(nameof(SearchHits));
                OutboxPendingCount = _bridge.OutboxPendingCount();
                LastError = null;
                return;
            }

            ReloadMetadataAndItems();
            if (SelectedItemDetail is not null && !HasUnsavedChanges)
            {
                var refreshed = _bridge.GetItem(SelectedItemDetail.Item.Id);
                if (refreshed is not null && refreshed.Item.DeletedAt is null)
                {
                    ApplySelectedDetail(refreshed, forceResetDraft: true);
                }
                else
                {
                    ApplySelectedDetail(null, forceResetDraft: true);
                }
            }
            LastError = null;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
        }
    }

    public void LockVault()
    {
        _syncCoordinator?.CancelWatchLoop();
        IsWatching = false;
        _bridge.LockVault();
        if (!VaultConfigured || !PinConfigured)
        {
            var snapshot = _bridge.ColdStartSnapshot(1);
            VaultConfigured = snapshot.VaultConfigured;
            PinConfigured = snapshot.PinConfigured;
        }

        SelectedItemDetail = null;
        SelectedRevisions = [];
        DraftTitle = string.Empty;
        DraftContent = string.Empty;
        HasUnsavedChanges = false;
        ActiveConflict = null;
        Items.Clear();
        SearchHits.Clear();
        OnPropertyChanged(nameof(Items));
        OnPropertyChanged(nameof(SearchHits));

        VaultUnlocked = false;
        IsVaultLockedScreenActive = VaultConfigured || PinConfigured;
    }

    public bool UnlockVault(string passphrase)
    {
        try
        {
            var ok = _bridge.UnlockVault(passphrase);
            VaultUnlocked = ok;
            if (ok)
            {
                VaultConfigured = true;
                IsVaultLockedScreenActive = false;
                ReloadMetadataAndItems();
                if (SelectedItemDetail is not null && !HasUnsavedChanges)
                {
                    ApplySelectedDetail(_bridge.GetItem(SelectedItemDetail.Item.Id), forceResetDraft: true);
                }
                LastError = null;
            }
            else
            {
                LastError = "Invalid vault passphrase.";
            }
            return ok;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            return false;
        }
    }

    private void OnCoordinatorSyncCompleted(FfiSyncReport report)
    {
        DispatchToUi(() => ApplySyncCompleted(report));
    }

    private void OnCoordinatorSyncFailed(Exception ex)
    {
        DispatchToUi(() => ApplySyncFailed(ex));
    }

    private void OnCoordinatorWatchCompleted(FfiWatchReport report)
    {
        DispatchToUi(() => ApplyWatchCompleted(report));
    }

    private void OnCoordinatorWatchFailed(Exception ex)
    {
        DispatchToUi(() => ApplyWatchFailed(ex));
    }

    private void DispatchToUi(Action action)
    {
        var dispatcher = _uiDispatcher;
        if (dispatcher is not null)
        {
            dispatcher(action);
            return;
        }
        action();
    }

    private void ApplySyncCompleted(FfiSyncReport report)
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return;
        }
        OutboxPendingCount = report.OutboxPending;
        LastSyncedSeq = report.LastSyncedSeq;
        SyncStatus = SyncStatusState.Synced;
        SyncStatusMessage = report.OutboxPending > 0
            ? $"Synced ({report.OutboxPending} pending)"
            : $"Synced #{report.LastSyncedSeq}";

        RefreshFromStorage();
        LastError = null;
    }

    private void ApplySyncFailed(Exception ex)
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return;
        }
        SyncStatus = SyncStatusState.Error;
        SyncStatusMessage = ex.Message;
        LastError = ex.Message;
    }

    private void ApplyWatchCompleted(FfiWatchReport report)
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return;
        }
        LastWatchReport = report;
        LastSyncedSeq = report.LastSyncedSeq;
        OutboxPendingCount = _bridge.OutboxPendingCount();
        IsWatching = _syncCoordinator?.IsWatching == true;
        SyncStatus = SyncStatusState.Synced;
        SyncStatusMessage = OutboxPendingCount > 0
            ? $"Watched #{report.LastSyncedSeq} ({OutboxPendingCount} pending)"
            : $"Synced #{report.LastSyncedSeq}";
        if (report.PullsRun > 0 || report.PushesRun > 0 || report.EventsReceived > 0)
        {
            RefreshFromStorage();
        }
        LastError = null;
    }

    private void ApplyWatchFailed(Exception ex)
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return;
        }
        OutboxPendingCount = _bridge.OutboxPendingCount();
        IsWatching = _syncCoordinator?.IsWatching == true;
        SyncStatus = SyncStatusState.Error;
        SyncStatusMessage = ex.Message;
        LastError = ex.Message;
    }

    private void ApplyColdStartSnapshot(FfiColdStartSnapshot snapshot)
    {
        ActiveTheme = snapshot.Theme;
        KeymapMode = snapshot.KeymapMode;
        VaultConfigured = snapshot.VaultConfigured;
        VaultUnlocked = snapshot.VaultUnlocked;
        PinConfigured = snapshot.PinConfigured;
        IsVaultLockedScreenActive = snapshot.VaultConfigured && !snapshot.VaultUnlocked;
        OutboxPendingCount = snapshot.OutboxPending;
        LastSyncedSeq = snapshot.LastSyncedSeq;
        SyncStatus = snapshot.OutboxPending > 0 ? SyncStatusState.Offline : SyncStatusState.Idle;
        SyncStatusMessage = snapshot.OutboxPending > 0
            ? $"{snapshot.OutboxPending} local change(s)"
            : "Local ready";

        ReplaceCollection(Folders, snapshot.Folders);
        ReplaceCollection(Tags, snapshot.Tags);
        ReplaceCollection(Items, snapshot.RecentItems);

        if (snapshot.LastOpenItem is not null)
        {
            ApplySelectedDetail(snapshot.LastOpenItem, forceResetDraft: true);
        }
        else if (snapshot.RecentItems.Count > 0)
        {
            ApplySelectedDetail(_bridge.GetItem(snapshot.RecentItems[0].Id), forceResetDraft: true);
        }
        else
        {
            ApplySelectedDetail(null, forceResetDraft: true);
        }
    }

    private void ReloadMetadataAndItems()
    {
        ReloadFolders();
        ReloadTags();
        ReloadFilteredItems();
        RefreshSearchHitsIfActive();
        OutboxPendingCount = _bridge.OutboxPendingCount();
    }

    private void ReloadFolders()
    {
        ReplaceCollection(Folders, _bridge.ListFolders());
    }

    private void ReloadTags()
    {
        ReplaceCollection(Tags, _bridge.ListTags());
    }

    private void ReloadFilteredItemsSafe()
    {
        try
        {
            ReloadFilteredItems();
            RefreshSearchHitsIfActive();
            LastError = null;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
        }
        FilterUpdated?.Invoke();
    }

    private void ReloadFilteredItems()
    {
        if (IsVaultLockedScreenActive)
        {
            Items.Clear();
            OnPropertyChanged(nameof(Items));
            return;
        }

        if (!string.IsNullOrWhiteSpace(SelectedTagName))
        {
            var tagged = _bridge.ListItemsByTag(
                SelectedTagName,
                maxResults: DefaultDisplayLimit,
                includeDeleted: false,
                pageSize: DefaultDisplayLimit);

            if (SelectedKindFilter is { } kind)
            {
                tagged = tagged.Where(i => i.Kind == kind).ToList();
            }

            ReplaceCollection(Items, tagged);
            return;
        }

        var filtered = _bridge.ListItems(new FfiItemFilter(
            FolderId: SelectedFolderId,
            Kind: SelectedKindFilter,
            PinnedOnly: PinnedOnlyFilter,
            Archived: null,
            IncludeDeleted: false,
            Limit: DefaultDisplayLimit,
            Offset: 0));
        ReplaceCollection(Items, filtered);
    }

    private void RefreshSearchHitsIfActive()
    {
        var hits = QuerySearchHits(SearchQuery);
        ReplaceCollection(SearchHits, hits);
        OnPropertyChanged(nameof(SearchHits));
    }

    private IReadOnlyList<FfiSearchHit> QuerySearchHits(string query)
    {
        var trimmed = query.Trim();
        if (string.IsNullOrEmpty(trimmed) || IsVaultLockedScreenActive)
        {
            return [];
        }

        return _bridge.Search(trimmed, SelectedKindFilter, SelectedFolderId, 100, 0);
    }

    private void ApplySelectedDetail(FfiItemDetail? detail, bool forceResetDraft)
    {
        SelectedItemDetail = detail;
        if (detail is not null)
        {
            SelectedRevisions = _bridge.ListItemRevisions(detail.Item.Id);
            if (forceResetDraft || !HasUnsavedChanges)
            {
                DraftTitle = detail.Item.Title;
                DraftContent = detail.Item.ContentInline ?? string.Empty;
                HasUnsavedChanges = false;
                ActiveConflict = null;
            }
        }
        else
        {
            SelectedRevisions = [];
            if (forceResetDraft)
            {
                DraftTitle = string.Empty;
                DraftContent = string.Empty;
                HasUnsavedChanges = false;
                ActiveConflict = null;
            }
        }
    }

    private static void ReplaceCollection<T>(ObservableCollection<T> target, IReadOnlyList<T> next)
    {
        target.Clear();
        foreach (var item in next)
        {
            target.Add(item);
        }
    }

    private bool SetField<T>(ref T field, T value, [CallerMemberName] string? propertyName = null)
    {
        if (EqualityComparer<T>.Default.Equals(field, value))
        {
            return false;
        }
        field = value;
        OnPropertyChanged(propertyName);
        return true;
    }

    private void OnPropertyChanged([CallerMemberName] string? propertyName = null)
    {
        PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(propertyName));
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }
        _disposed = true;
        _syncCoordinator?.CancelWatchLoop();
        AttachSyncCoordinator(null);
        IsWatching = false;
    }

    public async ValueTask DisposeAsync()
    {
        if (_disposed)
        {
            return;
        }
        _disposed = true;
        if (_syncCoordinator is not null)
        {
            await _syncCoordinator.StopWatchLoopAsync().ConfigureAwait(false);
            AttachSyncCoordinator(null);
        }
        IsWatching = false;
    }
}

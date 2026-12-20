using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.CompilerServices;
using System.Text.Json;
using Typica.Core.Editor;
using Typica.Core.Ffi;
using Typica.Core.Security;
using Typica.Core.Share;

namespace Typica.Core;

public sealed class WorkspaceStore : INotifyPropertyChanged, IDisposable, IAsyncDisposable
{
    public const int DefaultDisplayLimit = 200;
    public const string AiGlobalEnabledConfigKey = "ai.global_enabled";
    public const string KeymapModeConfigKey = TypicaWorkspaceBridge.KeymapModeRemoteConfigKey;
    public const string KeymapOverridesConfigKey = TypicaWorkspaceBridge.KeymapOverridesConfigKey;

    private static readonly FfiAiGlobalPolicy DefaultAiGlobalPolicy = new(
        AiGlobalEnabledConfigKey,
        Enabled: true,
        Configured: false,
        Revision: null,
        UpdatedAt: null);

    private readonly TypicaWorkspaceBridge _bridge;
    private readonly Func<string?, bool, CancellationToken, Task<FfiGraphSnapshot>> _localGraphExecutor;
    private readonly IKeymapApprovalStore _keymapApprovalStore;
    private readonly object _keymapApprovalLock = new();
    private SyncHubCoordinator? _syncCoordinator;
    private Action<Action>? _uiDispatcher;
    private Func<bool>? _isAppLocked;

    private FfiItemDetail? _selectedItemDetail;
    private FfiResolvedTheme? _activeTheme;
    private FfiKeymapMode _keymapMode = FfiKeymapMode.Default;
    private string? _keymapOverridesJson;
    private FfiConfigEntry? _keymapModeEntry;
    private FfiConfigEntry? _keymapOverridesEntry;
    private PendingRemoteKeymapOverrides? _pendingRemoteKeymapOverrides;
    private bool _isActiveKeymapOverridesLocallyApproved;
    private bool _keymapConfigIsCachedFallback;
    private bool _isLoadingKeymapConfig;
    private bool _isSavingKeymapConfig;
    private string? _keymapConfigStatusMessage;
    private string? _keymapConfigError;
    private ConfigConflictNotice? _keymapConfigConflict;
    private string? _selectedFolderId;
    private string? _selectedTagName;
    private bool _pinnedOnlyFilter;
    private bool _trashOnlyFilter;
    private FfiItemKind? _selectedKindFilter;
    private string _searchQuery = string.Empty;
    private WorkspaceSearchMode _searchMode = WorkspaceSearchMode.Local;
    private bool _isSearching;
    private bool _searchIsDegradedFallback;
    private string? _searchUsedModeLabel;
    private string? _searchNotice;
    private FfiGraphSnapshot _graphSnapshot = new([], []);
    private bool _isLoadingGraph;
    private bool _graphIsRemote;
    private bool _graphIncludesVault;
    private string? _graphNotice;
    private string? _graphError;
    private FfiAiIndexStatusResult? _aiIndexStatus;
    private bool _isLoadingAiStatus;
    private bool _isReindexingAi;
    private string? _aiStatusMessage;
    private string? _aiStatusError;
    private FfiAiGlobalPolicy _aiGlobalPolicy = DefaultAiGlobalPolicy;
    private bool _isLoadingAiGlobalPolicy;
    private bool _isUpdatingAiGlobalPolicy;
    private string? _aiGlobalPolicyMessage;
    private string? _aiGlobalPolicyError;
    private ConfigConflictNotice? _aiGlobalPolicyConflict;
    private ConfigConflictNotice? _activeConfigConflict;
    private FfiConfigEntry? _lastRemoteConfigEntry;
    private string? _configMessage;
    private string? _configError;
    private ulong _searchGeneration;
    private ulong _graphGeneration;
    private ulong _aiStatusGeneration;
    private ulong _aiReindexGeneration;
    private ulong _aiPolicyRefreshGeneration;
    private ulong _aiPolicyUpdateGeneration;
    private ulong _aiPolicyMutationEpoch;
    private ulong _keymapRefreshGeneration;
    private ulong _keymapModeUpdateGeneration;
    private ulong _keymapOverridesUpdateGeneration;
    private ulong _keymapMutationEpoch;
    private ulong _remoteConfigGeneration;
    private ulong _syncEndpointGeneration;
    private string? _lastConfiguredEndpointKey;
    private ulong _selectionGeneration;
    private ulong _draftEditVersion;
    private CancellationTokenSource? _searchCts;
    private CancellationTokenSource? _graphCts;
    private CancellationTokenSource? _aiStatusCts;
    private CancellationTokenSource? _aiReindexCts;
    private CancellationTokenSource? _aiPolicyRefreshCts;
    private CancellationTokenSource? _aiPolicyUpdateCts;
    private CancellationTokenSource? _keymapRefreshCts;
    private CancellationTokenSource? _keymapModeUpdateCts;
    private CancellationTokenSource? _keymapOverridesUpdateCts;
    private CancellationTokenSource? _remoteConfigCts;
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
    private bool _isRedactingForLock;
    private int _itemsReplacementDepth;
    private int _itemDetailLookupCount;
    private bool _disposed;

    public WorkspaceStore(
        TypicaWorkspaceBridge bridge,
        SyncHubCoordinator? syncCoordinator = null,
        Action<Action>? uiDispatcher = null,
        Func<string?, bool, CancellationToken, Task<FfiGraphSnapshot>>? localGraphExecutor = null,
        IKeymapApprovalStore? keymapApprovalStore = null,
        Func<bool>? isAppLocked = null)
    {
        _bridge = bridge ?? throw new ArgumentNullException(nameof(bridge));
        _uiDispatcher = uiDispatcher;
        _isAppLocked = isAppLocked;
        _localGraphExecutor = localGraphExecutor ?? ((folderId, includeVault, ct) =>
            _bridge.QueryGraphAsync(folderId, includeVault, ct));
        _keymapApprovalStore = keymapApprovalStore ?? new FileKeymapApprovalStore(
            _bridge.ConfigDirectory,
            _bridge.WorkspaceIdentifier);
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

    public void SetAppLockedProvider(Func<bool>? isAppLocked)
    {
        _isAppLocked = isAppLocked;
    }

    public bool IsAppLocked => _isAppLocked?.Invoke() == true;

    public bool IsVaultCurrentlyUnlocked => !IsVaultLockedScreenActive && _bridge.IsVaultUnlocked();

    internal bool IsRedactingForLock => _isRedactingForLock;

    internal bool IsReplacingItems => _itemsReplacementDepth > 0;

    internal Func<bool>? SuppressAutoSelectOnDelete { get; set; }

    internal int ItemDetailLookupCount => Volatile.Read(ref _itemDetailLookupCount);

    internal FfiItemDetail? TryGetItemDetail(string itemId)
    {
        if (_disposed || string.IsNullOrWhiteSpace(itemId))
        {
            return null;
        }
        Interlocked.Increment(ref _itemDetailLookupCount);
        try
        {
            return _bridge.GetItem(itemId);
        }
        catch
        {
            return null;
        }
    }

    internal bool IsItemSelectable(string itemId)
    {
        if (_disposed || IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(itemId))
        {
            return false;
        }
        var detail = TryGetItemDetail(itemId);
        return detail is not null && (detail.Item.DeletedAt is null || TrashOnlyFilter);
    }

    public void SetLastError(string? message)
    {
        LastError = message;
    }

    public IReadOnlyList<FfiItemRevision> RefreshSelectedItemRevisions(string? itemId = null)
    {
        if (_disposed || IsVaultLockedScreenActive || IsAppLocked)
        {
            SelectedRevisions = [];
            return SelectedRevisions;
        }

        var targetId = string.IsNullOrWhiteSpace(itemId)
            ? SelectedItemDetail?.Item.Id
            : itemId.Trim();

        if (string.IsNullOrWhiteSpace(targetId))
        {
            SelectedRevisions = [];
            return SelectedRevisions;
        }

        if (SelectedItemDetail is { } detail
            && string.Equals(detail.Item.Id, targetId, StringComparison.Ordinal)
            && (detail.Item.DecryptionLocked || (IsVaultProtectedItem(detail.Item) && !IsVaultCurrentlyUnlocked)))
        {
            SelectedRevisions = [];
            return SelectedRevisions;
        }

        try
        {
            var revisions = _bridge.ListItemRevisions(targetId);
            SelectedRevisions = revisions;
            LastError = null;
            return revisions;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            return SelectedRevisions;
        }
    }

    public event PropertyChangedEventHandler? PropertyChanged;

    public event Action? FilterUpdated;

    internal event Action? ItemsReplaced;

    public event Action<FfiKeymapMode, string?>? KeymapChanged;

    public ObservableCollection<FfiItem> Items { get; } = new();

    public ObservableCollection<FfiFolder> Folders { get; } = new();

    public ObservableCollection<FfiTag> Tags { get; } = new();

    public ObservableCollection<FfiFolder> DeletedFolders { get; } = new();

    public ObservableCollection<FfiTag> DeletedTags { get; } = new();

    public ObservableCollection<WorkspaceSearchHit> SearchHits { get; } = new();

    public WorkspaceSearchMode SearchMode
    {
        get => _searchMode;
        private set => SetField(ref _searchMode, value);
    }

    public bool IsSearching
    {
        get => _isSearching;
        private set => SetField(ref _isSearching, value);
    }

    public bool SearchIsDegradedFallback
    {
        get => _searchIsDegradedFallback;
        private set => SetField(ref _searchIsDegradedFallback, value);
    }

    public string? SearchUsedModeLabel
    {
        get => _searchUsedModeLabel;
        private set => SetField(ref _searchUsedModeLabel, value);
    }

    public string? SearchNotice
    {
        get => _searchNotice;
        private set => SetField(ref _searchNotice, value);
    }

    public FfiGraphSnapshot GraphSnapshot
    {
        get => _graphSnapshot;
        private set => SetField(ref _graphSnapshot, value);
    }

    public bool IsLoadingGraph
    {
        get => _isLoadingGraph;
        private set => SetField(ref _isLoadingGraph, value);
    }

    public bool GraphIsRemote
    {
        get => _graphIsRemote;
        private set => SetField(ref _graphIsRemote, value);
    }

    public bool GraphIncludesVault
    {
        get => _graphIncludesVault;
        private set => SetField(ref _graphIncludesVault, value);
    }

    public string? GraphNotice
    {
        get => _graphNotice;
        private set => SetField(ref _graphNotice, value);
    }

    public string? GraphError
    {
        get => _graphError;
        private set => SetField(ref _graphError, value);
    }

    public FfiAiIndexStatusResult? AiIndexStatus
    {
        get => _aiIndexStatus;
        private set => SetField(ref _aiIndexStatus, value);
    }

    public bool IsLoadingAiStatus
    {
        get => _isLoadingAiStatus;
        private set => SetField(ref _isLoadingAiStatus, value);
    }

    public bool IsReindexingAi
    {
        get => _isReindexingAi;
        private set => SetField(ref _isReindexingAi, value);
    }

    public string? AiStatusMessage
    {
        get => _aiStatusMessage;
        private set => SetField(ref _aiStatusMessage, value);
    }

    public string? AiStatusError
    {
        get => _aiStatusError;
        private set => SetField(ref _aiStatusError, value);
    }

    public FfiAiGlobalPolicy AiGlobalPolicy
    {
        get => _aiGlobalPolicy;
        private set
        {
            if (SetField(ref _aiGlobalPolicy, value))
            {
                OnPropertyChanged(nameof(IsAiGlobalEnabled));
            }
        }
    }

    public bool IsAiGlobalEnabled => _aiGlobalPolicy.Enabled;

    public bool IsLoadingAiGlobalPolicy
    {
        get => _isLoadingAiGlobalPolicy;
        private set => SetField(ref _isLoadingAiGlobalPolicy, value);
    }

    public bool IsUpdatingAiGlobalPolicy
    {
        get => _isUpdatingAiGlobalPolicy;
        private set => SetField(ref _isUpdatingAiGlobalPolicy, value);
    }

    public string? AiGlobalPolicyMessage
    {
        get => _aiGlobalPolicyMessage;
        private set => SetField(ref _aiGlobalPolicyMessage, value);
    }

    public string? AiGlobalPolicyError
    {
        get => _aiGlobalPolicyError;
        private set => SetField(ref _aiGlobalPolicyError, value);
    }

    public ConfigConflictNotice? AiGlobalPolicyConflict
    {
        get => _aiGlobalPolicyConflict;
        private set => SetField(ref _aiGlobalPolicyConflict, value);
    }

    public ConfigConflictNotice? ActiveConfigConflict
    {
        get => _activeConfigConflict;
        private set => SetField(ref _activeConfigConflict, value);
    }

    public FfiConfigEntry? LastRemoteConfigEntry
    {
        get => _lastRemoteConfigEntry;
        private set => SetField(ref _lastRemoteConfigEntry, value);
    }

    public string? ConfigMessage
    {
        get => _configMessage;
        private set => SetField(ref _configMessage, value);
    }

    public string? ConfigError
    {
        get => _configError;
        private set => SetField(ref _configError, value);
    }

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

    public string? KeymapOverridesJson
    {
        get => _keymapOverridesJson;
        private set => SetField(ref _keymapOverridesJson, value);
    }

    public FfiConfigEntry? KeymapModeEntry
    {
        get => _keymapModeEntry;
        private set => SetField(ref _keymapModeEntry, value);
    }

    public FfiConfigEntry? KeymapOverridesEntry
    {
        get => _keymapOverridesEntry;
        private set => SetField(ref _keymapOverridesEntry, value);
    }

    public PendingRemoteKeymapOverrides? PendingRemoteKeymapOverrides
    {
        get => _pendingRemoteKeymapOverrides;
        private set => SetField(ref _pendingRemoteKeymapOverrides, value);
    }

    public bool IsActiveKeymapOverridesLocallyApproved
    {
        get => _isActiveKeymapOverridesLocallyApproved;
        private set => SetField(ref _isActiveKeymapOverridesLocallyApproved, value);
    }

    public bool KeymapConfigIsCachedFallback
    {
        get => _keymapConfigIsCachedFallback;
        private set => SetField(ref _keymapConfigIsCachedFallback, value);
    }

    public bool IsLoadingKeymapConfig
    {
        get => _isLoadingKeymapConfig;
        private set => SetField(ref _isLoadingKeymapConfig, value);
    }

    public bool IsSavingKeymapConfig
    {
        get => _isSavingKeymapConfig;
        private set => SetField(ref _isSavingKeymapConfig, value);
    }

    public string? KeymapConfigStatusMessage
    {
        get => _keymapConfigStatusMessage;
        private set => SetField(ref _keymapConfigStatusMessage, value);
    }

    public string? KeymapConfigError
    {
        get => _keymapConfigError;
        private set => SetField(ref _keymapConfigError, value);
    }

    public ConfigConflictNotice? KeymapConfigConflict
    {
        get => _keymapConfigConflict;
        private set => SetField(ref _keymapConfigConflict, value);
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

    public bool TrashOnlyFilter
    {
        get => _trashOnlyFilter;
        private set
        {
            if (SetField(ref _trashOnlyFilter, value))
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
            if (_trashOnlyFilter)
            {
                return SidebarFilterMode.Trash;
            }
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
        TrashOnlyFilter = false;
        ReloadFilteredItemsSafe();
    }

    public void SelectFolder(string? folderId)
    {
        SelectedFolderId = folderId;
        SelectedTagName = null;
        PinnedOnlyFilter = false;
        TrashOnlyFilter = false;
        ReloadFilteredItemsSafe();
    }

    public void SelectTag(string? tagName)
    {
        SelectedTagName = tagName;
        SelectedFolderId = null;
        PinnedOnlyFilter = false;
        TrashOnlyFilter = false;
        ReloadFilteredItemsSafe();
    }

    public void SelectPinnedFilter()
    {
        SelectedFolderId = null;
        SelectedTagName = null;
        PinnedOnlyFilter = true;
        TrashOnlyFilter = false;
        ReloadFilteredItemsSafe();
    }

    public void SelectTrashFilter()
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return;
        }
        SelectedFolderId = null;
        SelectedTagName = null;
        PinnedOnlyFilter = false;
        TrashOnlyFilter = true;
        ClearSearchState();
        ReloadFilteredItemsSafe();
    }

    public void SelectKindFilter(FfiItemKind? kind)
    {
        SelectedKindFilter = kind;
        ReloadFilteredItemsSafe();
    }

    public void ClearError()
    {
        LastError = null;
    }

    public void PerformSearch(string query)
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return;
        }

        var nextQuery = query ?? string.Empty;
        var queryChanged = !string.Equals(_searchQuery, nextQuery, StringComparison.Ordinal);
        _searchQuery = nextQuery;

        if (_searchMode == WorkspaceSearchMode.Local || string.IsNullOrWhiteSpace(nextQuery))
        {
            CancelSearchInFlight();
            IsSearching = false;
            try
            {
                var trimmed = nextQuery.Trim();
                IReadOnlyList<WorkspaceSearchHit> hits = string.IsNullOrEmpty(trimmed)
                    ? Array.Empty<WorkspaceSearchHit>()
                    : _bridge.Search(trimmed, SelectedKindFilter, SelectedFolderId, 100, 0)
                        .Select(WorkspaceSearchHit.FromLocal)
                        .ToList();
                LastError = null;
                SearchIsDegradedFallback = false;
                SearchUsedModeLabel = string.IsNullOrEmpty(trimmed) ? null : "local_fts";
                SearchNotice = null;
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
            return;
        }

        if (queryChanged)
        {
            OnPropertyChanged(nameof(SearchQuery));
        }
        _ = PerformSearchAsync(nextQuery, _searchMode);
    }

    public void SetSearchMode(WorkspaceSearchMode mode)
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return;
        }

        SearchMode = mode;
        if (mode == WorkspaceSearchMode.Local)
        {
            PerformSearch(SearchQuery);
            return;
        }
        _ = PerformSearchAsync(SearchQuery, mode);
    }

    public Task SetSearchModeAsync(WorkspaceSearchMode mode, CancellationToken cancellationToken = default)
    {
        return PerformSearchAsync(SearchQuery, mode, cancellationToken);
    }

    public Task PerformSearchAsync(
        string query,
        WorkspaceSearchMode? mode = null,
        CancellationToken cancellationToken = default)
    {
        return PerformSearchCoreAsync(query, mode, clearLastError: true, cancellationToken);
    }

    private async Task PerformSearchCoreAsync(
        string query,
        WorkspaceSearchMode? mode,
        bool clearLastError,
        CancellationToken cancellationToken)
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return;
        }

        var nextQuery = query ?? string.Empty;
        var queryChanged = !string.Equals(_searchQuery, nextQuery, StringComparison.Ordinal);
        _searchQuery = nextQuery;
        if (mode.HasValue)
        {
            SearchMode = mode.Value;
        }
        var effectiveMode = mode ?? SearchMode;

        CancelSearchInFlight();
        var gen = _searchGeneration;
        var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        var token = cts.Token;
        _searchCts = cts;

        try
        {
            var trimmed = nextQuery.Trim();
            if (string.IsNullOrEmpty(trimmed))
            {
                IsSearching = false;
                SearchIsDegradedFallback = false;
                SearchUsedModeLabel = null;
                SearchNotice = null;
                ReplaceCollection(SearchHits, []);
                OnPropertyChanged(nameof(SearchHits));
                if (queryChanged)
                {
                    OnPropertyChanged(nameof(SearchQuery));
                }
                return;
            }

            if (effectiveMode == WorkspaceSearchMode.Local)
            {
                IsSearching = false;
                try
                {
                    var localHits = _bridge.Search(trimmed, SelectedKindFilter, SelectedFolderId, 100, 0)
                        .Select(WorkspaceSearchHit.FromLocal)
                        .ToList();
                    SearchIsDegradedFallback = false;
                    SearchUsedModeLabel = "local_fts";
                    SearchNotice = null;
                    if (clearLastError)
                    {
                        LastError = null;
                    }
                    ReplaceCollection(SearchHits, localHits);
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
                return;
            }

            if (queryChanged)
            {
                OnPropertyChanged(nameof(SearchQuery));
            }

            var targetFolder = SelectedFolderId;
            var targetKind = SelectedKindFilter;
            if (_bridge.IsVaultFolder(targetFolder))
            {
                ApplyLocalSearchFallback(
                    trimmed,
                    targetKind,
                    targetFolder,
                    "Privacy Vault folder selected — showing Local FTS5 results.",
                    gen,
                    clearLastError);
                return;
            }

            if (!IsSyncConfigured && _syncCoordinator?.CurrentConfiguration is null)
            {
                ApplyLocalSearchFallback(
                    trimmed,
                    targetKind,
                    targetFolder,
                    "Sync not configured — showing Local FTS5 results.",
                    gen,
                    clearLastError);
                return;
            }

            IsSearching = true;
            SearchNotice = null;
            var ffiMode = effectiveMode == WorkspaceSearchMode.Semantic
                ? FfiRemoteSearchMode.Semantic
                : FfiRemoteSearchMode.Hybrid;

            try
            {
                var remoteResult = await _bridge.RemoteSearchAsync(
                    trimmed,
                    ffiMode,
                    targetFolder,
                    targetKind,
                    50,
                    0,
                    token);
                if (token.IsCancellationRequested || _searchGeneration != gen || _disposed || IsVaultLockedScreenActive)
                {
                    if (_searchGeneration == gen)
                    {
                        IsSearching = false;
                    }
                    return;
                }

                var filteredHits = remoteResult.Results
                    .Where(h => !h.FromVault && !IsItemIdVaultIsolated(h.ItemId) && !_bridge.IsVaultFolder(h.FolderId))
                    .Select(WorkspaceSearchHit.FromRemote)
                    .ToList();
                ReplaceCollection(SearchHits, filteredHits);
                SearchUsedModeLabel = remoteResult.ModeUsed;
                SearchIsDegradedFallback = remoteResult.Degraded;
                SearchNotice = remoteResult.Degraded
                    ? $"Semantic index unavailable on server — showing {remoteResult.ModeUsed} results."
                    : null;
                IsSearching = false;
                if (clearLastError)
                {
                    LastError = null;
                }
                OnPropertyChanged(nameof(SearchHits));
            }
            catch (OperationCanceledException)
            {
                if (_searchGeneration == gen)
                {
                    IsSearching = false;
                }
            }
            catch (Exception)
            {
                if (token.IsCancellationRequested || _searchGeneration != gen || _disposed || IsVaultLockedScreenActive)
                {
                    if (_searchGeneration == gen)
                    {
                        IsSearching = false;
                    }
                    return;
                }

                ApplyLocalSearchFallback(
                    trimmed,
                    targetKind,
                    targetFolder,
                    $"Remote {effectiveMode.ToString().ToLowerInvariant()} search unavailable — showing Local FTS5 results.",
                    gen,
                    clearLastError);
            }
        }
        finally
        {
            DisposeCtsIfOwned(ref _searchCts, cts);
        }
    }

    internal void InvalidatePendingSelection()
    {
        _selectionGeneration++;
    }

    public void SelectItem(string? itemId)
    {
        _selectionGeneration++;
        if (IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(itemId))
        {
            ResetAiStatusState();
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
            if (detail is null || (detail.Item.DeletedAt is not null && !TrashOnlyFilter))
            {
                LastError = $"Item '{itemId}' was not found locally.";
                return;
            }
            ApplySelectedDetail(detail, forceResetDraft: true);
            if (detail.Item.DeletedAt is null)
            {
                _bridge.SetLastOpenItemId(detail.Item.Id);
            }
            LastError = null;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
        }
    }

    public async Task<bool> SelectItemOrPullAsync(string itemId, CancellationToken cancellationToken = default)
    {
        return await SelectItemOrPullOutcomeAsync(itemId, cancellationToken) == SelectItemOutcome.Switched;
    }

    internal async Task<SelectItemOutcome> SelectItemOrPullOutcomeAsync(
        string itemId,
        CancellationToken cancellationToken = default)
    {
        if (_disposed || IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(itemId))
        {
            return SelectItemOutcome.NotFound;
        }

        var gen = ++_selectionGeneration;
        var expectedCurrentId = _selectedItemDetail?.Item.Id;
        var expectedDraftEditVersion = _draftEditVersion;

        try
        {
            var local = _bridge.GetItem(itemId);
            if (local is not null && local.Item.DeletedAt is null)
            {
                if (HasSelectionOrDraftChanged(gen, expectedCurrentId, expectedDraftEditVersion))
                {
                    return ActiveConflict is not null
                        ? SelectItemOutcome.AbortedConflict
                        : SelectItemOutcome.SameItemPreserved;
                }
                ApplySelectedDetail(local, forceResetDraft: true);
                _bridge.SetLastOpenItemId(local.Item.Id);
                LastError = null;
                return SelectItemOutcome.Switched;
            }

            if (!IsSyncConfigured && _syncCoordinator?.CurrentConfiguration is null)
            {
                LastError = $"Item '{itemId}' is not synced locally yet. Configure sync to open remote-only items.";
                return SelectItemOutcome.NotFound;
            }

            if (_syncCoordinator is not null)
            {
                await _syncCoordinator.TriggerSyncAsync(cancellationToken);
            }
            else
            {
                await Task.Run(() => _bridge.PullNow(), cancellationToken);
                RefreshFromStorage();
            }

            if (_disposed || IsVaultLockedScreenActive)
            {
                return SelectItemOutcome.SameItemPreserved;
            }

            if (HasSelectionOrDraftChanged(gen, expectedCurrentId, expectedDraftEditVersion))
            {
                return ActiveConflict is not null
                    ? SelectItemOutcome.AbortedConflict
                    : SelectItemOutcome.SameItemPreserved;
            }

            var pulled = _bridge.GetItem(itemId);
            if (pulled is not null && pulled.Item.DeletedAt is null)
            {
                ApplySelectedDetail(pulled, forceResetDraft: true);
                _bridge.SetLastOpenItemId(pulled.Item.Id);
                LastError = null;
                return SelectItemOutcome.Switched;
            }

            LastError = $"Item '{itemId}' is not available locally after sync.";
            return SelectItemOutcome.NotFound;
        }
        catch (OperationCanceledException)
        {
            return SelectItemOutcome.SameItemPreserved;
        }
        catch (Exception ex)
        {
            if (HasSelectionOrDraftChanged(gen, expectedCurrentId, expectedDraftEditVersion))
            {
                return ActiveConflict is not null
                    ? SelectItemOutcome.AbortedConflict
                    : SelectItemOutcome.SameItemPreserved;
            }
            LastError = $"Failed to fetch remote item: {ex.Message}";
            return SelectItemOutcome.NotFound;
        }
    }

    private bool HasSelectionOrDraftChanged(
        ulong expectedGeneration,
        string? expectedCurrentId,
        ulong expectedDraftEditVersion)
    {
        if (_selectionGeneration != expectedGeneration)
        {
            return true;
        }
        if (!string.Equals(_selectedItemDetail?.Item.Id, expectedCurrentId, StringComparison.Ordinal))
        {
            return true;
        }
        if (ActiveConflict is not null || HasUnsavedChanges)
        {
            return true;
        }
        return _draftEditVersion != expectedDraftEditVersion;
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
            SyncVaultStateFromBridgeIfUnlocked();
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
            _draftEditVersion++;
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
        if (hasUnsavedChanges)
        {
            _draftEditVersion++;
        }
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

        return DeleteItem(SelectedItemDetail.Item.Id, permanent);
    }

    public WorkspaceExportedItem ExportItem(string itemId, WorkspaceExportFormat format)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        var (trimmedId, _) = ValidateExportRequest(itemId);
        try
        {
            var exported = _bridge.ExportItem(trimmedId, format);
            LastError = null;
            return exported;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            throw;
        }
    }

    public async Task<WorkspaceExportedItem> ExportItemAsync(
        string itemId,
        WorkspaceExportFormat format,
        CancellationToken cancellationToken = default)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        var (trimmedId, vaultIsolated) = ValidateExportRequest(itemId);
        try
        {
            var exported = await _bridge.ExportItemAsync(trimmedId, format, cancellationToken);
            cancellationToken.ThrowIfCancellationRequested();
            if (IsAppLocked)
            {
                var err = new FfiException.Auth("Workspace is locked.");
                LastError = err.Message;
                throw err;
            }
            if (IsVaultLockedScreenActive || (vaultIsolated && !IsVaultCurrentlyUnlocked))
            {
                var err = new FfiException.VaultLocked("Unlock Privacy Vault before exporting this item.");
                LastError = err.Message;
                throw err;
            }
            LastError = null;
            return exported;
        }
        catch (OperationCanceledException)
        {
            throw;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            throw;
        }
    }

    public WorkspaceExportedItem ExportSelectedItem(WorkspaceExportFormat format)
    {
        var itemId = ResolveSelectedExportItemId();
        return ExportItem(itemId, format);
    }

    public Task<WorkspaceExportedItem> ExportSelectedItemAsync(
        WorkspaceExportFormat format,
        CancellationToken cancellationToken = default)
    {
        var itemId = ResolveSelectedExportItemId();
        return ExportItemAsync(itemId, format, cancellationToken);
    }

    private (string TrimmedId, bool VaultIsolated) ValidateExportRequest(string itemId)
    {
        if (IsAppLocked)
        {
            var err = new FfiException.Auth("Workspace is locked.");
            LastError = err.Message;
            throw err;
        }
        if (IsVaultLockedScreenActive)
        {
            var err = new FfiException.VaultLocked("Unlock Privacy Vault before exporting items.");
            LastError = err.Message;
            throw err;
        }
        var trimmedId = itemId?.Trim() ?? string.Empty;
        if (string.IsNullOrEmpty(trimmedId))
        {
            var err = new FfiException.InvalidInput("Item id must not be empty.");
            LastError = err.Message;
            throw err;
        }

        FfiItem? knownItem = null;
        if (SelectedItemDetail is { } selected && string.Equals(selected.Item.Id, trimmedId, StringComparison.Ordinal))
        {
            knownItem = selected.Item;
        }
        else
        {
            knownItem = Items.FirstOrDefault(i => string.Equals(i.Id, trimmedId, StringComparison.Ordinal));
            if (knownItem is null)
            {
                try
                {
                    knownItem = _bridge.GetItem(trimmedId)?.Item;
                }
                catch (FfiException.VaultLocked ex)
                {
                    LastError = ex.Message;
                    throw;
                }
            }
        }

        var vaultIsolated = knownItem is not null
            ? IsVaultProtectedItem(knownItem)
            : IsItemIdVaultIsolated(trimmedId);
        if ((knownItem is not null && knownItem.DecryptionLocked)
            || (vaultIsolated && !IsVaultCurrentlyUnlocked))
        {
            var err = new FfiException.VaultLocked("Unlock Privacy Vault before exporting this item.");
            LastError = err.Message;
            throw err;
        }
        return (trimmedId, vaultIsolated);
    }

    private string ResolveSelectedExportItemId()
    {
        if (IsAppLocked)
        {
            var err = new FfiException.Auth("Workspace is locked.");
            LastError = err.Message;
            throw err;
        }
        if (IsVaultLockedScreenActive)
        {
            var err = new FfiException.VaultLocked("Unlock Privacy Vault before exporting items.");
            LastError = err.Message;
            throw err;
        }
        if (SelectedItemDetail is null)
        {
            var err = new FfiException.NotFound("No item selected.");
            LastError = err.Message;
            throw err;
        }
        return SelectedItemDetail.Item.Id;
    }

    public bool DeleteItem(string id, bool permanent = false)
    {
        if (_disposed || IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(id))
        {
            return false;
        }

        var isSelected = string.Equals(SelectedItemDetail?.Item.Id, id, StringComparison.Ordinal);
        if (isSelected && !permanent && HasUnsavedChanges)
        {
            if (ActiveConflict is not null || !SaveDraft())
            {
                return false;
            }
        }

        try
        {
            _bridge.DeleteItem(id, permanent);
            ReloadMetadataAndItems();
            if (isSelected)
            {
                var next = SuppressAutoSelectOnDelete?.Invoke() == true
                    ? null
                    : (Items.Count > 0 ? _bridge.GetItem(Items[0].Id) : null);
                ApplySelectedDetail(next, forceResetDraft: true);
                _bridge.SetLastOpenItemId(next?.Item.DeletedAt is null ? next?.Item.Id : null);
            }
            LastError = null;
            return true;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            return false;
        }
    }

    public FfiItemDetail? RestoreTrashedItem(string id)
    {
        if (_disposed || IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(id))
        {
            return null;
        }

        try
        {
            var detail = _bridge.GetItem(id);
            if (detail is null || detail.Item.DeletedAt is null)
            {
                LastError = "Trashed item not found.";
                return null;
            }

            var revisions = _bridge.ListItemRevisions(id);
            var matchingRevision = FindMatchingLocalRevision(detail.Item, revisions);
            if (matchingRevision is null)
            {
                LastError = "Cannot restore trashed item because no local revision matches its current synced state.";
                return null;
            }

            var restored = _bridge.RestoreItemRevision(id, matchingRevision.Revision);
            ReloadMetadataAndItems();
            if (string.Equals(SelectedItemDetail?.Item.Id, id, StringComparison.Ordinal))
            {
                ApplySelectedDetail(restored, forceResetDraft: true);
                _bridge.SetLastOpenItemId(restored.Item.Id);
            }
            LastError = null;
            return restored;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            return null;
        }
    }

    private static FfiItemRevision? FindMatchingLocalRevision(
        FfiItem item,
        IReadOnlyList<FfiItemRevision> revisions)
    {
        foreach (var revision in revisions)
        {
            if (revision.Revision != item.Revision)
            {
                continue;
            }

            if (item.EncryptionMode != FfiEncryptionMode.E2eeV1
                && (!string.Equals(revision.Title, item.Title, StringComparison.Ordinal)
                    || !string.Equals(revision.ContentInline, item.ContentInline, StringComparison.Ordinal)))
            {
                continue;
            }

            return revision;
        }

        return null;
    }

    public bool PurgeTrash()
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return false;
        }

        try
        {
            var trashedItems = _bridge.ListTrashedItems(maxResults: uint.MaxValue, pageSize: 200);
            var selectedWasPurged = false;
            foreach (var item in trashedItems)
            {
                _bridge.DeleteItem(item.Id, permanent: true);
                if (string.Equals(SelectedItemDetail?.Item.Id, item.Id, StringComparison.Ordinal))
                {
                    selectedWasPurged = true;
                }
            }

            var trashedFolders = _bridge.ListFolders(parentId: null, includeDeleted: true)
                .Where(f => f.DeletedAt is not null)
                .ToList();
            foreach (var folder in trashedFolders)
            {
                _bridge.DeleteFolder(folder.Id, permanent: true);
            }

            var trashedTags = _bridge.ListTags(query: null, includeDeleted: true)
                .Where(t => t.DeletedAt is not null)
                .ToList();
            foreach (var tag in trashedTags)
            {
                _bridge.DeleteTag(tag.Id, permanent: true);
            }

            ReloadMetadataAndItems();
            if (selectedWasPurged)
            {
                ApplySelectedDetail(null, forceResetDraft: true);
                _bridge.SetLastOpenItemId(null);
            }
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
            SyncVaultStateFromBridgeIfUnlocked();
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

    public FfiFolder? UpdateFolder(string id, FfiFolderPatch patch)
    {
        if (_disposed || IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(id) || patch is null)
        {
            return null;
        }

        try
        {
            var updated = _bridge.UpdateFolder(id, patch);
            ReloadMetadataAndItems();
            if (SelectedItemDetail is { } current && !HasUnsavedChanges)
            {
                ApplySelectedDetail(_bridge.GetItem(current.Item.Id), forceResetDraft: true);
            }
            LastError = null;
            return updated;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            return null;
        }
    }

    public bool DeleteFolder(string id, bool permanent = false)
    {
        if (_disposed || IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(id))
        {
            return false;
        }

        try
        {
            _bridge.DeleteFolder(id, permanent);
            var clearedFolder = string.Equals(SelectedFolderId, id, StringComparison.Ordinal);
            if (clearedFolder)
            {
                SelectedFolderId = null;
            }
            ReloadMetadataAndItems();
            if (SelectedItemDetail is { } current)
            {
                ApplySelectedDetail(_bridge.GetItem(current.Item.Id), forceResetDraft: !HasUnsavedChanges);
            }
            if (clearedFolder)
            {
                FilterUpdated?.Invoke();
            }
            LastError = null;
            return true;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            return false;
        }
    }

    public HashSet<string> GetDescendantFolderIds(string folderId)
    {
        var visited = new HashSet<string>(StringComparer.Ordinal);
        if (string.IsNullOrWhiteSpace(folderId))
        {
            return visited;
        }

        visited.Add(folderId);
        var queue = new Queue<string>();
        queue.Enqueue(folderId);
        while (queue.Count > 0)
        {
            var current = queue.Dequeue();
            foreach (var folder in Folders)
            {
                if (string.Equals(folder.ParentId, current, StringComparison.Ordinal) && visited.Add(folder.Id))
                {
                    queue.Enqueue(folder.Id);
                }
            }
        }
        return visited;
    }

    public IReadOnlyList<FfiFolder> GetValidParentFolders(string folderId)
    {
        var excluded = GetDescendantFolderIds(folderId);
        return Folders.Where(f => !excluded.Contains(f.Id)).ToList();
    }

    public bool MoveSelectedItemToFolder(string? folderId)
    {
        if (_disposed || IsVaultLockedScreenActive || SelectedItemDetail is null)
        {
            return false;
        }
        if (ActiveConflict is not null)
        {
            return false;
        }
        if (HasUnsavedChanges && !SaveDraft())
        {
            return false;
        }

        var current = SelectedItemDetail;
        var targetFolderId = string.IsNullOrWhiteSpace(folderId) ? null : folderId.Trim();
        try
        {
            var updated = _bridge.PatchItem(
                current.Item.Id,
                new FfiItemPatch(
                    Title: null,
                    ContentInline: null,
                    ClearContent: false,
                    FolderId: targetFolderId,
                    ClearFolder: targetFolderId is null,
                    Pinned: null,
                    Archived: null,
                    TagNames: null,
                    BaseRevision: current.Item.Revision));
            ReloadMetadataAndItems();
            ApplySelectedDetail(updated, forceResetDraft: true);
            LastError = null;
            return true;
        }
        catch (FfiException.Conflict ex)
        {
            HandleSelectedItemPatchConflict(current, ex.Message);
            return false;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            return false;
        }
    }

    public FfiTag? CreateTag(string name, string? color = null)
    {
        if (_disposed || IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(name))
        {
            return null;
        }

        try
        {
            var tag = _bridge.CreateTag(
                name.Trim(),
                string.IsNullOrWhiteSpace(color) ? null : color.Trim());
            ReloadTags();
            OutboxPendingCount = _bridge.OutboxPendingCount();
            LastError = null;
            return tag;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            return null;
        }
    }

    public bool DeleteTag(string id, bool permanent = false)
    {
        if (_disposed || IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(id))
        {
            return false;
        }

        var targetName = Tags.FirstOrDefault(t => string.Equals(t.Id, id, StringComparison.Ordinal))?.Name;
        try
        {
            _bridge.DeleteTag(id, permanent);
            var clearedTag = targetName is not null
                && string.Equals(SelectedTagName, targetName, StringComparison.Ordinal);
            if (clearedTag)
            {
                SelectedTagName = null;
            }
            ReloadMetadataAndItems();
            if (SelectedItemDetail is { } current)
            {
                ApplySelectedDetail(_bridge.GetItem(current.Item.Id), forceResetDraft: !HasUnsavedChanges);
            }
            if (clearedTag)
            {
                FilterUpdated?.Invoke();
            }
            LastError = null;
            return true;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            return false;
        }
    }

    public bool AddTagToSelectedItem(string rawTagName)
    {
        var trimmed = rawTagName?.Trim() ?? string.Empty;
        if (string.IsNullOrEmpty(trimmed) || _disposed || IsVaultLockedScreenActive || SelectedItemDetail is null)
        {
            return false;
        }
        if (ActiveConflict is not null)
        {
            return false;
        }
        if (SelectedItemDetail.Tags.Any(t => string.Equals(t.Name, trimmed, StringComparison.Ordinal)))
        {
            return true;
        }
        if (HasUnsavedChanges && !SaveDraft())
        {
            return false;
        }

        var current = SelectedItemDetail;
        var nextTags = current.Tags.Select(t => t.Name).ToList();
        if (!nextTags.Any(t => string.Equals(t, trimmed, StringComparison.Ordinal)))
        {
            nextTags.Add(trimmed);
        }

        return ApplyTagsToSelectedItem(current, nextTags);
    }

    public bool RemoveTagFromSelectedItem(string tagName)
    {
        var trimmed = tagName?.Trim() ?? string.Empty;
        if (string.IsNullOrEmpty(trimmed) || _disposed || IsVaultLockedScreenActive || SelectedItemDetail is null)
        {
            return false;
        }
        if (ActiveConflict is not null)
        {
            return false;
        }
        if (!SelectedItemDetail.Tags.Any(t => string.Equals(t.Name, trimmed, StringComparison.Ordinal)))
        {
            return false;
        }
        if (HasUnsavedChanges && !SaveDraft())
        {
            return false;
        }

        var current = SelectedItemDetail;
        var nextTags = current.Tags
            .Select(t => t.Name)
            .Where(t => !string.Equals(t, trimmed, StringComparison.Ordinal))
            .ToList();

        return ApplyTagsToSelectedItem(current, nextTags);
    }

    public bool SetSelectedItemTags(IReadOnlyList<string> tagNames)
    {
        ArgumentNullException.ThrowIfNull(tagNames);
        if (_disposed || IsVaultLockedScreenActive || SelectedItemDetail is null)
        {
            return false;
        }
        if (ActiveConflict is not null)
        {
            return false;
        }
        if (HasUnsavedChanges && !SaveDraft())
        {
            return false;
        }

        var current = SelectedItemDetail;
        var normalized = new List<string>();
        var seen = new HashSet<string>(StringComparer.Ordinal);
        foreach (var raw in tagNames)
        {
            var trimmed = raw?.Trim() ?? string.Empty;
            if (!string.IsNullOrEmpty(trimmed) && seen.Add(trimmed))
            {
                normalized.Add(trimmed);
            }
        }

        return ApplyTagsToSelectedItem(current, normalized);
    }

    private bool ApplyTagsToSelectedItem(FfiItemDetail current, IReadOnlyList<string> nextTags)
    {
        try
        {
            var updated = _bridge.PatchItem(
                current.Item.Id,
                new FfiItemPatch(
                    Title: null,
                    ContentInline: null,
                    ClearContent: false,
                    FolderId: null,
                    ClearFolder: false,
                    Pinned: null,
                    Archived: null,
                    TagNames: nextTags,
                    BaseRevision: current.Item.Revision));
            ReloadMetadataAndItems();
            ApplySelectedDetail(updated, forceResetDraft: true);
            LastError = null;
            return true;
        }
        catch (FfiException.Conflict ex)
        {
            HandleSelectedItemPatchConflict(current, ex.Message);
            return false;
        }
        catch (Exception ex)
        {
            LastError = ex.Message;
            return false;
        }
    }

    private void HandleSelectedItemPatchConflict(FfiItemDetail current, string message)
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
            Message: message,
            DetectedAt: DateTimeOffset.UtcNow);
        LastError = message;
    }

    public void ConfigureSync(WorkspaceSyncConfiguration config)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        ArgumentNullException.ThrowIfNull(config);
        var normalizedUrl = EndpointValidator.NormalizeOrThrow(config.BaseUrl);
        var endpointChanged = _lastConfiguredEndpointKey is not null
            && !string.Equals(_lastConfiguredEndpointKey, normalizedUrl, StringComparison.OrdinalIgnoreCase);

        if (_syncCoordinator is not null)
        {
            _syncCoordinator.Configure(config);
        }
        else
        {
            _bridge.ConfigureSync(config);
        }

        _lastConfiguredEndpointKey = normalizedUrl;
        _syncEndpointGeneration++;
        ResetAiStatusState();
        ResetRemoteAiAndConfigInFlight(resetPolicyToDefault: endpointChanged);
        IsSyncConfigured = true;
    }

    public void ClearSyncConfiguration()
    {
        _syncEndpointGeneration++;
        _bridge.ClearSyncConfigurationState();
        _syncCoordinator?.ClearConfiguration();
        ResetAiStatusState();
        ResetRemoteAiAndConfigInFlight(resetPolicyToDefault: false);
        LoadCachedAiGlobalPolicySafe();
        LoadCachedKeymapConfigSafe();
        IsSyncConfigured = false;
        IsWatching = false;
        LastWatchReport = null;
        SyncStatus = OutboxPendingCount > 0 ? SyncStatusState.Offline : SyncStatusState.Idle;
        SyncStatusMessage = OutboxPendingCount > 0
            ? $"{OutboxPendingCount} local change(s)"
            : "Local ready";
    }

    internal bool HasAttachedSyncCoordinator =>
        _syncCoordinator is not null && _syncCoordinator.CurrentConfiguration is not null;

    internal async Task<FfiSyncReport> TriggerSyncStrictAsync(CancellationToken cancellationToken = default)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        if (_syncCoordinator is not null && _syncCoordinator.CurrentConfiguration is not null)
        {
            var report = await _syncCoordinator.TriggerSyncAsync(cancellationToken).ConfigureAwait(false);
            await _bridge.DrainPendingBlobThumbnailUploadsAsync(cancellationToken).ConfigureAwait(false);
            return report;
        }

        var fallbackReport = await Task.Run(_bridge.SyncNow, cancellationToken).ConfigureAwait(false);
        DispatchToUi(() => ApplySyncCompleted(fallbackReport));
        return fallbackReport;
    }

    internal void ApplyRemoteVaultRotationState(
        ulong pendingOutbox,
        bool syncedRemote,
        bool incompleteRemoteRotation,
        string? pushError)
    {
        if (_disposed)
        {
            return;
        }

        VaultConfigured = true;
        OutboxPendingCount = pendingOutbox;

        if (incompleteRemoteRotation)
        {
            SyncStatus = SyncStatusState.Error;
            SyncStatusMessage = string.IsNullOrWhiteSpace(pushError)
                ? $"Rotation pending push ({pendingOutbox} queued)"
                : $"Rotation push incomplete: {pushError}";
            LastError = pushError;
        }
        else if (syncedRemote)
        {
            SyncStatus = SyncStatusState.Synced;
            SyncStatusMessage = pendingOutbox > 0
                ? $"Synced ({pendingOutbox} pending)"
                : "Vault synced";
            LastError = null;
        }
        else
        {
            SyncStatus = pendingOutbox > 0 ? SyncStatusState.Offline : SyncStatus;
            if (pendingOutbox == 0)
            {
                LastError = null;
            }
        }

        if (!IsVaultLockedScreenActive && VaultUnlocked)
        {
            RefreshFromStorage();
        }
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
        return _bridge.IsVaultFolder(folderId);
    }

    public bool IsVaultProtectedItem(FfiItem item)
    {
        return _bridge.IsItemVaultProtected(item);
    }

    public bool IsItemIdVaultIsolated(string? itemId)
    {
        if (string.IsNullOrWhiteSpace(itemId))
        {
            return false;
        }
        if (SelectedItemDetail is { } selected && string.Equals(selected.Item.Id, itemId, StringComparison.Ordinal))
        {
            return IsVaultProtectedItem(selected.Item);
        }
        var cached = Items.FirstOrDefault(i => string.Equals(i.Id, itemId, StringComparison.Ordinal));
        if (cached is not null)
        {
            return IsVaultProtectedItem(cached);
        }
        return _bridge.IsItemIdVaultProtected(itemId);
    }

    public void CancelGraphLoad(bool resetSnapshot = false)
    {
        CancelAndDisposeCts(ref _graphCts);
        _graphGeneration++;
        IsLoadingGraph = false;
        if (resetSnapshot)
        {
            GraphSnapshot = new FfiGraphSnapshot([], []);
            GraphIsRemote = false;
            GraphIncludesVault = false;
            GraphNotice = null;
            GraphError = null;
        }
    }

    public async Task LoadGraphAsync(
        string? folderId = null,
        bool includeVault = false,
        bool preferRemote = false,
        CancellationToken cancellationToken = default)
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return;
        }

        CancelAndDisposeCts(ref _graphCts);
        var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        var token = cts.Token;
        _graphCts = cts;
        var gen = ++_graphGeneration;

        try
        {
            IsLoadingGraph = true;
            GraphError = null;

            if (preferRemote)
            {
                if (!IsSyncConfigured && _syncCoordinator?.CurrentConfiguration is null)
                {
                    await LoadLocalGraphFallbackAsync(
                        folderId,
                        "Sync not configured — showing local SQLite graph.",
                        gen,
                        token);
                    return;
                }

                if (IsVaultFolder(folderId))
                {
                    await LoadLocalGraphFallbackAsync(
                        folderId,
                        "Privacy Vault folders are excluded from remote graph — showing local non-vault graph.",
                        gen,
                        token);
                    return;
                }

                try
                {
                    var rawRemote = await _bridge.FetchRemoteGraphAsync(folderId, token);
                    token.ThrowIfCancellationRequested();
                    if (_graphGeneration != gen || _disposed || IsVaultLockedScreenActive)
                    {
                        if (_graphGeneration == gen)
                        {
                            IsLoadingGraph = false;
                        }
                        return;
                    }

                    GraphSnapshot = StripVaultNodes(rawRemote);
                    GraphIsRemote = true;
                    GraphIncludesVault = false;
                    GraphNotice = null;
                    IsLoadingGraph = false;
                }
                catch (OperationCanceledException)
                {
                    if (_graphGeneration == gen)
                    {
                        IsLoadingGraph = false;
                    }
                }
                catch (Exception)
                {
                    if (token.IsCancellationRequested || _graphGeneration != gen || _disposed || IsVaultLockedScreenActive)
                    {
                        if (_graphGeneration == gen)
                        {
                            IsLoadingGraph = false;
                        }
                        return;
                    }

                    await LoadLocalGraphFallbackAsync(
                        folderId,
                        "Remote graph unavailable — showing local SQLite graph.",
                        gen,
                        token);
                }
                return;
            }

            var currentVaultUnlocked = VaultUnlocked && _bridge.IsVaultUnlocked();
            var effectiveIncludeVault = includeVault && currentVaultUnlocked;
            if (!currentVaultUnlocked && IsVaultFolder(folderId))
            {
                GraphSnapshot = new FfiGraphSnapshot([], []);
                GraphIsRemote = false;
                GraphIncludesVault = false;
                GraphNotice = null;
                IsLoadingGraph = false;
                return;
            }

            try
            {
                var local = await _localGraphExecutor(folderId, effectiveIncludeVault, token);
                token.ThrowIfCancellationRequested();
                if (_graphGeneration != gen || _disposed || IsVaultLockedScreenActive)
                {
                    if (_graphGeneration == gen)
                    {
                        IsLoadingGraph = false;
                    }
                    return;
                }

                var stillVaultUnlocked = VaultUnlocked && _bridge.IsVaultUnlocked();
                if (effectiveIncludeVault && !stillVaultUnlocked)
                {
                    VaultUnlocked = false;
                    StripVaultNodesFromGraph();
                    IsLoadingGraph = false;
                    return;
                }

                if (!stillVaultUnlocked && IsVaultFolder(folderId))
                {
                    IsLoadingGraph = false;
                    return;
                }

                GraphSnapshot = stillVaultUnlocked ? local : StripVaultNodes(local);
                GraphIsRemote = false;
                GraphIncludesVault = effectiveIncludeVault && stillVaultUnlocked;
                GraphNotice = null;
                IsLoadingGraph = false;
            }
            catch (OperationCanceledException)
            {
                if (_graphGeneration == gen)
                {
                    IsLoadingGraph = false;
                }
            }
            catch (Exception ex)
            {
                if (token.IsCancellationRequested || _graphGeneration != gen || _disposed || IsVaultLockedScreenActive)
                {
                    if (_graphGeneration == gen)
                    {
                        IsLoadingGraph = false;
                    }
                    return;
                }
                GraphError = ex.Message;
                IsLoadingGraph = false;
            }
        }
        finally
        {
            DisposeCtsIfOwned(ref _graphCts, cts);
        }
    }

    public async Task RefreshAiIndexStatusAsync(string? itemId, CancellationToken cancellationToken = default)
    {
        if (_disposed || IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(itemId))
        {
            CancelAndDisposeCts(ref _aiStatusCts);
            _aiStatusGeneration++;
            IsLoadingAiStatus = false;
            AiIndexStatus = null;
            return;
        }

        CancelAndDisposeCts(ref _aiStatusCts);
        var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        var token = cts.Token;
        _aiStatusCts = cts;
        var gen = ++_aiStatusGeneration;

        try
        {
            AiStatusError = null;
            AiStatusMessage = null;

            if (IsItemIdVaultIsolated(itemId))
            {
                AiIndexStatus = null;
                IsLoadingAiStatus = false;
                return;
            }

            if (!IsSyncConfigured && _syncCoordinator?.CurrentConfiguration is null)
            {
                AiIndexStatus = null;
                IsLoadingAiStatus = false;
                AiStatusMessage = "Sync not configured — connect to a server to inspect AI index status.";
                return;
            }

            IsLoadingAiStatus = true;
            try
            {
                var status = await _bridge.GetAiIndexStatusAsync(itemId, token);
                if (token.IsCancellationRequested || _aiStatusGeneration != gen || _disposed || IsVaultLockedScreenActive || IsItemIdVaultIsolated(itemId))
                {
                    return;
                }
                AiIndexStatus = status;
            }
            catch (OperationCanceledException)
            {
            }
            catch (Exception ex)
            {
                if (!token.IsCancellationRequested && _aiStatusGeneration == gen && !_disposed && !IsVaultLockedScreenActive)
                {
                    AiStatusError = ex.Message;
                }
            }
            finally
            {
                if (_aiStatusGeneration == gen)
                {
                    IsLoadingAiStatus = false;
                }
            }
        }
        finally
        {
            DisposeCtsIfOwned(ref _aiStatusCts, cts);
        }
    }

    public async Task<FfiAiReindexResult?> TriggerAiReindexAsync(
        string? itemId,
        CancellationToken cancellationToken = default)
    {
        if (_disposed || IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(itemId))
        {
            return null;
        }

        CancelAndDisposeCts(ref _aiReindexCts);
        var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        var token = cts.Token;
        _aiReindexCts = cts;
        var gen = ++_aiReindexGeneration;

        try
        {
            AiStatusError = null;
            AiStatusMessage = null;

            if (IsItemIdVaultIsolated(itemId))
            {
                AiIndexStatus = null;
                IsReindexingAi = false;
                AiStatusError = "Encrypted Privacy Vault (e2ee_v1) items are excluded from AI indexing.";
                return null;
            }

            if (!IsSyncConfigured && _syncCoordinator?.CurrentConfiguration is null)
            {
                IsReindexingAi = false;
                AiStatusError = "Sync not configured — connect to a server to reindex items.";
                return null;
            }

            IsReindexingAi = true;
            try
            {
                var result = await _bridge.TriggerAiReindexAsync(itemId, token);
                if (token.IsCancellationRequested || _aiReindexGeneration != gen || _disposed || IsVaultLockedScreenActive || IsItemIdVaultIsolated(itemId))
                {
                    return null;
                }

                var prev = AiIndexStatus?.ItemId == result.ItemId ? AiIndexStatus : null;
                AiIndexStatus = new FfiAiIndexStatusResult(
                    ItemId: result.ItemId,
                    AiIndexStatus: result.AiIndexStatus,
                    AiEnabled: prev?.AiEnabled ?? (result.AiIndexStatus != FfiAiIndexStatus.Disabled),
                    PolicyReason: result.Reason ?? prev?.PolicyReason,
                    Revision: prev?.Revision ?? (SelectedItemDetail?.Item.Id == result.ItemId ? SelectedItemDetail.Item.Revision : 1UL),
                    UpdatedAt: prev?.UpdatedAt ?? 0L);
                AiStatusMessage = result.Queued ? "Reindex queued." : (result.Reason ?? "Reindex skipped.");
                return result;
            }
            catch (OperationCanceledException)
            {
                return null;
            }
            catch (Exception ex)
            {
                if (!token.IsCancellationRequested && _aiReindexGeneration == gen && !_disposed && !IsVaultLockedScreenActive)
                {
                    AiStatusError = ex.Message;
                }
                return null;
            }
            finally
            {
                if (_aiReindexGeneration == gen)
                {
                    IsReindexingAi = false;
                }
            }
        }
        finally
        {
            DisposeCtsIfOwned(ref _aiReindexCts, cts);
        }
    }

    public FfiConfigEntry? GetCachedConfig(string key)
    {
        if (_disposed || IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(key))
        {
            return null;
        }
        return _bridge.GetCachedConfig(key);
    }

    public IReadOnlyList<FfiConfigEntry> ListCachedConfigs(string? prefix = null)
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return [];
        }
        return _bridge.ListCachedConfigs(prefix);
    }

    public FfiAiGlobalPolicy GetCachedAiGlobalPolicy()
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return DefaultAiGlobalPolicy;
        }
        return _bridge.GetCachedAiGlobalEnabled();
    }

    public async Task<FfiConfigEntry?> GetRemoteConfigAsync(
        string key,
        CancellationToken cancellationToken = default)
    {
        if (_disposed || IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(key))
        {
            return null;
        }

        CancelAndDisposeCts(ref _remoteConfigCts);
        var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        var token = cts.Token;
        _remoteConfigCts = cts;
        var gen = ++_remoteConfigGeneration;
        var endpointGen = _syncEndpointGeneration;
        var trimmedKey = key.Trim();

        try
        {
            ConfigError = null;
            ConfigMessage = null;

            if (!IsSyncConfigured && _syncCoordinator?.CurrentConfiguration is null)
            {
                var cached = _bridge.GetCachedConfig(trimmedKey);
                if (IsConfigOpStale(token, gen, endpointGen))
                {
                    return null;
                }
                LastRemoteConfigEntry = cached;
                ConfigMessage = "Sync not configured — using cached config.";
                return cached;
            }

            try
            {
                var entry = await _bridge.GetRemoteConfigAsync(trimmedKey, token);
                if (IsConfigOpStale(token, gen, endpointGen))
                {
                    return null;
                }
                LastRemoteConfigEntry = entry;
                if (string.Equals(trimmedKey, AiGlobalEnabledConfigKey, StringComparison.Ordinal)
                    && !IsUpdatingAiGlobalPolicy)
                {
                    LoadCachedAiGlobalPolicySafe();
                }
                if (IsKeymapConfigKey(trimmedKey) && !IsSavingKeymapConfig)
                {
                    _keymapMutationEpoch++;
                    SyncKeymapFromLocalCache(KeymapMode, isCachedFallback: false);
                    NotifyKeymapChanged();
                }
                return entry;
            }
            catch (OperationCanceledException)
            {
                return null;
            }
            catch (FfiException.Sync)
            {
                if (IsConfigOpStale(token, gen, endpointGen))
                {
                    return null;
                }
                var cached = _bridge.GetCachedConfig(trimmedKey);
                LastRemoteConfigEntry = cached;
                ConfigMessage = "Server unreachable — using cached config.";
                ConfigError = null;
                return cached;
            }
            catch (Exception ex)
            {
                if (!IsConfigOpStale(token, gen, endpointGen))
                {
                    ConfigError = ex.Message;
                }
                return null;
            }
        }
        finally
        {
            DisposeCtsIfOwned(ref _remoteConfigCts, cts);
        }
    }

    public async Task<FfiConfigEntry?> PutRemoteConfigAsync(
        string key,
        string valueJson,
        ulong? baseRevision = null,
        CancellationToken cancellationToken = default)
    {
        if (_disposed || IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(key) || string.IsNullOrWhiteSpace(valueJson))
        {
            return null;
        }

        CancelAndDisposeCts(ref _remoteConfigCts);
        var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        var token = cts.Token;
        _remoteConfigCts = cts;
        var gen = ++_remoteConfigGeneration;
        var endpointGen = _syncEndpointGeneration;
        var trimmedKey = key.Trim();

        try
        {
            ConfigError = null;
            ConfigMessage = null;
            ActiveConfigConflict = null;

            if (!IsSyncConfigured && _syncCoordinator?.CurrentConfiguration is null)
            {
                return TrySaveLocalConfigFallback(
                    trimmedKey,
                    valueJson,
                    baseRevision,
                    "Sync not configured — saved config locally for sync.");
            }

            try
            {
                var updated = await _bridge.PutRemoteConfigAsync(trimmedKey, valueJson, baseRevision, token);
                if (IsConfigOpStale(token, gen, endpointGen))
                {
                    return null;
                }
                LastRemoteConfigEntry = updated;
                ActiveConfigConflict = null;
                ConfigError = null;
                ConfigMessage = $"Saved config '{trimmedKey}' (rev {updated.Revision}).";
                if (string.Equals(trimmedKey, AiGlobalEnabledConfigKey, StringComparison.Ordinal))
                {
                    _aiPolicyMutationEpoch++;
                    AiGlobalPolicyConflict = null;
                    AiGlobalPolicyError = null;
                    LoadCachedAiGlobalPolicySafe();
                }
                if (IsKeymapConfigKey(trimmedKey))
                {
                    _keymapMutationEpoch++;
                    KeymapConfigConflict = null;
                    KeymapConfigError = null;
                    if (string.Equals(updated.Key, KeymapOverridesConfigKey, StringComparison.Ordinal))
                    {
                        KeymapMode = _bridge.ResolveConfiguredKeymapMode(KeymapMode);
                        KeymapModeEntry = _bridge.GetCachedConfig(KeymapModeConfigKey);
                        var matchesSubmitted = DoesReturnedKeymapOverridesMatchSubmitted(valueJson, updated.ValueJson);
                        var evaluated = ApplyKeymapOverridesEntry(updated, isLocalSave: matchesSubmitted);
                        KeymapConfigIsCachedFallback = false;
                        if (evaluated.PendingRemote is { } pending)
                        {
                            KeymapConfigStatusMessage = $"Remote keymap.overrides (rev {pending.Revision}) requires local approval.";
                            ConfigMessage = $"Saved '{updated.Key}' (rev {updated.Revision}); remote keymap.overrides requires local approval.";
                        }
                        else if (!matchesSubmitted)
                        {
                            KeymapConfigStatusMessage = $"Remote keymap.overrides (rev {updated.Revision}) differed from submitted payload.";
                        }
                        else
                        {
                            KeymapConfigStatusMessage = $"Synced keymap.overrides (rev {updated.Revision}).";
                        }
                    }
                    else
                    {
                        SyncKeymapFromLocalCache(KeymapMode, isCachedFallback: false);
                    }
                    NotifyKeymapChanged();
                }
                return updated;
            }
            catch (OperationCanceledException)
            {
                return null;
            }
            catch (FfiException.Conflict ex)
            {
                if (IsConfigOpStale(token, gen, endpointGen))
                {
                    return null;
                }
                FfiConfigEntry? latest = null;
                try
                {
                    latest = await _bridge.GetRemoteConfigAsync(trimmedKey, token);
                }
                catch
                {
                }
                if (IsConfigOpStale(token, gen, endpointGen))
                {
                    return null;
                }
                if (latest is not null)
                {
                    LastRemoteConfigEntry = latest;
                }
                var conflict = new ConfigConflictNotice(
                    Key: trimmedKey,
                    LocalBaseRevision: baseRevision,
                    ServerRevision: latest?.Revision,
                    Message: ex.Message,
                    DetectedAt: DateTimeOffset.UtcNow);
                ActiveConfigConflict = conflict;
                ConfigError = ex.Message;
                if (string.Equals(trimmedKey, AiGlobalEnabledConfigKey, StringComparison.Ordinal))
                {
                    _aiPolicyMutationEpoch++;
                    AiGlobalPolicyConflict = conflict;
                    AiGlobalPolicyError = ex.Message;
                    LoadCachedAiGlobalPolicySafe();
                }
                if (IsKeymapConfigKey(trimmedKey))
                {
                    _keymapMutationEpoch++;
                    KeymapConfigConflict = conflict;
                    KeymapConfigError = ex.Message;
                    SyncKeymapFromLocalCache(KeymapMode, isCachedFallback: false);
                    NotifyKeymapChanged();
                }
                return null;
            }
            catch (FfiException.Sync)
            {
                if (IsConfigOpStale(token, gen, endpointGen))
                {
                    return null;
                }
                return TrySaveLocalConfigFallback(
                    trimmedKey,
                    valueJson,
                    baseRevision,
                    "Server unreachable — saved config locally for sync.");
            }
            catch (Exception ex)
            {
                if (!IsConfigOpStale(token, gen, endpointGen))
                {
                    ConfigError = ex.Message;
                }
                return null;
            }
        }
        finally
        {
            DisposeCtsIfOwned(ref _remoteConfigCts, cts);
        }
    }

    public async Task<FfiAiGlobalPolicy?> RefreshAiGlobalPolicyAsync(CancellationToken cancellationToken = default)
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return null;
        }

        CancelAndDisposeCts(ref _aiPolicyRefreshCts);
        var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        var token = cts.Token;
        _aiPolicyRefreshCts = cts;
        var gen = ++_aiPolicyRefreshGeneration;
        var endpointGen = _syncEndpointGeneration;
        var updateGenAtStart = _aiPolicyUpdateGeneration;
        var mutationEpochAtStart = _aiPolicyMutationEpoch;

        try
        {
            if (IsAiPolicyRefreshStale(token, gen, endpointGen, updateGenAtStart, mutationEpochAtStart))
            {
                return null;
            }

            AiGlobalPolicyError = null;
            AiGlobalPolicyMessage = null;

            if (!IsSyncConfigured && _syncCoordinator?.CurrentConfiguration is null)
            {
                var cached = _bridge.GetCachedAiGlobalEnabled();
                if (IsAiPolicyRefreshStale(token, gen, endpointGen, updateGenAtStart, mutationEpochAtStart))
                {
                    return null;
                }
                AiGlobalPolicy = cached;
                AiGlobalPolicyMessage = "Sync not configured — using cached AI policy.";
                return cached;
            }

            IsLoadingAiGlobalPolicy = true;
            try
            {
                var policy = await _bridge.GetAiGlobalEnabledAsync(token);
                if (IsAiPolicyRefreshStale(token, gen, endpointGen, updateGenAtStart, mutationEpochAtStart))
                {
                    return null;
                }
                AiGlobalPolicy = policy;
                AiGlobalPolicyConflict = null;
                AiGlobalPolicyError = null;
                AiGlobalPolicyMessage = policy.Configured && policy.Revision is { } rev
                    ? $"Synced policy (rev {rev})."
                    : null;
                return policy;
            }
            catch (OperationCanceledException)
            {
                return null;
            }
            catch (FfiException.Sync)
            {
                if (IsAiPolicyRefreshStale(token, gen, endpointGen, updateGenAtStart, mutationEpochAtStart))
                {
                    return null;
                }
                var cached = _bridge.GetCachedAiGlobalEnabled();
                AiGlobalPolicy = cached;
                AiGlobalPolicyError = null;
                AiGlobalPolicyMessage = "Server unreachable — using cached AI policy.";
                return cached;
            }
            catch (Exception ex)
            {
                if (!IsAiPolicyRefreshStale(token, gen, endpointGen, updateGenAtStart, mutationEpochAtStart))
                {
                    AiGlobalPolicyError = ex.Message;
                }
                return null;
            }
        }
        finally
        {
            if (_aiPolicyRefreshGeneration == gen)
            {
                IsLoadingAiGlobalPolicy = false;
            }
            DisposeCtsIfOwned(ref _aiPolicyRefreshCts, cts);
        }
    }

    public async Task<FfiAiGlobalPolicy?> SetAiGlobalEnabledAsync(
        bool enabled,
        ulong? baseRevision = null,
        CancellationToken cancellationToken = default)
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return null;
        }

        CancelAndDisposeCts(ref _aiPolicyRefreshCts);
        _aiPolicyRefreshGeneration++;
        IsLoadingAiGlobalPolicy = false;

        CancelAndDisposeCts(ref _aiPolicyUpdateCts);
        var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        var token = cts.Token;
        _aiPolicyUpdateCts = cts;
        var gen = ++_aiPolicyUpdateGeneration;
        var endpointGen = _syncEndpointGeneration;

        try
        {
            if (IsAiPolicyUpdateStale(token, gen, endpointGen))
            {
                return null;
            }

            AiGlobalPolicyError = null;
            AiGlobalPolicyMessage = null;
            AiGlobalPolicyConflict = null;
            ActiveConfigConflict = null;

            if (!IsSyncConfigured && _syncCoordinator?.CurrentConfiguration is null)
            {
                var offlineSaved = TrySaveLocalAiPolicyFallback(
                    enabled,
                    baseRevision,
                    "Offline — saved AI policy locally for sync.");
                _aiPolicyMutationEpoch++;
                return offlineSaved;
            }

            var effectiveBaseRevision = baseRevision ?? (_aiGlobalPolicy.Configured ? _aiGlobalPolicy.Revision : null);
            IsUpdatingAiGlobalPolicy = true;
            try
            {
                var updated = await _bridge.SetAiGlobalEnabledAsync(enabled, effectiveBaseRevision, token);
                if (IsAiPolicyUpdateStale(token, gen, endpointGen))
                {
                    return null;
                }
                _aiPolicyMutationEpoch++;
                AiGlobalPolicy = updated;
                AiGlobalPolicyConflict = null;
                ActiveConfigConflict = null;
                AiGlobalPolicyError = null;
                AiGlobalPolicyMessage = updated.Revision is { } rev
                    ? $"Synced policy (rev {rev})."
                    : "Synced policy.";
                return updated;
            }
            catch (OperationCanceledException)
            {
                return null;
            }
            catch (FfiException.Conflict ex)
            {
                if (IsAiPolicyUpdateStale(token, gen, endpointGen))
                {
                    return null;
                }
                FfiAiGlobalPolicy? latest = null;
                try
                {
                    latest = await _bridge.GetAiGlobalEnabledAsync(token);
                }
                catch
                {
                }
                if (IsAiPolicyUpdateStale(token, gen, endpointGen))
                {
                    return null;
                }
                _aiPolicyMutationEpoch++;
                if (latest is not null)
                {
                    AiGlobalPolicy = latest;
                }
                var conflict = new ConfigConflictNotice(
                    Key: AiGlobalEnabledConfigKey,
                    LocalBaseRevision: effectiveBaseRevision,
                    ServerRevision: latest?.Revision,
                    Message: ex.Message,
                    DetectedAt: DateTimeOffset.UtcNow);
                AiGlobalPolicyConflict = conflict;
                ActiveConfigConflict = conflict;
                AiGlobalPolicyError = ex.Message;
                AiGlobalPolicyMessage = latest is not null
                    ? $"Revision conflict (server rev {latest.Revision?.ToString() ?? "--"}). Latest policy loaded."
                    : "Revision conflict while updating global AI policy.";
                return null;
            }
            catch (FfiException.Sync)
            {
                if (IsAiPolicyUpdateStale(token, gen, endpointGen))
                {
                    return null;
                }
                _aiPolicyMutationEpoch++;
                return TrySaveLocalAiPolicyFallback(
                    enabled,
                    baseRevision,
                    "Server unreachable — saved AI policy locally for sync.");
            }
            catch (Exception ex)
            {
                if (!IsAiPolicyUpdateStale(token, gen, endpointGen))
                {
                    AiGlobalPolicyError = ex.Message;
                }
                return null;
            }
        }
        finally
        {
            if (_aiPolicyUpdateGeneration == gen)
            {
                IsUpdatingAiGlobalPolicy = false;
            }
            DisposeCtsIfOwned(ref _aiPolicyUpdateCts, cts);
        }
    }

    public void ClearKeymapConfigError()
    {
        KeymapConfigError = null;
        KeymapConfigConflict = null;
    }

    public PendingRemoteKeymapOverrides? ApprovePendingRemoteKeymapOverrides()
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return null;
        }

        PendingRemoteKeymapOverrides? pending;
        lock (_keymapApprovalLock)
        {
            pending = _pendingRemoteKeymapOverrides;
            if (pending is null)
            {
                return null;
            }

            try
            {
                TypicaWorkspaceBridge.ValidateRemoteKeymapOverridesJson(pending.ValueJson, locallyApproved: true);
            }
            catch (Exception ex)
            {
                KeymapConfigError = ex.Message;
                return null;
            }

            var state = _keymapApprovalStore.Load();
            _keymapApprovalStore.Save(state with
            {
                Approved = new KeymapApprovalRecord(pending.Revision, pending.PayloadDigest),
                Rejected = null,
                ApprovedOverridesJson = pending.ValueJson,
                ActiveOverridesLocallyApproved = true,
                PendingLocalSavePayloadDigest = null
            });
        }

        PendingRemoteKeymapOverrides = null;
        KeymapOverridesJson = pending.ValueJson;
        IsActiveKeymapOverridesLocallyApproved = true;
        KeymapConfigError = null;
        KeymapConfigConflict = null;
        KeymapConfigStatusMessage = $"Approved remote keymap.overrides (rev {pending.Revision}).";
        NotifyKeymapChanged();
        return pending;
    }

    public PendingRemoteKeymapOverrides? RejectPendingRemoteKeymapOverrides()
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return null;
        }

        PendingRemoteKeymapOverrides? pending;
        string? restoredJson;
        bool restoredApproved;
        lock (_keymapApprovalLock)
        {
            pending = _pendingRemoteKeymapOverrides;
            if (pending is null)
            {
                return null;
            }

            var state = _keymapApprovalStore.Load();
            _keymapApprovalStore.Save(state with
            {
                Rejected = new KeymapApprovalRecord(pending.Revision, pending.PayloadDigest)
            });
            restoredJson = state.ApprovedOverridesJson;
            restoredApproved = state.ActiveOverridesLocallyApproved;
        }

        PendingRemoteKeymapOverrides = null;
        KeymapOverridesJson = restoredJson;
        IsActiveKeymapOverridesLocallyApproved = restoredApproved;
        KeymapConfigError = null;
        KeymapConfigConflict = null;
        KeymapConfigStatusMessage = $"Rejected remote keymap.overrides (rev {pending.Revision}); keeping previous overrides.";
        NotifyKeymapChanged();
        return pending;
    }

    public async Task RefreshKeymapConfigAsync(CancellationToken cancellationToken = default)
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return;
        }

        CancelAndDisposeCts(ref _keymapRefreshCts);
        var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        var token = cts.Token;
        _keymapRefreshCts = cts;
        var gen = ++_keymapRefreshGeneration;
        var endpointGen = _syncEndpointGeneration;
        var modeUpdateGenAtStart = _keymapModeUpdateGeneration;
        var overridesUpdateGenAtStart = _keymapOverridesUpdateGeneration;
        var mutationEpochAtStart = _keymapMutationEpoch;

        try
        {
            if (IsKeymapRefreshStale(token, gen, endpointGen, modeUpdateGenAtStart, overridesUpdateGenAtStart, mutationEpochAtStart))
            {
                return;
            }

            KeymapConfigError = null;
            KeymapConfigConflict = null;
            KeymapConfigStatusMessage = null;

            if (!IsSyncConfigured && _syncCoordinator?.CurrentConfiguration is null)
            {
                if (IsKeymapRefreshStale(token, gen, endpointGen, modeUpdateGenAtStart, overridesUpdateGenAtStart, mutationEpochAtStart))
                {
                    return;
                }
                SyncKeymapFromLocalCache(KeymapMode, isCachedFallback: true);
                KeymapConfigStatusMessage = "Sync not configured — using cached keymap config.";
                NotifyKeymapChanged();
                return;
            }

            IsLoadingKeymapConfig = true;
            try
            {
                var modeEntry = await _bridge.GetRemoteConfigAsync(KeymapModeConfigKey, token);
                var overridesEntry = await _bridge.GetRemoteConfigAsync(KeymapOverridesConfigKey, token);
                if (IsKeymapRefreshStale(token, gen, endpointGen, modeUpdateGenAtStart, overridesUpdateGenAtStart, mutationEpochAtStart))
                {
                    return;
                }

                if (modeEntry is not null && TypicaWorkspaceBridge.ParseKeymapModeJson(modeEntry.ValueJson) is null)
                {
                    KeymapConfigError = $"Invalid remote {KeymapModeConfigKey} value: {modeEntry.ValueJson}";
                    return;
                }

                if (overridesEntry is not null)
                {
                    var trimmed = overridesEntry.ValueJson.Trim();
                    if (!string.IsNullOrEmpty(trimmed) && !string.Equals(trimmed, "null", StringComparison.Ordinal))
                    {
                        TypicaWorkspaceBridge.ValidateKeymapOverridesJson(trimmed);
                    }
                }

                KeymapMode = _bridge.ResolveConfiguredKeymapMode(KeymapMode);
                KeymapModeEntry = _bridge.GetCachedConfig(KeymapModeConfigKey);
                var resolvedOverridesEntry = overridesEntry ?? ResolveKeymapOverridesEntryForApproval();
                var evaluated = ApplyKeymapOverridesEntry(resolvedOverridesEntry, isLocalSave: false);
                KeymapConfigIsCachedFallback = false;
                KeymapConfigError = null;
                KeymapConfigConflict = null;
                KeymapConfigStatusMessage = evaluated.PendingRemote is { } pending
                    ? $"Remote keymap.overrides (rev {pending.Revision}) requires local approval."
                    : "Synced keymap config.";
                NotifyKeymapChanged();
            }
            catch (OperationCanceledException)
            {
            }
            catch (FfiException.Sync)
            {
                if (IsKeymapRefreshStale(token, gen, endpointGen, modeUpdateGenAtStart, overridesUpdateGenAtStart, mutationEpochAtStart))
                {
                    return;
                }
                SyncKeymapFromLocalCache(KeymapMode, isCachedFallback: true);
                KeymapConfigError = null;
                KeymapConfigConflict = null;
                KeymapConfigStatusMessage = "Server unreachable — using cached keymap config.";
                NotifyKeymapChanged();
            }
            catch (Exception ex)
            {
                if (!IsKeymapRefreshStale(token, gen, endpointGen, modeUpdateGenAtStart, overridesUpdateGenAtStart, mutationEpochAtStart))
                {
                    KeymapConfigError = ex.Message;
                }
            }
        }
        finally
        {
            if (_keymapRefreshGeneration == gen)
            {
                IsLoadingKeymapConfig = false;
            }
            DisposeCtsIfOwned(ref _keymapRefreshCts, cts);
        }
    }

    public async Task<FfiKeymapMode?> SaveKeymapModeAsync(
        FfiKeymapMode mode,
        ulong? baseRevision = null,
        CancellationToken cancellationToken = default)
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return null;
        }

        CancelAndDisposeCts(ref _keymapRefreshCts);
        _keymapRefreshGeneration++;
        IsLoadingKeymapConfig = false;

        CancelAndDisposeCts(ref _keymapModeUpdateCts);
        var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        var token = cts.Token;
        _keymapModeUpdateCts = cts;
        var gen = ++_keymapModeUpdateGeneration;
        var endpointGen = _syncEndpointGeneration;
        var encodedJson = TypicaWorkspaceBridge.SerializeKeymapModeJson(mode);

        try
        {
            if (IsKeymapModeUpdateStale(token, gen, endpointGen))
            {
                return null;
            }

            KeymapConfigError = null;
            KeymapConfigConflict = null;
            ActiveConfigConflict = null;
            KeymapConfigStatusMessage = null;

            var effectiveBaseRevision = baseRevision ?? KeymapModeEntry?.Revision;

            if (!IsSyncConfigured && _syncCoordinator?.CurrentConfiguration is null)
            {
                _keymapMutationEpoch++;
                return TrySaveLocalKeymapModeFallback(
                    mode,
                    encodedJson,
                    effectiveBaseRevision,
                    "Offline — saved keymap.mode locally for sync.");
            }

            UpdateKeymapSavingFlag();
            try
            {
                var updated = await _bridge.PutRemoteConfigAsync(KeymapModeConfigKey, encodedJson, effectiveBaseRevision, token);
                if (IsKeymapModeUpdateStale(token, gen, endpointGen))
                {
                    return null;
                }
                _keymapMutationEpoch++;
                KeymapModeEntry = updated;
                KeymapMode = mode;
                KeymapConfigIsCachedFallback = false;
                KeymapConfigConflict = null;
                ActiveConfigConflict = null;
                KeymapConfigError = null;
                KeymapConfigStatusMessage = $"Synced keymap.mode (rev {updated.Revision}).";
                NotifyKeymapChanged();
                return mode;
            }
            catch (OperationCanceledException)
            {
                return null;
            }
            catch (FfiException.Conflict ex)
            {
                if (IsKeymapModeUpdateStale(token, gen, endpointGen))
                {
                    return null;
                }
                FfiConfigEntry? latest = null;
                try
                {
                    latest = await _bridge.GetRemoteConfigAsync(KeymapModeConfigKey, token);
                }
                catch
                {
                }
                if (IsKeymapModeUpdateStale(token, gen, endpointGen))
                {
                    return null;
                }
                _keymapMutationEpoch++;
                SyncKeymapFromLocalCache(KeymapMode, isCachedFallback: false);
                var conflict = new ConfigConflictNotice(
                    Key: KeymapModeConfigKey,
                    LocalBaseRevision: effectiveBaseRevision,
                    ServerRevision: latest?.Revision ?? KeymapModeEntry?.Revision,
                    Message: ex.Message,
                    DetectedAt: DateTimeOffset.UtcNow);
                KeymapConfigConflict = conflict;
                ActiveConfigConflict = conflict;
                KeymapConfigError = ex.Message;
                KeymapConfigStatusMessage = conflict.ServerRevision is { } rev
                    ? $"Revision conflict on keymap.mode (server rev {rev})."
                    : "Revision conflict while updating keymap.mode.";
                NotifyKeymapChanged();
                return null;
            }
            catch (FfiException.Sync)
            {
                if (IsKeymapModeUpdateStale(token, gen, endpointGen))
                {
                    return null;
                }
                _keymapMutationEpoch++;
                return TrySaveLocalKeymapModeFallback(
                    mode,
                    encodedJson,
                    effectiveBaseRevision,
                    "Server unreachable — saved keymap.mode locally for sync.");
            }
            catch (Exception ex)
            {
                if (!IsKeymapModeUpdateStale(token, gen, endpointGen))
                {
                    KeymapConfigError = ex.Message;
                }
                return null;
            }
        }
        finally
        {
            DisposeCtsIfOwned(ref _keymapModeUpdateCts, cts);
            UpdateKeymapSavingFlag();
        }
    }

    public async Task<FfiConfigEntry?> SaveKeymapOverridesAsync(
        string overridesJson,
        ulong? baseRevision = null,
        CancellationToken cancellationToken = default)
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return null;
        }

        var trimmed = overridesJson?.Trim() ?? string.Empty;
        var candidate = string.IsNullOrEmpty(trimmed) ? "{\"version\":1}" : trimmed;

        try
        {
            TypicaWorkspaceBridge.ValidateKeymapOverridesJson(candidate);
        }
        catch (Exception ex)
        {
            KeymapConfigConflict = null;
            KeymapConfigError = ex.Message;
            return null;
        }

        CancelAndDisposeCts(ref _keymapRefreshCts);
        _keymapRefreshGeneration++;
        IsLoadingKeymapConfig = false;

        CancelAndDisposeCts(ref _keymapOverridesUpdateCts);
        var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        var token = cts.Token;
        _keymapOverridesUpdateCts = cts;
        var gen = ++_keymapOverridesUpdateGeneration;
        var endpointGen = _syncEndpointGeneration;

        try
        {
            if (IsKeymapOverridesUpdateStale(token, gen, endpointGen))
            {
                return null;
            }

            KeymapConfigError = null;
            KeymapConfigConflict = null;
            ActiveConfigConflict = null;
            KeymapConfigStatusMessage = null;

            var effectiveBaseRevision = baseRevision ?? KeymapOverridesEntry?.Revision;

            if (!IsSyncConfigured && _syncCoordinator?.CurrentConfiguration is null)
            {
                _keymapMutationEpoch++;
                return TrySaveLocalKeymapOverridesFallback(
                    candidate,
                    effectiveBaseRevision,
                    "Offline — saved keymap.overrides locally for sync.");
            }

            UpdateKeymapSavingFlag();
            try
            {
                var updated = await _bridge.PutRemoteConfigAsync(KeymapOverridesConfigKey, candidate, effectiveBaseRevision, token);
                if (IsKeymapOverridesUpdateStale(token, gen, endpointGen))
                {
                    return null;
                }
                _keymapMutationEpoch++;
                var matchesSubmitted = DoesReturnedKeymapOverridesMatchSubmitted(candidate, updated.ValueJson);
                var evaluated = ApplyKeymapOverridesEntry(updated, isLocalSave: matchesSubmitted);
                KeymapConfigIsCachedFallback = false;
                KeymapConfigConflict = null;
                ActiveConfigConflict = null;
                KeymapConfigError = null;
                KeymapConfigStatusMessage = evaluated.PendingRemote is { } pending
                    ? $"Remote keymap.overrides (rev {pending.Revision}) requires local approval."
                    : !matchesSubmitted
                        ? $"Remote keymap.overrides (rev {updated.Revision}) differed from submitted payload."
                        : $"Synced keymap.overrides (rev {updated.Revision}).";
                NotifyKeymapChanged();
                return updated;
            }
            catch (OperationCanceledException)
            {
                return null;
            }
            catch (FfiException.Conflict ex)
            {
                if (IsKeymapOverridesUpdateStale(token, gen, endpointGen))
                {
                    return null;
                }
                FfiConfigEntry? latest = null;
                try
                {
                    latest = await _bridge.GetRemoteConfigAsync(KeymapOverridesConfigKey, token);
                }
                catch
                {
                }
                if (IsKeymapOverridesUpdateStale(token, gen, endpointGen))
                {
                    return null;
                }
                _keymapMutationEpoch++;
                SyncKeymapFromLocalCache(KeymapMode, isCachedFallback: false);
                var conflict = new ConfigConflictNotice(
                    Key: KeymapOverridesConfigKey,
                    LocalBaseRevision: effectiveBaseRevision,
                    ServerRevision: latest?.Revision ?? KeymapOverridesEntry?.Revision,
                    Message: ex.Message,
                    DetectedAt: DateTimeOffset.UtcNow);
                KeymapConfigConflict = conflict;
                ActiveConfigConflict = conflict;
                KeymapConfigError = ex.Message;
                KeymapConfigStatusMessage = conflict.ServerRevision is { } rev
                    ? $"Revision conflict on keymap.overrides (server rev {rev})."
                    : "Revision conflict while updating keymap.overrides.";
                NotifyKeymapChanged();
                return null;
            }
            catch (FfiException.Sync)
            {
                if (IsKeymapOverridesUpdateStale(token, gen, endpointGen))
                {
                    return null;
                }
                _keymapMutationEpoch++;
                return TrySaveLocalKeymapOverridesFallback(
                    candidate,
                    effectiveBaseRevision,
                    "Server unreachable — saved keymap.overrides locally for sync.");
            }
            catch (Exception ex)
            {
                if (!IsKeymapOverridesUpdateStale(token, gen, endpointGen))
                {
                    KeymapConfigError = ex.Message;
                }
                return null;
            }
        }
        finally
        {
            DisposeCtsIfOwned(ref _keymapOverridesUpdateCts, cts);
            UpdateKeymapSavingFlag();
        }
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
                DeletedFolders.Clear();
                DeletedTags.Clear();
                SearchHits.Clear();
                OnPropertyChanged(nameof(Items));
                OnPropertyChanged(nameof(DeletedFolders));
                OnPropertyChanged(nameof(DeletedTags));
                OnPropertyChanged(nameof(SearchHits));
                OutboxPendingCount = _bridge.OutboxPendingCount();
                LastError = null;
                return;
            }

            SyncVaultStateFromBridgeIfUnlocked();
            ReloadMetadataAndItems();
            ReloadCachedAiGlobalPolicyFromStorageRefresh();
            ReloadCachedKeymapConfigFromStorageRefresh();
            if (SelectedItemDetail is not null && !HasUnsavedChanges)
            {
                var refreshed = _bridge.GetItem(SelectedItemDetail.Item.Id);
                if (refreshed is not null && (refreshed.Item.DeletedAt is null || TrashOnlyFilter))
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
        _isRedactingForLock = true;
        try
        {
            _selectionGeneration++;
            _syncCoordinator?.CancelWatchLoop();
            CancelSearchInFlight();
            CancelGraphLoad(resetSnapshot: false);
            ResetAiStatusState();
            _syncEndpointGeneration++;
            ResetRemoteAiAndConfigInFlight(resetPolicyToDefault: true);
            IsWatching = false;
            IsSearching = false;
            SearchIsDegradedFallback = false;
            SearchUsedModeLabel = null;
            SearchNotice = null;

            _bridge.LockVault();
            if (!VaultConfigured || !PinConfigured)
            {
                var snapshot = _bridge.ColdStartSnapshot(1);
                VaultConfigured = snapshot.VaultConfigured;
                PinConfigured = snapshot.PinConfigured;
            }

            StripVaultNodesFromGraph();
            SelectedItemDetail = null;
            SelectedRevisions = [];
            DraftTitle = string.Empty;
            DraftContent = string.Empty;
            HasUnsavedChanges = false;
            ActiveConflict = null;
            Items.Clear();
            DeletedFolders.Clear();
            DeletedTags.Clear();
            SearchHits.Clear();
            OnPropertyChanged(nameof(Items));
            OnPropertyChanged(nameof(DeletedFolders));
            OnPropertyChanged(nameof(DeletedTags));
            OnPropertyChanged(nameof(SearchHits));

            VaultUnlocked = false;
            IsVaultLockedScreenActive = VaultConfigured || PinConfigured;
        }
        finally
        {
            _isRedactingForLock = false;
        }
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
                LoadCachedAiGlobalPolicySafe();
                LoadCachedKeymapConfigSafe();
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
        VaultConfigured = snapshot.VaultConfigured;
        VaultUnlocked = snapshot.VaultUnlocked;
        PinConfigured = snapshot.PinConfigured;
        IsVaultLockedScreenActive = snapshot.VaultConfigured && !snapshot.VaultUnlocked;
        OutboxPendingCount = snapshot.OutboxPending;
        LastSyncedSeq = snapshot.LastSyncedSeq;
        if (!IsVaultLockedScreenActive)
        {
            KeymapMode = _bridge.ResolveConfiguredKeymapMode(snapshot.KeymapMode);
            KeymapModeEntry = _bridge.GetCachedConfig(KeymapModeConfigKey);
            _ = ApplyKeymapOverridesEntry(ResolveKeymapOverridesEntryForApproval(), isLocalSave: false);
            KeymapConfigIsCachedFallback = false;
            LoadCachedAiGlobalPolicySafe();
            NotifyKeymapChanged();
        }
        else
        {
            KeymapMode = FfiKeymapMode.Default;
            KeymapModeEntry = null;
            KeymapOverridesEntry = null;
            KeymapOverridesJson = null;
            PendingRemoteKeymapOverrides = null;
            IsActiveKeymapOverridesLocallyApproved = false;
            KeymapConfigIsCachedFallback = false;
            AiGlobalPolicy = DefaultAiGlobalPolicy;
        }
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

    private void SyncVaultStateFromBridgeIfUnlocked()
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return;
        }

        if (_bridge.IsVaultUnlocked())
        {
            VaultConfigured = true;
            VaultUnlocked = true;
        }
        else if (VaultUnlocked)
        {
            VaultUnlocked = false;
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
        _itemsReplacementDepth++;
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
        finally
        {
            _itemsReplacementDepth--;
        }
        FilterUpdated?.Invoke();
    }

    private void ReloadFilteredItems()
    {
        if (IsVaultLockedScreenActive)
        {
            Items.Clear();
            DeletedFolders.Clear();
            DeletedTags.Clear();
            OnPropertyChanged(nameof(Items));
            OnPropertyChanged(nameof(DeletedFolders));
            OnPropertyChanged(nameof(DeletedTags));
            return;
        }

        if (TrashOnlyFilter)
        {
            var trashed = _bridge.ListTrashedItems(
                maxResults: DefaultDisplayLimit,
                pageSize: DefaultDisplayLimit);
            if (SelectedKindFilter is { } trashKind)
            {
                trashed = trashed.Where(i => i.Kind == trashKind).ToList();
            }
            ReplaceCollection(Items, trashed);
            ReplaceCollection(
                DeletedFolders,
                _bridge.ListFolders(parentId: null, includeDeleted: true)
                    .Where(f => f.DeletedAt is not null)
                    .ToList());
            ReplaceCollection(
                DeletedTags,
                _bridge.ListTags(query: null, includeDeleted: true)
                    .Where(t => t.DeletedAt is not null)
                    .ToList());
            OnPropertyChanged(nameof(Items));
            OnPropertyChanged(nameof(DeletedFolders));
            OnPropertyChanged(nameof(DeletedTags));
            return;
        }

        DeletedFolders.Clear();
        DeletedTags.Clear();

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
        var trimmed = SearchQuery.Trim();
        if (string.IsNullOrEmpty(trimmed) || IsVaultLockedScreenActive)
        {
            CancelSearchInFlight();
            IsSearching = false;
            SearchIsDegradedFallback = false;
            SearchUsedModeLabel = null;
            SearchNotice = null;
            ReplaceCollection(SearchHits, []);
            OnPropertyChanged(nameof(SearchHits));
            return;
        }

        if (_searchMode == WorkspaceSearchMode.Local)
        {
            CancelSearchInFlight();
            IsSearching = false;
            var localHits = _bridge.Search(trimmed, SelectedKindFilter, SelectedFolderId, 100, 0)
                .Select(WorkspaceSearchHit.FromLocal)
                .ToList();
            SearchIsDegradedFallback = false;
            SearchUsedModeLabel = "local_fts";
            SearchNotice = null;
            ReplaceCollection(SearchHits, localHits);
            OnPropertyChanged(nameof(SearchHits));
            return;
        }

        _ = PerformSearchCoreAsync(SearchQuery, _searchMode, clearLastError: false, CancellationToken.None);
    }

    private void ClearSearchState()
    {
        CancelSearchInFlight();
        IsSearching = false;
        SearchIsDegradedFallback = false;
        SearchUsedModeLabel = null;
        SearchNotice = null;
        if (!string.IsNullOrEmpty(_searchQuery))
        {
            _searchQuery = string.Empty;
            OnPropertyChanged(nameof(SearchQuery));
        }
        ReplaceCollection(SearchHits, []);
        OnPropertyChanged(nameof(SearchHits));
    }

    private void CancelSearchInFlight()
    {
        CancelAndDisposeCts(ref _searchCts);
        _searchGeneration++;
    }

    private void ApplyLocalSearchFallback(
        string trimmedQuery,
        FfiItemKind? kind,
        string? folderId,
        string notice,
        ulong generation,
        bool clearLastError = true)
    {
        try
        {
            var localHits = _bridge.Search(trimmedQuery, kind, folderId, 100, 0)
                .Select(WorkspaceSearchHit.FromLocal)
                .ToList();
            if (_searchGeneration != generation || _disposed || IsVaultLockedScreenActive)
            {
                if (_searchGeneration == generation)
                {
                    IsSearching = false;
                }
                return;
            }
            ReplaceCollection(SearchHits, localHits);
            SearchIsDegradedFallback = true;
            SearchUsedModeLabel = "local_fts";
            SearchNotice = notice;
            IsSearching = false;
            if (clearLastError)
            {
                LastError = null;
            }
            OnPropertyChanged(nameof(SearchHits));
        }
        catch (Exception ex)
        {
            if (_searchGeneration == generation)
            {
                IsSearching = false;
                LastError = ex.Message;
            }
        }
    }

    private async Task LoadLocalGraphFallbackAsync(
        string? folderId,
        string notice,
        ulong generation,
        CancellationToken cancellationToken)
    {
        try
        {
            var local = await _localGraphExecutor(folderId, false, cancellationToken);
            cancellationToken.ThrowIfCancellationRequested();
            if (_graphGeneration != generation || _disposed || IsVaultLockedScreenActive)
            {
                if (_graphGeneration == generation)
                {
                    IsLoadingGraph = false;
                }
                return;
            }

            var stillUnlocked = VaultUnlocked && _bridge.IsVaultUnlocked();
            GraphSnapshot = stillUnlocked ? local : StripVaultNodes(local);
            GraphIsRemote = false;
            GraphIncludesVault = false;
            GraphNotice = notice;
            IsLoadingGraph = false;
        }
        catch (OperationCanceledException)
        {
            if (_graphGeneration == generation)
            {
                IsLoadingGraph = false;
            }
        }
        catch (Exception ex)
        {
            if (cancellationToken.IsCancellationRequested || _graphGeneration != generation || _disposed || IsVaultLockedScreenActive)
            {
                if (_graphGeneration == generation)
                {
                    IsLoadingGraph = false;
                }
                return;
            }
            GraphError = ex.Message;
            IsLoadingGraph = false;
        }
    }

    private FfiGraphSnapshot StripVaultNodes(FfiGraphSnapshot snapshot)
    {
        var allowedNodes = snapshot.Nodes
            .Where(node => !node.FromVault && !IsItemIdVaultIsolated(node.Id) && !_bridge.IsVaultFolder(node.FolderId))
            .ToList();
        var allowedIds = allowedNodes.Select(n => n.Id).ToHashSet(StringComparer.Ordinal);
        var allowedEdges = snapshot.Edges
            .Where(edge => allowedIds.Contains(edge.Source) && allowedIds.Contains(edge.Target))
            .ToList();
        return new FfiGraphSnapshot(allowedNodes, allowedEdges);
    }

    private void StripVaultNodesFromGraph()
    {
        GraphIncludesVault = false;
        GraphSnapshot = StripVaultNodes(GraphSnapshot);
    }

    private void ResetAiStatusState()
    {
        CancelAndDisposeCts(ref _aiStatusCts);
        CancelAndDisposeCts(ref _aiReindexCts);
        _aiStatusGeneration++;
        _aiReindexGeneration++;
        AiIndexStatus = null;
        IsLoadingAiStatus = false;
        IsReindexingAi = false;
        AiStatusMessage = null;
        AiStatusError = null;
    }

    private void ResetRemoteAiAndConfigInFlight(bool resetPolicyToDefault)
    {
        CancelAndDisposeCts(ref _aiPolicyRefreshCts);
        CancelAndDisposeCts(ref _aiPolicyUpdateCts);
        CancelAndDisposeCts(ref _keymapRefreshCts);
        CancelAndDisposeCts(ref _keymapModeUpdateCts);
        CancelAndDisposeCts(ref _keymapOverridesUpdateCts);
        CancelAndDisposeCts(ref _remoteConfigCts);
        _aiPolicyRefreshGeneration++;
        _aiPolicyUpdateGeneration++;
        _aiPolicyMutationEpoch++;
        _keymapRefreshGeneration++;
        _keymapModeUpdateGeneration++;
        _keymapOverridesUpdateGeneration++;
        _keymapMutationEpoch++;
        _remoteConfigGeneration++;
        IsLoadingAiGlobalPolicy = false;
        IsUpdatingAiGlobalPolicy = false;
        AiGlobalPolicyMessage = null;
        AiGlobalPolicyError = null;
        AiGlobalPolicyConflict = null;
        IsLoadingKeymapConfig = false;
        IsSavingKeymapConfig = false;
        KeymapConfigStatusMessage = null;
        KeymapConfigError = null;
        KeymapConfigConflict = null;
        ActiveConfigConflict = null;
        LastRemoteConfigEntry = null;
        ConfigMessage = null;
        ConfigError = null;
        if (resetPolicyToDefault)
        {
            AiGlobalPolicy = DefaultAiGlobalPolicy;
            KeymapMode = FfiKeymapMode.Default;
            KeymapOverridesJson = null;
            KeymapModeEntry = null;
            KeymapOverridesEntry = null;
            PendingRemoteKeymapOverrides = null;
            IsActiveKeymapOverridesLocallyApproved = false;
            KeymapConfigIsCachedFallback = false;
            NotifyKeymapChanged();
        }
    }

    private static bool IsKeymapConfigKey(string key) =>
        string.Equals(key, KeymapModeConfigKey, StringComparison.Ordinal)
        || string.Equals(key, TypicaWorkspaceBridge.KeymapModeConfigKey, StringComparison.Ordinal)
        || string.Equals(key, KeymapOverridesConfigKey, StringComparison.Ordinal);

    private void NotifyKeymapChanged()
    {
        KeymapChanged?.Invoke(KeymapMode, KeymapOverridesJson);
    }

    private void UpdateKeymapSavingFlag()
    {
        IsSavingKeymapConfig = _keymapModeUpdateCts is not null || _keymapOverridesUpdateCts is not null;
    }

    private void SyncKeymapFromLocalCache(FfiKeymapMode fallbackMode, bool isCachedFallback)
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return;
        }
        KeymapMode = _bridge.ResolveConfiguredKeymapMode(fallbackMode);
        KeymapModeEntry = _bridge.GetCachedConfig(KeymapModeConfigKey);
        _ = ApplyKeymapOverridesEntry(ResolveKeymapOverridesEntryForApproval(), isLocalSave: false);
        KeymapConfigIsCachedFallback = isCachedFallback && (KeymapModeEntry is not null || KeymapOverridesEntry is not null);
    }

    private void LoadCachedKeymapConfigSafe()
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return;
        }
        try
        {
            SyncKeymapFromLocalCache(KeymapMode, isCachedFallback: false);
            NotifyKeymapChanged();
        }
        catch
        {
        }
    }

    private void ReloadCachedKeymapConfigFromStorageRefresh()
    {
        if (_disposed || IsVaultLockedScreenActive || IsSavingKeymapConfig)
        {
            return;
        }
        try
        {
            var previousMode = _keymapMode;
            var previousOverrides = _keymapOverridesJson;
            var previousModeEntry = _keymapModeEntry;
            var previousOverridesEntry = _keymapOverridesEntry;
            var previousPending = _pendingRemoteKeymapOverrides;
            var previousApproved = _isActiveKeymapOverridesLocallyApproved;

            var nextMode = _bridge.ResolveConfiguredKeymapMode(previousMode);
            var nextModeEntry = _bridge.GetCachedConfig(KeymapModeConfigKey);
            var nextOverridesEntry = ResolveKeymapOverridesEntryForApproval();
            var evaluated = EvaluateKeymapOverridesEntry(nextOverridesEntry, isLocalSave: false);

            if (nextMode != previousMode
                || !string.Equals(evaluated.ActiveOverridesJson, previousOverrides, StringComparison.Ordinal)
                || !Equals(nextModeEntry, previousModeEntry)
                || !Equals(nextOverridesEntry, previousOverridesEntry)
                || !PendingRemoteEquals(evaluated.PendingRemote, previousPending)
                || evaluated.IsLocallyApproved != previousApproved)
            {
                _keymapMutationEpoch++;
                KeymapMode = nextMode;
                KeymapModeEntry = nextModeEntry;
                KeymapOverridesEntry = nextOverridesEntry;
                KeymapOverridesJson = evaluated.ActiveOverridesJson;
                PendingRemoteKeymapOverrides = evaluated.PendingRemote;
                IsActiveKeymapOverridesLocallyApproved = evaluated.IsLocallyApproved;
                KeymapConfigIsCachedFallback = false;
                KeymapConfigConflict = null;
                KeymapConfigError = null;
                KeymapConfigStatusMessage = evaluated.PendingRemote is { } pending
                    ? $"Remote keymap.overrides (rev {pending.Revision}) requires local approval."
                    : "Synced keymap config.";
                NotifyKeymapChanged();
            }
        }
        catch
        {
        }
    }

    private readonly record struct EvaluatedKeymapOverrides(
        string? ActiveOverridesJson,
        bool IsLocallyApproved,
        PendingRemoteKeymapOverrides? PendingRemote
    );

    private static bool PendingRemoteEquals(
        PendingRemoteKeymapOverrides? left,
        PendingRemoteKeymapOverrides? right)
    {
        if (ReferenceEquals(left, right))
        {
            return true;
        }
        if (left is null || right is null)
        {
            return false;
        }
        return left.Revision == right.Revision
            && string.Equals(left.PayloadDigest, right.PayloadDigest, StringComparison.Ordinal)
            && string.Equals(left.ValueJson, right.ValueJson, StringComparison.Ordinal);
    }

    private ulong SafeOutboxPendingCount()
    {
        try
        {
            return _bridge.OutboxPendingCount();
        }
        catch
        {
            return 1;
        }
    }

    private FfiConfigEntry? ResolveKeymapOverridesEntryForApproval()
    {
        var cached = _bridge.GetCachedConfig(KeymapOverridesConfigKey);
        if (cached is not null)
        {
            return cached;
        }
        var raw = _bridge.GetConfig(KeymapOverridesConfigKey)?.Trim();
        if (string.IsNullOrEmpty(raw) || string.Equals(raw, "null", StringComparison.Ordinal))
        {
            return null;
        }
        return new FfiConfigEntry(KeymapOverridesConfigKey, raw, 0, 0);
    }

    private static bool DoesReturnedKeymapOverridesMatchSubmitted(
        string submittedJson,
        string returnedValueJson)
    {
        var submittedTrimmed = submittedJson?.Trim() ?? string.Empty;
        var returnedTrimmed = returnedValueJson?.Trim() ?? string.Empty;
        if (string.IsNullOrEmpty(submittedTrimmed)
            || string.Equals(submittedTrimmed, "null", StringComparison.Ordinal)
            || string.IsNullOrEmpty(returnedTrimmed)
            || string.Equals(returnedTrimmed, "null", StringComparison.Ordinal))
        {
            return false;
        }

        try
        {
            TypicaWorkspaceBridge.ValidateKeymapOverridesJson(submittedTrimmed);
            TypicaWorkspaceBridge.ValidateKeymapOverridesJson(returnedTrimmed);
        }
        catch
        {
            return false;
        }

        return string.Equals(
            FileKeymapApprovalStore.ComputeCanonicalPayloadDigest(returnedTrimmed),
            FileKeymapApprovalStore.ComputeCanonicalPayloadDigest(submittedTrimmed),
            StringComparison.Ordinal);
    }

    private EvaluatedKeymapOverrides ApplyKeymapOverridesEntry(FfiConfigEntry? entry, bool isLocalSave)
    {
        var evaluated = EvaluateKeymapOverridesEntry(entry, isLocalSave);
        KeymapOverridesEntry = entry;
        KeymapOverridesJson = evaluated.ActiveOverridesJson;
        PendingRemoteKeymapOverrides = evaluated.PendingRemote;
        IsActiveKeymapOverridesLocallyApproved = evaluated.IsLocallyApproved;
        return evaluated;
    }

    private EvaluatedKeymapOverrides EvaluateKeymapOverridesEntry(FfiConfigEntry? entry, bool isLocalSave)
    {
        lock (_keymapApprovalLock)
        {
            var state = _keymapApprovalStore.Load();
            if (entry is null)
            {
                _keymapApprovalStore.Save(state with
                {
                    ApprovedOverridesJson = null,
                    ActiveOverridesLocallyApproved = false,
                    PendingLocalSavePayloadDigest = null
                });
                return new EvaluatedKeymapOverrides(null, false, null);
            }

            var trimmed = entry.ValueJson.Trim();
            if (string.IsNullOrEmpty(trimmed) || string.Equals(trimmed, "null", StringComparison.Ordinal))
            {
                _keymapApprovalStore.Save(state with
                {
                    ApprovedOverridesJson = null,
                    ActiveOverridesLocallyApproved = false,
                    PendingLocalSavePayloadDigest = null
                });
                return new EvaluatedKeymapOverrides(null, false, null);
            }

            try
            {
                TypicaWorkspaceBridge.ValidateKeymapOverridesJson(trimmed);
            }
            catch
            {
                return new EvaluatedKeymapOverrides(
                    state.ApprovedOverridesJson,
                    state.ActiveOverridesLocallyApproved,
                    null);
            }

            var digest = FileKeymapApprovalStore.ComputeCanonicalPayloadDigest(trimmed);
            var record = new KeymapApprovalRecord(entry.Revision, digest);

            if (isLocalSave)
            {
                var syncConfigured = IsSyncConfigured || _syncCoordinator?.CurrentConfiguration is not null;
                var pendingDigest = !syncConfigured || SafeOutboxPendingCount() > 0 ? digest : null;
                _keymapApprovalStore.Save(state with
                {
                    Approved = record,
                    Rejected = null,
                    ApprovedOverridesJson = trimmed,
                    ActiveOverridesLocallyApproved = true,
                    PendingLocalSavePayloadDigest = pendingDigest
                });
                return new EvaluatedKeymapOverrides(trimmed, true, null);
            }

            if (string.Equals(state.PendingLocalSavePayloadDigest, digest, StringComparison.Ordinal))
            {
                var nextPendingDigest = SafeOutboxPendingCount() == 0
                    ? null
                    : state.PendingLocalSavePayloadDigest;
                _keymapApprovalStore.Save(state with
                {
                    Approved = record,
                    Rejected = null,
                    ApprovedOverridesJson = trimmed,
                    ActiveOverridesLocallyApproved = true,
                    PendingLocalSavePayloadDigest = nextPendingDigest
                });
                return new EvaluatedKeymapOverrides(trimmed, true, null);
            }

            IReadOnlyList<string> sensitiveCommands;
            try
            {
                sensitiveCommands = TypicaWorkspaceBridge.ListSensitiveRemoteKeymapCommands(trimmed);
            }
            catch
            {
                sensitiveCommands = Array.Empty<string>();
            }

            bool isRemoteValidUnapproved;
            try
            {
                TypicaWorkspaceBridge.ValidateRemoteKeymapOverridesJson(trimmed, locallyApproved: false);
                isRemoteValidUnapproved = true;
            }
            catch
            {
                isRemoteValidUnapproved = false;
            }

            if (isRemoteValidUnapproved && sensitiveCommands.Count == 0)
            {
                _keymapApprovalStore.Save(state with
                {
                    ApprovedOverridesJson = trimmed,
                    ActiveOverridesLocallyApproved = false,
                    PendingLocalSavePayloadDigest = null
                });
                return new EvaluatedKeymapOverrides(trimmed, false, null);
            }

            if (state.Approved == record)
            {
                try
                {
                    TypicaWorkspaceBridge.ValidateRemoteKeymapOverridesJson(trimmed, locallyApproved: true);
                    _keymapApprovalStore.Save(state with
                    {
                        ApprovedOverridesJson = trimmed,
                        ActiveOverridesLocallyApproved = true
                    });
                    return new EvaluatedKeymapOverrides(trimmed, true, null);
                }
                catch
                {
                    return new EvaluatedKeymapOverrides(
                        state.ApprovedOverridesJson,
                        state.ActiveOverridesLocallyApproved,
                        null);
                }
            }

            if (state.Rejected == record)
            {
                return new EvaluatedKeymapOverrides(
                    state.ApprovedOverridesJson,
                    state.ActiveOverridesLocallyApproved,
                    null);
            }

            return new EvaluatedKeymapOverrides(
                state.ApprovedOverridesJson,
                state.ActiveOverridesLocallyApproved,
                new PendingRemoteKeymapOverrides(
                    trimmed,
                    entry.Revision,
                    entry.UpdatedAt,
                    digest,
                    sensitiveCommands));
        }
    }

    private bool IsKeymapRefreshStale(
        CancellationToken token,
        ulong gen,
        ulong endpointGen,
        ulong modeUpdateGenAtStart,
        ulong overridesUpdateGenAtStart,
        ulong mutationEpochAtStart)
    {
        return token.IsCancellationRequested
            || _keymapRefreshGeneration != gen
            || _syncEndpointGeneration != endpointGen
            || _keymapModeUpdateGeneration != modeUpdateGenAtStart
            || _keymapOverridesUpdateGeneration != overridesUpdateGenAtStart
            || _keymapMutationEpoch != mutationEpochAtStart
            || _disposed
            || IsVaultLockedScreenActive;
    }

    private bool IsKeymapModeUpdateStale(CancellationToken token, ulong gen, ulong endpointGen)
    {
        return token.IsCancellationRequested
            || _keymapModeUpdateGeneration != gen
            || _syncEndpointGeneration != endpointGen
            || _disposed
            || IsVaultLockedScreenActive;
    }

    private bool IsKeymapOverridesUpdateStale(CancellationToken token, ulong gen, ulong endpointGen)
    {
        return token.IsCancellationRequested
            || _keymapOverridesUpdateGeneration != gen
            || _syncEndpointGeneration != endpointGen
            || _disposed
            || IsVaultLockedScreenActive;
    }

    private FfiKeymapMode? TrySaveLocalKeymapModeFallback(
        FfiKeymapMode mode,
        string encodedJson,
        ulong? baseRevision,
        string message)
    {
        try
        {
            _ = _bridge.SetConfig(KeymapModeConfigKey, encodedJson, baseRevision);
            KeymapModeEntry = _bridge.GetCachedConfig(KeymapModeConfigKey);
            KeymapMode = mode;
            KeymapConfigIsCachedFallback = true;
            KeymapConfigConflict = null;
            ActiveConfigConflict = null;
            KeymapConfigError = null;
            KeymapConfigStatusMessage = message;
            OutboxPendingCount = _bridge.OutboxPendingCount();
            NotifyKeymapChanged();
            return mode;
        }
        catch (FfiException.Conflict ex)
        {
            var cached = _bridge.GetCachedConfig(KeymapModeConfigKey);
            SyncKeymapFromLocalCache(KeymapMode, isCachedFallback: true);
            var conflict = new ConfigConflictNotice(
                Key: KeymapModeConfigKey,
                LocalBaseRevision: baseRevision,
                ServerRevision: cached?.Revision,
                Message: ex.Message,
                DetectedAt: DateTimeOffset.UtcNow);
            KeymapConfigConflict = conflict;
            ActiveConfigConflict = conflict;
            KeymapConfigError = ex.Message;
            NotifyKeymapChanged();
            return null;
        }
        catch (Exception ex)
        {
            KeymapConfigError = ex.Message;
            return null;
        }
    }

    private FfiConfigEntry? TrySaveLocalKeymapOverridesFallback(
        string candidateJson,
        ulong? baseRevision,
        string message)
    {
        try
        {
            _ = _bridge.SetConfig(KeymapOverridesConfigKey, candidateJson, baseRevision);
            var cached = _bridge.GetCachedConfig(KeymapOverridesConfigKey)
                ?? new FfiConfigEntry(
                    KeymapOverridesConfigKey,
                    candidateJson,
                    (KeymapOverridesEntry?.Revision ?? 0) + 1,
                    DateTimeOffset.UtcNow.ToUnixTimeMilliseconds());
            _ = ApplyKeymapOverridesEntry(cached, isLocalSave: true);
            KeymapConfigIsCachedFallback = true;
            KeymapConfigConflict = null;
            ActiveConfigConflict = null;
            KeymapConfigError = null;
            KeymapConfigStatusMessage = message;
            OutboxPendingCount = _bridge.OutboxPendingCount();
            NotifyKeymapChanged();
            return cached;
        }
        catch (FfiException.Conflict ex)
        {
            var cached = _bridge.GetCachedConfig(KeymapOverridesConfigKey);
            SyncKeymapFromLocalCache(KeymapMode, isCachedFallback: true);
            var conflict = new ConfigConflictNotice(
                Key: KeymapOverridesConfigKey,
                LocalBaseRevision: baseRevision,
                ServerRevision: cached?.Revision,
                Message: ex.Message,
                DetectedAt: DateTimeOffset.UtcNow);
            KeymapConfigConflict = conflict;
            ActiveConfigConflict = conflict;
            KeymapConfigError = ex.Message;
            NotifyKeymapChanged();
            return null;
        }
        catch (Exception ex)
        {
            KeymapConfigError = ex.Message;
            return null;
        }
    }

    private void LoadCachedAiGlobalPolicySafe()
    {
        if (_disposed || IsVaultLockedScreenActive)
        {
            return;
        }
        try
        {
            AiGlobalPolicy = _bridge.GetCachedAiGlobalEnabled();
        }
        catch
        {
        }
    }

    private void ReloadCachedAiGlobalPolicyFromStorageRefresh()
    {
        if (_disposed || IsVaultLockedScreenActive || IsUpdatingAiGlobalPolicy)
        {
            return;
        }
        try
        {
            var previous = _aiGlobalPolicy;
            var cached = _bridge.GetCachedAiGlobalEnabled();
            if (!Equals(previous, cached))
            {
                _aiPolicyMutationEpoch++;
                AiGlobalPolicy = cached;
                AiGlobalPolicyConflict = null;
                AiGlobalPolicyError = null;
                AiGlobalPolicyMessage = cached.Configured && cached.Revision is { } rev
                    ? $"Synced policy (rev {rev})."
                    : null;
            }
        }
        catch
        {
        }
    }

    private bool IsAiPolicyRefreshStale(
        CancellationToken token,
        ulong gen,
        ulong endpointGen,
        ulong updateGenAtStart,
        ulong mutationEpochAtStart)
    {
        return token.IsCancellationRequested
            || _aiPolicyRefreshGeneration != gen
            || _syncEndpointGeneration != endpointGen
            || _aiPolicyUpdateGeneration != updateGenAtStart
            || _aiPolicyMutationEpoch != mutationEpochAtStart
            || _disposed
            || IsVaultLockedScreenActive;
    }

    private bool IsAiPolicyUpdateStale(CancellationToken token, ulong gen, ulong endpointGen)
    {
        return token.IsCancellationRequested
            || _aiPolicyUpdateGeneration != gen
            || _syncEndpointGeneration != endpointGen
            || _disposed
            || IsVaultLockedScreenActive;
    }

    private bool IsConfigOpStale(CancellationToken token, ulong gen, ulong endpointGen)
    {
        return token.IsCancellationRequested
            || _remoteConfigGeneration != gen
            || _syncEndpointGeneration != endpointGen
            || _disposed
            || IsVaultLockedScreenActive;
    }

    private FfiAiGlobalPolicy? TrySaveLocalAiPolicyFallback(bool enabled, ulong? baseRevision, string message)
    {
        try
        {
            var localPolicy = _bridge.SetLocalAiGlobalEnabled(enabled, baseRevision);
            AiGlobalPolicy = localPolicy;
            AiGlobalPolicyConflict = null;
            ActiveConfigConflict = null;
            AiGlobalPolicyError = null;
            AiGlobalPolicyMessage = message;
            OutboxPendingCount = _bridge.OutboxPendingCount();
            return localPolicy;
        }
        catch (FfiException.Conflict ex)
        {
            var cached = _bridge.GetCachedAiGlobalEnabled();
            AiGlobalPolicy = cached;
            var conflict = new ConfigConflictNotice(
                Key: AiGlobalEnabledConfigKey,
                LocalBaseRevision: baseRevision,
                ServerRevision: cached.Revision,
                Message: ex.Message,
                DetectedAt: DateTimeOffset.UtcNow);
            AiGlobalPolicyConflict = conflict;
            ActiveConfigConflict = conflict;
            AiGlobalPolicyError = ex.Message;
            return null;
        }
        catch (Exception ex)
        {
            AiGlobalPolicyError = ex.Message;
            return null;
        }
    }

    private FfiConfigEntry? TrySaveLocalConfigFallback(
        string trimmedKey,
        string valueJson,
        ulong? baseRevision,
        string message)
    {
        try
        {
            _ = _bridge.SetConfig(trimmedKey, valueJson, baseRevision);
            var cached = _bridge.GetCachedConfig(trimmedKey);
            LastRemoteConfigEntry = cached;
            ActiveConfigConflict = null;
            ConfigError = null;
            ConfigMessage = message;
            OutboxPendingCount = _bridge.OutboxPendingCount();
            if (string.Equals(trimmedKey, AiGlobalEnabledConfigKey, StringComparison.Ordinal))
            {
                _aiPolicyMutationEpoch++;
                AiGlobalPolicyConflict = null;
                AiGlobalPolicyError = null;
                AiGlobalPolicyMessage = message;
                LoadCachedAiGlobalPolicySafe();
            }
            if (IsKeymapConfigKey(trimmedKey))
            {
                _keymapMutationEpoch++;
                KeymapConfigConflict = null;
                KeymapConfigError = null;
                KeymapConfigStatusMessage = message;
                if (string.Equals(trimmedKey, KeymapOverridesConfigKey, StringComparison.Ordinal))
                {
                    KeymapMode = _bridge.ResolveConfiguredKeymapMode(KeymapMode);
                    KeymapModeEntry = _bridge.GetCachedConfig(KeymapModeConfigKey);
                    var isValid = false;
                    if (cached is not null)
                    {
                        try
                        {
                            TypicaWorkspaceBridge.ValidateKeymapOverridesJson(cached.ValueJson.Trim());
                            isValid = true;
                        }
                        catch
                        {
                        }
                    }
                    _ = ApplyKeymapOverridesEntry(cached, isLocalSave: isValid);
                    KeymapConfigIsCachedFallback = true;
                }
                else
                {
                    SyncKeymapFromLocalCache(KeymapMode, isCachedFallback: true);
                }
                NotifyKeymapChanged();
            }
            return cached;
        }
        catch (FfiException.Conflict ex)
        {
            var cached = _bridge.GetCachedConfig(trimmedKey);
            var conflict = new ConfigConflictNotice(
                Key: trimmedKey,
                LocalBaseRevision: baseRevision,
                ServerRevision: cached?.Revision,
                Message: ex.Message,
                DetectedAt: DateTimeOffset.UtcNow);
            ActiveConfigConflict = conflict;
            ConfigError = ex.Message;
            if (string.Equals(trimmedKey, AiGlobalEnabledConfigKey, StringComparison.Ordinal))
            {
                _aiPolicyMutationEpoch++;
                AiGlobalPolicyConflict = conflict;
                AiGlobalPolicyError = ex.Message;
                LoadCachedAiGlobalPolicySafe();
            }
            if (IsKeymapConfigKey(trimmedKey))
            {
                _keymapMutationEpoch++;
                KeymapConfigConflict = conflict;
                KeymapConfigError = ex.Message;
                SyncKeymapFromLocalCache(KeymapMode, isCachedFallback: true);
                NotifyKeymapChanged();
            }
            return null;
        }
        catch (Exception ex)
        {
            ConfigError = ex.Message;
            return null;
        }
    }

    private void ApplySelectedDetail(FfiItemDetail? detail, bool forceResetDraft)
    {
        var previousId = _selectedItemDetail?.Item.Id;
        var nextId = detail?.Item.Id;
        if (!string.Equals(previousId, nextId, StringComparison.Ordinal))
        {
            _selectionGeneration++;
            ResetAiStatusState();
        }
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

    private static void CancelAndDisposeCts(ref CancellationTokenSource? slot)
    {
        var existing = Interlocked.Exchange(ref slot, null);
        if (existing is null)
        {
            return;
        }
        try
        {
            existing.Cancel();
        }
        catch (ObjectDisposedException)
        {
        }
        try
        {
            existing.Dispose();
        }
        catch (ObjectDisposedException)
        {
        }
    }

    private static void DisposeCtsIfOwned(ref CancellationTokenSource? slot, CancellationTokenSource owned)
    {
        if (ReferenceEquals(Interlocked.CompareExchange(ref slot, null, owned), owned))
        {
            try
            {
                owned.Dispose();
            }
            catch (ObjectDisposedException)
            {
            }
        }
    }

    private void ReplaceCollection<T>(ObservableCollection<T> target, IReadOnlyList<T> next)
    {
        var isItems = ReferenceEquals(target, Items);
        if (isItems)
        {
            _itemsReplacementDepth++;
        }
        try
        {
            target.Clear();
            foreach (var item in next)
            {
                target.Add(item);
            }
        }
        finally
        {
            if (isItems)
            {
                _itemsReplacementDepth--;
                if (_itemsReplacementDepth == 0)
                {
                    ItemsReplaced?.Invoke();
                }
            }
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
        CancelSearchInFlight();
        CancelGraphLoad(resetSnapshot: false);
        ResetAiStatusState();
        ResetRemoteAiAndConfigInFlight(resetPolicyToDefault: false);
        _selectionGeneration++;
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
        CancelSearchInFlight();
        CancelGraphLoad(resetSnapshot: false);
        ResetAiStatusState();
        ResetRemoteAiAndConfigInFlight(resetPolicyToDefault: false);
        if (_syncCoordinator is not null)
        {
            await _syncCoordinator.StopWatchLoopAsync().ConfigureAwait(false);
            AttachSyncCoordinator(null);
        }
        IsWatching = false;
    }
}

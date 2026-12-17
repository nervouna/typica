using System.ComponentModel;
using System.Runtime.CompilerServices;
using Typica.Core.Ffi;
using Typica.Core.Security;

namespace Typica.Core.Share;

public interface IShareClipboardWriter
{
    void CopyText(string value);
}

public sealed class InMemoryShareClipboardWriter : IShareClipboardWriter
{
    public string? LastCopiedText { get; private set; }

    public void CopyText(string value)
    {
        LastCopiedText = value ?? string.Empty;
    }
}

public sealed record ShareAuthSession(string EndpointUrl, string BearerToken);

public interface IShareSessionProvider
{
    bool IsAppLocked { get; }
    bool IsSignedIn { get; }
    ShareAuthSession? GetActiveSession();
    event EventHandler? SessionChanged;
}

public sealed class SecurityCoordinatorShareSessionProvider : IShareSessionProvider, IDisposable
{
    private readonly WorkspaceSecurityCoordinator _coordinator;
    private bool _disposed;

    public SecurityCoordinatorShareSessionProvider(WorkspaceSecurityCoordinator coordinator)
    {
        _coordinator = coordinator ?? throw new ArgumentNullException(nameof(coordinator));
        _coordinator.PropertyChanged += OnCoordinatorPropertyChanged;
    }

    public bool IsAppLocked => _coordinator.IsAppLocked;

    public bool IsSignedIn => _coordinator.IsSignedIn;

    public event EventHandler? SessionChanged;

    public ShareAuthSession? GetActiveSession()
    {
        if (_coordinator.IsAppLocked || !_coordinator.IsSignedIn)
        {
            return null;
        }
        var endpoint = _coordinator.EndpointUrl;
        var token = _coordinator.ActiveBearerToken;
        if (string.IsNullOrWhiteSpace(endpoint) || string.IsNullOrWhiteSpace(token))
        {
            return null;
        }
        return new ShareAuthSession(endpoint, token);
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }
        _disposed = true;
        _coordinator.PropertyChanged -= OnCoordinatorPropertyChanged;
    }

    private void OnCoordinatorPropertyChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName is nameof(WorkspaceSecurityCoordinator.IsSignedIn)
            or nameof(WorkspaceSecurityCoordinator.EndpointUrl)
            or nameof(WorkspaceSecurityCoordinator.ActiveBearerToken)
            or nameof(WorkspaceSecurityCoordinator.IsAppLocked)
            or nameof(WorkspaceSecurityCoordinator.Tokens))
        {
            SessionChanged?.Invoke(this, EventArgs.Empty);
        }
    }
}

public sealed class PublicShareController : INotifyPropertyChanged, IDisposable
{
    private readonly PublicShareApiClient _apiClient;
    private readonly IShareSessionProvider _sessionProvider;
    private readonly IShareClipboardWriter? _clipboardWriter;
    private readonly WorkspaceStore? _workspaceStore;
    private readonly TypicaWorkspaceBridge? _bridge;
    private readonly ShareBackgroundUploader? _blobUploader;
    private readonly Action<Action>? _uiDispatcher;
    private readonly object _stateGate = new();

    private string? _activeItemId;
    private string? _activeEndpoint;
    private bool _isVaultBlocked;
    private IReadOnlyList<PublicShareRecord> _activeShares = [];
    private bool _isLoading;
    private bool _isSubmitting;
    private readonly HashSet<string> _revokingSlugs = new(StringComparer.Ordinal);
    private string _customSlug = string.Empty;
    private string _password = string.Empty;
    private ShareExpiryPreset _expiryPreset = ShareExpiryPreset.Never;
    private bool _allowDownload = true;
    private string? _statusMessage;
    private string? _errorMessage;
    private string? _lastCopiedShareUrl;

    private ulong _sessionEpoch;
    private string? _lastObservedEndpoint;
    private string? _lastObservedToken;
    private ulong _itemEpoch;
    private ulong _loadGeneration;
    private ulong _submitGeneration;
    private readonly Dictionary<string, ulong> _revokeGenerationsBySlug = new(StringComparer.Ordinal);
    private bool _disposed;

    public PublicShareController(
        PublicShareApiClient apiClient,
        IShareSessionProvider sessionProvider,
        IShareClipboardWriter? clipboardWriter = null,
        WorkspaceStore? workspaceStore = null,
        TypicaWorkspaceBridge? bridge = null,
        ShareBackgroundUploader? blobUploader = null,
        Action<Action>? uiDispatcher = null)
    {
        _apiClient = apiClient ?? throw new ArgumentNullException(nameof(apiClient));
        _sessionProvider = sessionProvider ?? throw new ArgumentNullException(nameof(sessionProvider));
        _clipboardWriter = clipboardWriter;
        _workspaceStore = workspaceStore;
        _bridge = bridge;
        _blobUploader = blobUploader;
        _uiDispatcher = uiDispatcher;

        var initialSession = _sessionProvider.GetActiveSession();
        _lastObservedEndpoint = NormalizeOrRaw(initialSession?.EndpointUrl);
        _lastObservedToken = _sessionProvider.IsSignedIn ? initialSession?.BearerToken : null;
        _sessionProvider.SessionChanged += OnSessionChanged;
    }

    public event PropertyChangedEventHandler? PropertyChanged;

    public string? ActiveItemId
    {
        get { lock (_stateGate) { return _activeItemId; } }
    }

    public string? ActiveEndpoint
    {
        get { lock (_stateGate) { return _activeEndpoint; } }
    }

    public bool IsVaultBlocked
    {
        get { lock (_stateGate) { return _isVaultBlocked; } }
    }

    public bool IsSignedIn => !_sessionProvider.IsAppLocked && _sessionProvider.IsSignedIn;

    public IReadOnlyList<PublicShareRecord> ActiveShares
    {
        get { lock (_stateGate) { return _activeShares; } }
    }

    public bool IsLoading
    {
        get { lock (_stateGate) { return _isLoading; } }
    }

    public bool IsSubmitting
    {
        get { lock (_stateGate) { return _isSubmitting; } }
    }

    public IReadOnlySet<string> RevokingSlugs
    {
        get
        {
            lock (_stateGate)
            {
                return new HashSet<string>(_revokingSlugs, StringComparer.Ordinal);
            }
        }
    }

    public bool IsRevokingAny
    {
        get { lock (_stateGate) { return _revokingSlugs.Count > 0; } }
    }

    public bool IsRevokingSlug(string? slug)
    {
        if (string.IsNullOrWhiteSpace(slug))
        {
            return false;
        }
        lock (_stateGate)
        {
            return _revokingSlugs.Contains(slug.Trim());
        }
    }

    public string CustomSlug
    {
        get { lock (_stateGate) { return _customSlug; } }
        set
        {
            var next = value ?? string.Empty;
            var changed = false;
            lock (_stateGate)
            {
                if (!string.Equals(_customSlug, next, StringComparison.Ordinal))
                {
                    _customSlug = next;
                    changed = true;
                }
            }
            if (changed)
            {
                NotifyProperties(nameof(CustomSlug));
            }
        }
    }

    public string Password
    {
        get { lock (_stateGate) { return _password; } }
        set
        {
            var next = value ?? string.Empty;
            var changed = false;
            lock (_stateGate)
            {
                if (!string.Equals(_password, next, StringComparison.Ordinal))
                {
                    _password = next;
                    changed = true;
                }
            }
            if (changed)
            {
                NotifyProperties(nameof(Password));
            }
        }
    }

    public ShareExpiryPreset ExpiryPreset
    {
        get { lock (_stateGate) { return _expiryPreset; } }
        set
        {
            var changed = false;
            lock (_stateGate)
            {
                if (_expiryPreset != value)
                {
                    _expiryPreset = value;
                    changed = true;
                }
            }
            if (changed)
            {
                NotifyProperties(nameof(ExpiryPreset));
            }
        }
    }

    public bool AllowDownload
    {
        get { lock (_stateGate) { return _allowDownload; } }
        set
        {
            var changed = false;
            lock (_stateGate)
            {
                if (_allowDownload != value)
                {
                    _allowDownload = value;
                    changed = true;
                }
            }
            if (changed)
            {
                NotifyProperties(nameof(AllowDownload));
            }
        }
    }

    public string? StatusMessage
    {
        get { lock (_stateGate) { return _statusMessage; } }
    }

    public string? ErrorMessage
    {
        get { lock (_stateGate) { return _errorMessage; } }
    }

    public string? LastCopiedShareUrl
    {
        get { lock (_stateGate) { return _lastCopiedShareUrl; } }
    }

    public void ResetForItemChange()
    {
        lock (_stateGate)
        {
            ResetItemStateLocked(clearItemId: true, preserveDraftInputs: false);
        }
        NotifyAllProperties();
    }

    public void ResetForSessionChange()
    {
        lock (_stateGate)
        {
            ResetSessionStateLocked();
        }
        NotifyAllProperties();
    }

    public async Task LoadSharesAsync(
        FfiItem item,
        FfiFolder? folder = null,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(item);

        ulong capturedSessionEpoch;
        string capturedEndpoint;
        string capturedToken;
        ulong capturedItemEpoch;
        ulong capturedLoadGen;
        var resolvedFolder = ResolveFolder(item, folder);

        lock (_stateGate)
        {
            SyncSessionStateLocked();
            PrepareActiveItemContextLocked(item.Id, preserveDraftInputs: false);
            _loadGeneration++;
            _errorMessage = null;

            if (VaultIsolationPolicy.IsVaultProtected(item, resolvedFolder))
            {
                _isVaultBlocked = true;
                _activeShares = [];
                _isLoading = false;
                _isSubmitting = false;
                _errorMessage = "Encrypted Privacy Vault items (e2ee_v1) cannot be publicly shared.";
                capturedSessionEpoch = 0;
                capturedEndpoint = string.Empty;
                capturedToken = string.Empty;
                capturedItemEpoch = 0;
                capturedLoadGen = 0;
            }
            else
            {
                _isVaultBlocked = false;
                if (!TryResolveCredentialsLocked(out capturedEndpoint, out capturedToken, out var credError))
                {
                    _activeShares = [];
                    _activeEndpoint = null;
                    _isLoading = false;
                    _errorMessage = credError;
                    capturedSessionEpoch = 0;
                    capturedItemEpoch = 0;
                    capturedLoadGen = 0;
                }
                else
                {
                    capturedSessionEpoch = _sessionEpoch;
                    capturedItemEpoch = _itemEpoch;
                    capturedLoadGen = _loadGeneration;
                    _isLoading = true;
                }
            }
        }

        NotifyAllProperties();
        if (capturedLoadGen == 0)
        {
            return;
        }

        try
        {
            var shares = await _apiClient.ListSharesAsync(
                capturedEndpoint,
                capturedToken,
                item.Id,
                cancellationToken).ConfigureAwait(false);

            var updated = false;
            lock (_stateGate)
            {
                SyncSessionStateLocked();
                if (IsCurrentLoadLocked(
                    capturedSessionEpoch,
                    capturedEndpoint,
                    capturedToken,
                    item.Id,
                    capturedItemEpoch,
                    capturedLoadGen) && !cancellationToken.IsCancellationRequested)
                {
                    _isLoading = false;
                    _activeShares = shares.Where(s => s.IsActive()).ToList();
                    _activeEndpoint = capturedEndpoint;
                    _errorMessage = null;
                    updated = true;
                }
            }
            if (updated)
            {
                NotifyAllProperties();
            }
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex)
        {
            var updated = false;
            lock (_stateGate)
            {
                SyncSessionStateLocked();
                if (IsCurrentLoadLocked(
                    capturedSessionEpoch,
                    capturedEndpoint,
                    capturedToken,
                    item.Id,
                    capturedItemEpoch,
                    capturedLoadGen) && !cancellationToken.IsCancellationRequested)
                {
                    _isLoading = false;
                    _errorMessage = ex.Message;
                    updated = true;
                }
            }
            if (updated)
            {
                NotifyAllProperties();
            }
        }
        finally
        {
            var clearedLoading = false;
            lock (_stateGate)
            {
                if (IsCurrentLoadLocked(
                    capturedSessionEpoch,
                    capturedEndpoint,
                    capturedToken,
                    item.Id,
                    capturedItemEpoch,
                    capturedLoadGen) && _isLoading)
                {
                    _isLoading = false;
                    clearedLoading = true;
                }
            }
            if (clearedLoading)
            {
                NotifyProperties(nameof(IsLoading));
            }
        }
    }

    public async Task<PublicShareRecord?> CreateShareAsync(
        FfiItem item,
        FfiFolder? folder = null,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(item);

        ulong capturedSessionEpoch;
        string capturedEndpoint;
        string capturedToken;
        ulong capturedItemEpoch;
        ulong capturedSubmitGen;
        string requestedSlug;
        string requestedPassword;
        int? requestedExpirySeconds;
        bool requestedAllowDownload;
        var resolvedFolder = ResolveFolder(item, folder);

        lock (_stateGate)
        {
            SyncSessionStateLocked();
            PrepareActiveItemContextLocked(item.Id, preserveDraftInputs: true);
            _submitGeneration++;
            _statusMessage = null;
            _errorMessage = null;

            if (VaultIsolationPolicy.IsVaultProtected(item, resolvedFolder))
            {
                _isVaultBlocked = true;
                _isSubmitting = false;
                _errorMessage = "Encrypted Privacy Vault items (e2ee_v1) cannot be publicly shared.";
                capturedSessionEpoch = 0;
                capturedEndpoint = string.Empty;
                capturedToken = string.Empty;
                capturedItemEpoch = 0;
                capturedSubmitGen = 0;
                requestedSlug = string.Empty;
                requestedPassword = string.Empty;
                requestedExpirySeconds = null;
                requestedAllowDownload = true;
            }
            else
            {
                _isVaultBlocked = false;
                var trimmedSlug = _customSlug.Trim();
                if (!string.IsNullOrEmpty(trimmedSlug) && !PublicShareApiClient.IsValidSlug(trimmedSlug))
                {
                    _errorMessage = "Custom slug must be 4-64 characters using letters, numbers, '-' or '_'.";
                    capturedSessionEpoch = 0;
                    capturedEndpoint = string.Empty;
                    capturedToken = string.Empty;
                    capturedItemEpoch = 0;
                    capturedSubmitGen = 0;
                    requestedSlug = string.Empty;
                    requestedPassword = string.Empty;
                    requestedExpirySeconds = null;
                    requestedAllowDownload = true;
                }
                else if (!TryResolveCredentialsLocked(out capturedEndpoint, out capturedToken, out var credError))
                {
                    _errorMessage = credError;
                    capturedSessionEpoch = 0;
                    capturedItemEpoch = 0;
                    capturedSubmitGen = 0;
                    requestedSlug = string.Empty;
                    requestedPassword = string.Empty;
                    requestedExpirySeconds = null;
                    requestedAllowDownload = true;
                }
                else
                {
                    capturedSessionEpoch = _sessionEpoch;
                    capturedItemEpoch = _itemEpoch;
                    capturedSubmitGen = _submitGeneration;
                    requestedSlug = trimmedSlug;
                    requestedPassword = _password;
                    requestedExpirySeconds = _expiryPreset.GetSeconds();
                    requestedAllowDownload = _allowDownload;
                    _isSubmitting = true;
                }
            }
        }

        NotifyAllProperties();
        if (capturedSubmitGen == 0)
        {
            return null;
        }

        try
        {
            var prepared = await PrepareItemForShareAsync(
                item,
                resolvedFolder,
                capturedEndpoint,
                capturedToken,
                cancellationToken).ConfigureAwait(false);

            lock (_stateGate)
            {
                SyncSessionStateLocked();
                if (!IsCurrentSubmitLocked(
                    capturedSessionEpoch,
                    capturedEndpoint,
                    capturedToken,
                    item.Id,
                    capturedItemEpoch,
                    capturedSubmitGen) || cancellationToken.IsCancellationRequested)
                {
                    return null;
                }
            }

            if (VaultIsolationPolicy.IsVaultProtected(prepared.Item, prepared.Folder))
            {
                lock (_stateGate)
                {
                    if (IsCurrentSubmitLocked(
                        capturedSessionEpoch,
                        capturedEndpoint,
                        capturedToken,
                        item.Id,
                        capturedItemEpoch,
                        capturedSubmitGen))
                    {
                        _isVaultBlocked = true;
                        _isSubmitting = false;
                        _errorMessage = "Encrypted Privacy Vault items (e2ee_v1) cannot be publicly shared.";
                    }
                }
                NotifyAllProperties();
                return null;
            }

            var created = await _apiClient.CreateShareAsync(
                capturedEndpoint,
                capturedToken,
                prepared.Item,
                slug: requestedSlug,
                password: requestedPassword,
                expiresInSeconds: requestedExpirySeconds,
                expiresAt: null,
                allowDownload: requestedAllowDownload,
                folder: prepared.Folder,
                cancellationToken: cancellationToken).ConfigureAwait(false);

            var shouldReconcile = false;
            ulong reconcileGen = 0;

            lock (_stateGate)
            {
                SyncSessionStateLocked();
                if (!IsCurrentSubmitLocked(
                    capturedSessionEpoch,
                    capturedEndpoint,
                    capturedToken,
                    item.Id,
                    capturedItemEpoch,
                    capturedSubmitGen) || cancellationToken.IsCancellationRequested)
                {
                    return null;
                }

                shouldReconcile = _isLoading;
                _loadGeneration++;
                reconcileGen = _loadGeneration;
                _isLoading = shouldReconcile;

                var updatedShares = _activeShares
                    .Where(s => !string.Equals(s.Slug, created.Slug, StringComparison.Ordinal))
                    .ToList();
                updatedShares.Insert(0, created);

                _activeShares = updatedShares;
                _activeEndpoint = capturedEndpoint;
                _customSlug = string.Empty;
                _password = string.Empty;
                _statusMessage = $"Share link created: {created.ResolveUri(capturedEndpoint)}";
                _errorMessage = null;
            }

            NotifyAllProperties();

            if (shouldReconcile)
            {
                await ReconcileInvalidatedLoadAsync(
                    item.Id,
                    capturedSessionEpoch,
                    capturedEndpoint,
                    capturedToken,
                    capturedItemEpoch,
                    reconcileGen,
                    ensureIncluded: created,
                    excludeSlug: null,
                    cancellationToken).ConfigureAwait(false);
            }

            return created;
        }
        catch (OperationCanceledException)
        {
            return null;
        }
        catch (Exception ex)
        {
            var updated = false;
            lock (_stateGate)
            {
                SyncSessionStateLocked();
                if (IsCurrentSubmitLocked(
                    capturedSessionEpoch,
                    capturedEndpoint,
                    capturedToken,
                    item.Id,
                    capturedItemEpoch,
                    capturedSubmitGen) && !cancellationToken.IsCancellationRequested)
                {
                    _isSubmitting = false;
                    if (ex is ShareFlowException { Kind: ShareErrorKind.VaultItemNotShareable })
                    {
                        _isVaultBlocked = true;
                    }
                    _errorMessage = ex.Message;
                    updated = true;
                }
            }
            if (updated)
            {
                NotifyAllProperties();
            }
            return null;
        }
        finally
        {
            var clearedSubmitting = false;
            lock (_stateGate)
            {
                if (IsCurrentSubmitLocked(
                    capturedSessionEpoch,
                    capturedEndpoint,
                    capturedToken,
                    item.Id,
                    capturedItemEpoch,
                    capturedSubmitGen) && _isSubmitting)
                {
                    _isSubmitting = false;
                    clearedSubmitting = true;
                }
            }
            if (clearedSubmitting)
            {
                NotifyProperties(nameof(IsSubmitting));
            }
        }
    }

    public async Task<bool> RevokeShareAsync(string slug, CancellationToken cancellationToken = default)
    {
        var trimmedSlug = (slug ?? string.Empty).Trim();
        if (string.IsNullOrEmpty(trimmedSlug))
        {
            lock (_stateGate)
            {
                _statusMessage = null;
                _errorMessage = "Share slug must not be empty.";
            }
            NotifyProperties(nameof(StatusMessage), nameof(ErrorMessage));
            return false;
        }

        ulong capturedSessionEpoch;
        string capturedEndpoint;
        string capturedToken;
        string? capturedItemId;
        ulong capturedItemEpoch;
        ulong capturedRevokeGen;

        lock (_stateGate)
        {
            SyncSessionStateLocked();
            _statusMessage = null;
            _errorMessage = null;

            if (!TryResolveCredentialsLocked(out capturedEndpoint, out capturedToken, out var credError))
            {
                _errorMessage = credError;
                capturedSessionEpoch = 0;
                capturedItemId = null;
                capturedItemEpoch = 0;
                capturedRevokeGen = 0;
            }
            else
            {
                capturedSessionEpoch = _sessionEpoch;
                capturedItemId = _activeItemId;
                capturedItemEpoch = _itemEpoch;
                capturedRevokeGen = _revokeGenerationsBySlug.TryGetValue(trimmedSlug, out var prev)
                    ? prev + 1
                    : 1;
                _revokeGenerationsBySlug[trimmedSlug] = capturedRevokeGen;
                _revokingSlugs.Add(trimmedSlug);
            }
        }

        NotifyAllProperties();
        if (capturedRevokeGen == 0)
        {
            return false;
        }

        try
        {
            await _apiClient.RevokeShareAsync(
                capturedEndpoint,
                capturedToken,
                trimmedSlug,
                cancellationToken).ConfigureAwait(false);

            var shouldReconcile = false;
            ulong reconcileGen = 0;
            var accepted = false;

            lock (_stateGate)
            {
                SyncSessionStateLocked();
                var isLatestForSlug = IsLatestRevokeSlugLocked(
                    capturedSessionEpoch,
                    capturedEndpoint,
                    capturedToken,
                    capturedItemEpoch,
                    trimmedSlug,
                    capturedRevokeGen);
                if (isLatestForSlug)
                {
                    _revokingSlugs.Remove(trimmedSlug);
                }

                if (!isLatestForSlug
                    || !string.Equals(_activeItemId, capturedItemId, StringComparison.Ordinal)
                    || cancellationToken.IsCancellationRequested)
                {
                    return false;
                }

                shouldReconcile = _isLoading && !string.IsNullOrEmpty(capturedItemId);
                _loadGeneration++;
                reconcileGen = _loadGeneration;
                _isLoading = shouldReconcile;

                _activeShares = _activeShares
                    .Where(s => !string.Equals(s.Slug, trimmedSlug, StringComparison.Ordinal))
                    .ToList();
                _statusMessage = $"Revoked share link {trimmedSlug}.";
                _errorMessage = null;
                accepted = true;
            }

            if (accepted)
            {
                NotifyAllProperties();
            }

            if (shouldReconcile && capturedItemId is not null)
            {
                await ReconcileInvalidatedLoadAsync(
                    capturedItemId,
                    capturedSessionEpoch,
                    capturedEndpoint,
                    capturedToken,
                    capturedItemEpoch,
                    reconcileGen,
                    ensureIncluded: null,
                    excludeSlug: trimmedSlug,
                    cancellationToken).ConfigureAwait(false);
            }

            return true;
        }
        catch (OperationCanceledException)
        {
            return false;
        }
        catch (Exception ex)
        {
            var updated = false;
            lock (_stateGate)
            {
                SyncSessionStateLocked();
                var isLatestForSlug = IsLatestRevokeSlugLocked(
                    capturedSessionEpoch,
                    capturedEndpoint,
                    capturedToken,
                    capturedItemEpoch,
                    trimmedSlug,
                    capturedRevokeGen);
                if (isLatestForSlug)
                {
                    _revokingSlugs.Remove(trimmedSlug);
                }

                if (isLatestForSlug
                    && string.Equals(_activeItemId, capturedItemId, StringComparison.Ordinal)
                    && !cancellationToken.IsCancellationRequested)
                {
                    _errorMessage = ex.Message;
                    updated = true;
                }
            }
            if (updated)
            {
                NotifyAllProperties();
            }
            return false;
        }
        finally
        {
            var cleared = false;
            lock (_stateGate)
            {
                if (_sessionEpoch == capturedSessionEpoch
                    && _itemEpoch == capturedItemEpoch
                    && _revokeGenerationsBySlug.TryGetValue(trimmedSlug, out var currentGen)
                    && currentGen == capturedRevokeGen
                    && _revokingSlugs.Remove(trimmedSlug))
                {
                    cleared = true;
                }
            }
            if (cleared)
            {
                NotifyProperties(nameof(RevokingSlugs), nameof(IsRevokingAny));
            }
        }
    }

    public string ResolveShareUrl(PublicShareRecord share)
    {
        ArgumentNullException.ThrowIfNull(share);
        string? endpointCandidate;
        lock (_stateGate)
        {
            SyncSessionStateLocked();
            endpointCandidate = _sessionProvider.GetActiveSession()?.EndpointUrl ?? _activeEndpoint;
        }

        if (string.IsNullOrWhiteSpace(endpointCandidate))
        {
            return share.ShareUrl;
        }

        var normalized = EndpointValidator.TryNormalize(endpointCandidate);
        if (normalized is null)
        {
            return share.ShareUrl;
        }

        return share.ResolveUri(normalized).ToString();
    }

    public string CopyShareLink(PublicShareRecord share)
    {
        ArgumentNullException.ThrowIfNull(share);
        var url = ResolveShareUrl(share);
        _clipboardWriter?.CopyText(url);

        lock (_stateGate)
        {
            _lastCopiedShareUrl = url;
            _statusMessage = $"Copied share link: {url}";
            _errorMessage = null;
        }
        NotifyProperties(nameof(LastCopiedShareUrl), nameof(StatusMessage), nameof(ErrorMessage));
        return url;
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }
        _disposed = true;
        _sessionProvider.SessionChanged -= OnSessionChanged;
    }

    private async Task ReconcileInvalidatedLoadAsync(
        string itemId,
        ulong capturedSessionEpoch,
        string capturedEndpoint,
        string capturedToken,
        ulong capturedItemEpoch,
        ulong reconcileGen,
        PublicShareRecord? ensureIncluded,
        string? excludeSlug,
        CancellationToken cancellationToken)
    {
        try
        {
            var shares = await _apiClient.ListSharesAsync(
                capturedEndpoint,
                capturedToken,
                itemId,
                cancellationToken).ConfigureAwait(false);

            var updated = false;
            lock (_stateGate)
            {
                SyncSessionStateLocked();
                if (IsCurrentLoadLocked(
                    capturedSessionEpoch,
                    capturedEndpoint,
                    capturedToken,
                    itemId,
                    capturedItemEpoch,
                    reconcileGen) && !cancellationToken.IsCancellationRequested)
                {
                    _isLoading = false;
                    var active = shares
                        .Where(s => s.IsActive()
                            && (excludeSlug is null || !string.Equals(s.Slug, excludeSlug, StringComparison.Ordinal)))
                        .ToList();
                    if (ensureIncluded is not null
                        && ensureIncluded.IsActive()
                        && active.All(s => !string.Equals(s.Slug, ensureIncluded.Slug, StringComparison.Ordinal)))
                    {
                        active.Insert(0, ensureIncluded);
                    }
                    _activeShares = active;
                    _activeEndpoint = capturedEndpoint;
                    updated = true;
                }
            }
            if (updated)
            {
                NotifyAllProperties();
            }
        }
        catch (OperationCanceledException)
        {
        }
        catch
        {
            var clearedLoading = false;
            lock (_stateGate)
            {
                if (IsCurrentLoadLocked(
                    capturedSessionEpoch,
                    capturedEndpoint,
                    capturedToken,
                    itemId,
                    capturedItemEpoch,
                    reconcileGen) && _isLoading)
                {
                    _isLoading = false;
                    clearedLoading = true;
                }
            }
            if (clearedLoading)
            {
                NotifyProperties(nameof(IsLoading));
            }
        }
    }

    private async Task<(FfiItem Item, FfiFolder? Folder)> PrepareItemForShareAsync(
        FfiItem item,
        FfiFolder? folder,
        string endpoint,
        string token,
        CancellationToken cancellationToken)
    {
        if (_workspaceStore is null)
        {
            return (item, folder);
        }

        if (_sessionProvider.IsAppLocked || _workspaceStore.IsVaultLockedScreenActive)
        {
            throw new ShareFlowException(
                ShareErrorKind.SyncFailed,
                "Failed to save and sync item before sharing: Workspace is locked.");
        }

        if (_workspaceStore.SelectedItemDetail?.Item.Id == item.Id && _workspaceStore.HasUnsavedChanges)
        {
            if (!_workspaceStore.SaveDraft())
            {
                var detailError = _workspaceStore.ActiveConflict is not null
                    ? "Unsaved draft has a revision conflict."
                    : _workspaceStore.LastError ?? "Unable to save local changes.";
                throw new ShareFlowException(
                    ShareErrorKind.SyncFailed,
                    $"Failed to save and sync item before sharing: {detailError}");
            }
        }

        var latestItem = _workspaceStore.SelectedItemDetail?.Item.Id == item.Id
            ? _workspaceStore.SelectedItemDetail.Item
            : (_bridge?.GetItem(item.Id)?.Item ?? item);
        var latestFolder = ResolveFolder(latestItem, folder);

        if (VaultIsolationPolicy.IsVaultProtected(latestItem, latestFolder))
        {
            throw new ShareFlowException(
                ShareErrorKind.VaultItemNotShareable,
                "Encrypted Privacy Vault items (e2ee_v1) cannot be publicly shared.");
        }

        if (_blobUploader is not null)
        {
            await _blobUploader.UploadPendingBlobsAsync(endpoint, token, cancellationToken).ConfigureAwait(false);
        }

        if (_workspaceStore.OutboxPendingCount > 0)
        {
            var report = await _workspaceStore.TriggerBackgroundSyncAsync(cancellationToken).ConfigureAwait(false);

            if (_sessionProvider.IsAppLocked || _workspaceStore.IsVaultLockedScreenActive)
            {
                throw new ShareFlowException(
                    ShareErrorKind.SyncFailed,
                    "Failed to save and sync item before sharing: Workspace is locked.");
            }

            if (report is null || report.PushedRejected > 0 || _workspaceStore.OutboxPendingCount > 0
                || _workspaceStore.SyncStatus is SyncStatusState.Error or SyncStatusState.Offline)
            {
                var reason = report?.PushedRejected > 0
                    ? "Local changes were rejected during sync."
                    : (_workspaceStore.LastError ?? _workspaceStore.SyncStatusMessage ?? "Local changes are still pending sync.");
                throw new ShareFlowException(
                    ShareErrorKind.SyncFailed,
                    $"Failed to save and sync item before sharing: {reason}");
            }
        }

        var refreshedItem = _workspaceStore.SelectedItemDetail?.Item.Id == item.Id
            ? _workspaceStore.SelectedItemDetail.Item
            : (_bridge?.GetItem(item.Id)?.Item ?? latestItem);
        var refreshedFolder = ResolveFolder(refreshedItem, latestFolder);
        return (refreshedItem, refreshedFolder);
    }

    private FfiFolder? ResolveFolder(FfiItem item, FfiFolder? explicitFolder)
    {
        if (explicitFolder is not null && string.Equals(explicitFolder.Id, item.FolderId, StringComparison.Ordinal))
        {
            return explicitFolder;
        }
        if (string.IsNullOrWhiteSpace(item.FolderId))
        {
            return explicitFolder;
        }
        if (_workspaceStore is not null)
        {
            var fromStore = _workspaceStore.Folders.FirstOrDefault(f => string.Equals(f.Id, item.FolderId, StringComparison.Ordinal));
            if (fromStore is not null)
            {
                return fromStore;
            }
        }
        return _bridge?.ListFolders().FirstOrDefault(f => string.Equals(f.Id, item.FolderId, StringComparison.Ordinal))
            ?? explicitFolder;
    }

    private void OnSessionChanged(object? sender, EventArgs e)
    {
        bool changed;
        lock (_stateGate)
        {
            changed = SyncSessionStateLocked();
        }
        if (changed)
        {
            NotifyAllProperties();
        }
    }

    private bool SyncSessionStateLocked()
    {
        var isAppLocked = _sessionProvider.IsAppLocked;
        var isSignedIn = !isAppLocked && _sessionProvider.IsSignedIn;
        var session = isSignedIn ? _sessionProvider.GetActiveSession() : null;
        var nextEndpoint = isSignedIn ? NormalizeOrRaw(session?.EndpointUrl) : null;
        var nextToken = isSignedIn ? session?.BearerToken : null;

        if (string.Equals(_lastObservedEndpoint, nextEndpoint, StringComparison.Ordinal)
            && string.Equals(_lastObservedToken, nextToken, StringComparison.Ordinal))
        {
            return false;
        }

        _lastObservedEndpoint = nextEndpoint;
        _lastObservedToken = nextToken;
        ResetSessionStateLocked();
        return true;
    }

    private void ResetSessionStateLocked()
    {
        _sessionEpoch++;
        ResetItemStateLocked(clearItemId: false, preserveDraftInputs: false);
    }

    private void PrepareActiveItemContextLocked(string itemId, bool preserveDraftInputs)
    {
        if (!string.Equals(_activeItemId, itemId, StringComparison.Ordinal))
        {
            if (_activeItemId is not null)
            {
                ResetItemStateLocked(clearItemId: true, preserveDraftInputs: preserveDraftInputs);
            }
            _activeItemId = itemId;
        }
    }

    private void ResetItemStateLocked(bool clearItemId, bool preserveDraftInputs)
    {
        _itemEpoch++;
        _loadGeneration++;
        _submitGeneration++;
        _revokeGenerationsBySlug.Clear();
        _revokingSlugs.Clear();
        if (clearItemId)
        {
            _activeItemId = null;
        }
        _activeEndpoint = null;
        _isVaultBlocked = false;
        _activeShares = [];
        _isLoading = false;
        _isSubmitting = false;
        _statusMessage = null;
        _errorMessage = null;
        _lastCopiedShareUrl = null;
        if (!preserveDraftInputs)
        {
            _customSlug = string.Empty;
            _password = string.Empty;
            _expiryPreset = ShareExpiryPreset.Never;
            _allowDownload = true;
        }
    }

    private bool TryResolveCredentialsLocked(
        out string normalizedEndpoint,
        out string bearerToken,
        out string? errorMessage)
    {
        normalizedEndpoint = string.Empty;
        bearerToken = string.Empty;
        errorMessage = null;

        if (_sessionProvider.IsAppLocked)
        {
            errorMessage = "Workspace is locked. Unlock Typica before managing public shares.";
            return false;
        }

        var session = _sessionProvider.IsSignedIn ? _sessionProvider.GetActiveSession() : null;
        if (session is null || string.IsNullOrWhiteSpace(session.BearerToken))
        {
            errorMessage = "Sign in or configure a bearer token to manage public shares.";
            return false;
        }

        try
        {
            normalizedEndpoint = EndpointValidator.NormalizeOrThrow(session.EndpointUrl);
            bearerToken = session.BearerToken.Trim();
            return true;
        }
        catch (EndpointValidationException ex)
        {
            errorMessage = ex.Message;
            return false;
        }
    }

    private bool IsCurrentLoadLocked(
        ulong sessionEpoch,
        string endpoint,
        string token,
        string itemId,
        ulong itemEpoch,
        ulong loadGeneration)
    {
        return IsCurrentSessionLocked(sessionEpoch, endpoint, token)
            && string.Equals(_activeItemId, itemId, StringComparison.Ordinal)
            && _itemEpoch == itemEpoch
            && _loadGeneration == loadGeneration;
    }

    private bool IsCurrentSubmitLocked(
        ulong sessionEpoch,
        string endpoint,
        string token,
        string itemId,
        ulong itemEpoch,
        ulong submitGeneration)
    {
        return IsCurrentSessionLocked(sessionEpoch, endpoint, token)
            && string.Equals(_activeItemId, itemId, StringComparison.Ordinal)
            && _itemEpoch == itemEpoch
            && _submitGeneration == submitGeneration;
    }

    private bool IsLatestRevokeSlugLocked(
        ulong sessionEpoch,
        string endpoint,
        string token,
        ulong itemEpoch,
        string slug,
        ulong revokeGeneration)
    {
        return IsCurrentSessionLocked(sessionEpoch, endpoint, token)
            && _itemEpoch == itemEpoch
            && _revokeGenerationsBySlug.TryGetValue(slug, out var latest)
            && latest == revokeGeneration;
    }

    private bool IsCurrentSessionLocked(ulong sessionEpoch, string endpoint, string token)
    {
        if (_sessionEpoch != sessionEpoch || _sessionProvider.IsAppLocked || !_sessionProvider.IsSignedIn)
        {
            return false;
        }
        var current = _sessionProvider.GetActiveSession();
        if (current is null)
        {
            return false;
        }
        return string.Equals(NormalizeOrRaw(current.EndpointUrl), endpoint, StringComparison.Ordinal)
            && string.Equals(current.BearerToken.Trim(), token, StringComparison.Ordinal);
    }

    private static string? NormalizeOrRaw(string? endpoint)
    {
        if (string.IsNullOrWhiteSpace(endpoint))
        {
            return null;
        }
        return EndpointValidator.TryNormalize(endpoint) ?? endpoint.Trim();
    }

    private void NotifyAllProperties()
    {
        NotifyProperties(
            nameof(ActiveItemId),
            nameof(ActiveEndpoint),
            nameof(IsVaultBlocked),
            nameof(IsSignedIn),
            nameof(ActiveShares),
            nameof(IsLoading),
            nameof(IsSubmitting),
            nameof(RevokingSlugs),
            nameof(IsRevokingAny),
            nameof(CustomSlug),
            nameof(Password),
            nameof(ExpiryPreset),
            nameof(AllowDownload),
            nameof(StatusMessage),
            nameof(ErrorMessage),
            nameof(LastCopiedShareUrl));
    }

    private void NotifyProperties(params string[] propertyNames)
    {
        var handler = PropertyChanged;
        if (handler is null)
        {
            return;
        }

        void Emit()
        {
            foreach (var name in propertyNames)
            {
                handler(this, new PropertyChangedEventArgs(name));
            }
        }

        if (_uiDispatcher is not null)
        {
            _uiDispatcher(Emit);
        }
        else
        {
            Emit();
        }
    }
}

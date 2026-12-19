using System.ComponentModel;
using System.Runtime.CompilerServices;
using System.Text.Json;
using Typica.Core.Ffi;
using Typica.Core.Theme;

namespace Typica.Core.Security;

public enum LockReason
{
    ColdStartPinRequired,
    UserInitiated,
    IdleTimeout,
    WindowMinimizedOrHidden
}

public interface IWindowPrivacyShield
{
    void ApplyLockedShield();
    void ClearLockedShield();
    void SetScreenCaptureExcluded(bool excluded);
}

public sealed class NoOpWindowPrivacyShield : IWindowPrivacyShield
{
    public void ApplyLockedShield()
    {
    }

    public void ClearLockedShield()
    {
    }

    public void SetScreenCaptureExcluded(bool excluded)
    {
    }
}

public sealed class StartupLockGate
{
    private FfiColdStartSnapshot? _pendingSnapshot;

    public bool IsLocked { get; private set; }
    public LockReason? CurrentReason { get; private set; }
    public bool HasPendingSnapshot => _pendingSnapshot is not null;

    public FfiResolvedTheme ActiveTheme { get; private set; } =
        TypicaWorkspaceBridge.ResolveTheme(ThemeSchemaCatalog.DefaultPresetId);

    public IReadOnlyList<FfiItem> HydratedItems { get; private set; } = [];
    public IReadOnlyList<FfiFolder> HydratedFolders { get; private set; } = [];
    public IReadOnlyList<FfiTag> HydratedTags { get; private set; } = [];
    public FfiItemDetail? SelectedItemDetail { get; private set; }

    public void ApplyColdStartSnapshot(FfiColdStartSnapshot snapshot, bool requireUnlockFirst)
    {
        ArgumentNullException.ThrowIfNull(snapshot);
        ActiveTheme = snapshot.Theme;

        if (requireUnlockFirst)
        {
            IsLocked = true;
            CurrentReason = LockReason.ColdStartPinRequired;
            _pendingSnapshot = snapshot;
            ClearHydratedCollections();
            return;
        }

        IsLocked = false;
        CurrentReason = null;
        _pendingSnapshot = null;
        HydrateFromSnapshot(snapshot);
    }

    public void Lock(LockReason reason)
    {
        IsLocked = true;
        CurrentReason = reason;
        ClearHydratedCollections();
    }

    public FfiColdStartSnapshot? ReleaseOnVerifiedUnlock(Func<FfiColdStartSnapshot> freshSnapshotProvider)
    {
        ArgumentNullException.ThrowIfNull(freshSnapshotProvider);
        IsLocked = false;
        CurrentReason = null;

        var snapshot = _pendingSnapshot ?? freshSnapshotProvider();
        _pendingSnapshot = null;
        ActiveTheme = snapshot.Theme;
        HydrateFromSnapshot(snapshot);
        return snapshot;
    }

    public void UpdateHydratedAfterRestore(FfiColdStartSnapshot snapshot)
    {
        ArgumentNullException.ThrowIfNull(snapshot);
        if (IsLocked)
        {
            return;
        }
        ActiveTheme = snapshot.Theme;
        HydrateFromSnapshot(snapshot);
    }

    private void HydrateFromSnapshot(FfiColdStartSnapshot snapshot)
    {
        HydratedItems = snapshot.RecentItems;
        HydratedFolders = snapshot.Folders;
        HydratedTags = snapshot.Tags;
        SelectedItemDetail = snapshot.LastOpenItem;
    }

    private void ClearHydratedCollections()
    {
        HydratedItems = [];
        HydratedFolders = [];
        HydratedTags = [];
        SelectedItemDetail = null;
    }
}

public sealed class IdleLockMonitor
{
    private readonly Func<DateTimeOffset> _utcNow;
    private TimeSpan? _timeout;
    private DateTimeOffset _lastActivity;

    public IdleLockMonitor(Func<DateTimeOffset>? utcNow = null)
    {
        _utcNow = utcNow ?? (() => DateTimeOffset.UtcNow);
        _lastActivity = _utcNow();
    }

    public TimeSpan? Timeout => _timeout;
    public DateTimeOffset LastActivity => _lastActivity;

    public void ConfigureTimeout(TimeSpan? timeout)
    {
        if (timeout.HasValue && timeout.Value <= TimeSpan.Zero)
        {
            throw new ArgumentOutOfRangeException(nameof(timeout), "Idle timeout must be positive.");
        }
        _timeout = timeout;
        _lastActivity = _utcNow();
    }

    public void RecordActivity()
    {
        _lastActivity = _utcNow();
    }

    public bool IsExpired()
    {
        if (!_timeout.HasValue)
        {
            return false;
        }
        return _utcNow() - _lastActivity >= _timeout.Value;
    }
}

public sealed class WorkspaceSecurityCoordinator : INotifyPropertyChanged, IDisposable
{
    public const string EndpointConfigKey = "sync.endpoint";
    public const string DeviceIdConfigKey = "sync.device_id";

    private readonly TypicaWorkspaceBridge _bridge;
    private readonly WorkspaceStore? _workspaceStore;
    private readonly ISecretStore _secretStore;
    private readonly TypicaAuthApiClient _authClient;
    private readonly PasskeyCoordinator _passkeyCoordinator;
    private readonly IWindowsHelloProvider _windowsHelloProvider;
    private readonly VaultBiometricProtector _biometricProtector;
    private readonly LocalPinGate _pinGate;
    private readonly PrivacyVaultCoordinator _privacyVault;
    private readonly IWindowPrivacyShield _privacyShield;
    private readonly IdleLockMonitor _idleMonitor;
    private readonly Func<DateTimeOffset> _utcNow;
    private readonly Func<Action, Task>? _uiDispatcher;

    private readonly object _lockStateGate = new();
    private readonly SemaphoreSlim _rotationGate = new(1, 1);
    private string? _endpointUrl;
    private string? _activeBearerToken;
    private string? _lastCreatedRawToken;
    private IReadOnlyList<AuthTokenRecord> _tokens = [];
    private IReadOnlyList<PasskeyRecord> _passkeys = [];
    private ChangePasswordResponse? _lastPasswordRotation;
    private string _draftTitle = string.Empty;
    private string _draftContent = string.Empty;
    private bool _hasUnsavedChanges;
    private ConflictNotice? _activeConflict;
    private SealedPendingDraft? _pendingOrdinaryDraft;
    private uint _lastColdStartLimit = 100;
    private long _vaultLockEpoch;
    private long _appLockEpoch;
    private long _sessionEpoch;
    private int _logoutInFlightCount;
    private PrivacyVaultSetupOutcome? _pendingRecoverySetup;
    private PrivacyVaultRotationOutcome? _lastVaultRotationResult;
    private PrivacyVaultSetupOutcome? _deferredRecoverySetupWhileLocked;
    private PrivacyVaultRotationOutcome? _deferredRotationResultWhileLocked;
    private bool _hasIncompleteRemoteRotation;
    private string? _incompleteRotationWarning;

    public WorkspaceSecurityCoordinator(
        TypicaWorkspaceBridge bridge,
        WorkspaceStore? workspaceStore = null,
        ISecretStore? secretStore = null,
        TypicaAuthApiClient? authClient = null,
        IWebAuthnProvider? webAuthnProvider = null,
        IWindowsHelloProvider? windowsHelloProvider = null,
        IPinRateLimitStore? pinRateLimitStore = null,
        IVaultRecoveryStateStore? recoveryStateStore = null,
        IVaultEnvelopeStore? envelopeStore = null,
        IWindowPrivacyShield? privacyShield = null,
        Func<DateTimeOffset>? utcNow = null,
        Func<Action, Task>? uiDispatcher = null)
    {
        _bridge = bridge ?? throw new ArgumentNullException(nameof(bridge));
        _workspaceStore = workspaceStore;
        _secretStore = secretStore ?? new InMemorySecretStore();
        _authClient = authClient ?? new TypicaAuthApiClient();
        _passkeyCoordinator = new PasskeyCoordinator(_authClient, webAuthnProvider);
        _windowsHelloProvider = windowsHelloProvider ?? new StubWindowsHelloProvider(WindowsHelloAvailability.NotSupported);
        _biometricProtector = new VaultBiometricProtector(_secretStore, _windowsHelloProvider);
        _utcNow = utcNow ?? (() => DateTimeOffset.UtcNow);
        _uiDispatcher = uiDispatcher;
        _pinGate = new LocalPinGate(pinRateLimitStore, _utcNow);
        _privacyVault = new PrivacyVaultCoordinator(_bridge, recoveryStateStore, envelopeStore);
        _privacyShield = privacyShield ?? new NoOpWindowPrivacyShield();
        _idleMonitor = new IdleLockMonitor(_utcNow);
        StartupGate = new StartupLockGate();
        if (_workspaceStore is not null)
        {
            _workspaceStore.SetAppLockedProvider(() => IsAppLocked);
            _workspaceStore.PropertyChanged += (_, e) =>
            {
                if (e.PropertyName is nameof(WorkspaceStore.HasUnsavedChanges) or nameof(WorkspaceStore.ActiveConflict)
                    && _workspaceStore.HasUnsavedChanges == false
                    && _workspaceStore.ActiveConflict is null)
                {
                    _activeConflict = null;
                }
                if (_hasIncompleteRemoteRotation
                    && !IsAppLocked
                    && e.PropertyName is nameof(WorkspaceStore.OutboxPendingCount) or nameof(WorkspaceStore.SyncStatus)
                    && _workspaceStore.SyncStatus == SyncStatusState.Synced
                    && _workspaceStore.OutboxPendingCount == 0)
                {
                    _hasIncompleteRemoteRotation = false;
                    _incompleteRotationWarning = null;
                    if (_lastVaultRotationResult is { IncompleteRemoteRotation: true } current)
                    {
                        _lastVaultRotationResult = current with
                        {
                            SyncedRemote = true,
                            PendingOutbox = 0,
                            IncompleteRemoteRotation = false,
                            PushError = null
                        };
                    }
                    RaiseVaultChanged();
                }
            };
        }
    }

    public event PropertyChangedEventHandler? PropertyChanged;

    public StartupLockGate StartupGate { get; }
    public PrivacyVaultCoordinator PrivacyVault => _privacyVault;
    public VaultBiometricProtector BiometricProtector => _biometricProtector;

    public bool IsLoggingOut
    {
        get
        {
            lock (_lockStateGate)
            {
                return _logoutInFlightCount > 0;
            }
        }
    }

    public bool IsSignedIn => !IsAppLocked && !IsLoggingOut && !string.IsNullOrWhiteSpace(_activeBearerToken);
    public string? EndpointUrl => _endpointUrl;
    public string? ActiveBearerToken => !IsSignedIn ? null : _activeBearerToken;
    public string? LastCreatedRawToken => !IsSignedIn ? null : _lastCreatedRawToken;
    public IReadOnlyList<AuthTokenRecord> Tokens => !IsSignedIn ? [] : _tokens;
    public IReadOnlyList<PasskeyRecord> Passkeys => !IsSignedIn ? [] : _passkeys;
    public ChangePasswordResponse? LastPasswordRotation => !IsSignedIn ? null : _lastPasswordRotation;

    public bool IsAppLocked => StartupGate.IsLocked;
    public bool PinConfigured => _bridge.ColdStartSnapshot(0).PinConfigured;
    public int PinFailedAttempts => _pinGate.FailedAttempts;
    public int PinLockoutRemainingSeconds => _pinGate.GetRemainingLockoutSeconds();

    public FfiResolvedTheme ActiveTheme => StartupGate.ActiveTheme;
    public IReadOnlyList<FfiItem> HydratedItems => StartupGate.HydratedItems;
    public IReadOnlyList<FfiFolder> HydratedFolders => StartupGate.HydratedFolders;
    public IReadOnlyList<FfiTag> HydratedTags => StartupGate.HydratedTags;
    public FfiItemDetail? SelectedItemDetail => StartupGate.SelectedItemDetail;

    public bool IsVaultUnlocked => _privacyVault.IsVaultUnlocked;
    public bool HasSealedPendingDraft => _privacyVault.HasSealedPendingDraft;
    public PrivacyVaultSetupOutcome? PendingRecoverySetup => (IsAppLocked || !IsVaultUnlocked) ? null : _pendingRecoverySetup;
    public PrivacyVaultRotationOutcome? LastVaultRotationResult => (IsAppLocked || !IsVaultUnlocked) ? null : _lastVaultRotationResult;
    public bool HasIncompleteRemoteRotation => !IsAppLocked && _hasIncompleteRemoteRotation;
    public string? IncompleteRotationWarning => IsAppLocked ? null : _incompleteRotationWarning;

    public string DraftTitle => _workspaceStore?.DraftTitle ?? _draftTitle;
    public string DraftContent => _workspaceStore?.DraftContent ?? _draftContent;
    public bool HasUnsavedChanges => _workspaceStore?.HasUnsavedChanges ?? _hasUnsavedChanges;
    public ConflictNotice? ActiveConflict => _workspaceStore?.ActiveConflict ?? _activeConflict;

    public void ConfigureManualPat(string endpointUrl, string token)
    {
        RequireWorkspaceUnlocked("Workspace must be unlocked before configuring an access token.");
        var normalized = EndpointValidator.NormalizeOrThrow(endpointUrl);
        if (string.IsNullOrWhiteSpace(token))
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "Bearer token must not be empty.");
        }

        ApplySignedInSession(normalized, token.Trim());
    }

    public async Task<AuthSessionResponse> LoginWithPasswordAsync(
        string endpointUrl,
        string username,
        string password,
        string deviceName = "Windows Desktop",
        CancellationToken cancellationToken = default)
    {
        RequireWorkspaceUnlocked("Workspace must be unlocked before signing in.");
        var normalized = EndpointValidator.NormalizeOrThrow(endpointUrl);
        var session = await _authClient.LoginWithPasswordAsync(
            normalized,
            username,
            password,
            deviceName,
            cancellationToken).ConfigureAwait(false);

        ApplySignedInSession(normalized, session.Token);
        return session;
    }

    public async Task LogoutAsync(CancellationToken cancellationToken = default)
    {
        RequireWorkspaceUnlocked("Workspace must be unlocked before signing out.");
        var token = _activeBearerToken ?? _secretStore.ReadString(SecretAccountKeys.BearerToken);
        var endpoint = _endpointUrl ?? ReadPersistedEndpoint();

        lock (_lockStateGate)
        {
            _logoutInFlightCount++;
            _sessionEpoch++;
        }
        OnPropertyChanged(nameof(IsLoggingOut));

        try
        {
            if (!string.IsNullOrWhiteSpace(endpoint) && !string.IsNullOrWhiteSpace(token))
            {
                await _authClient.LogoutAsync(endpoint, token, cancellationToken).ConfigureAwait(false);
            }

            lock (_lockStateGate)
            {
                _sessionEpoch++;
            }
            _activeBearerToken = null;
            _lastCreatedRawToken = null;
            _tokens = [];
            _passkeys = [];
            _lastPasswordRotation = null;
            _secretStore.DeleteSecret(SecretAccountKeys.BearerToken);
            if (_workspaceStore is not null)
            {
                _workspaceStore.ClearSyncConfiguration();
            }
            else
            {
                _bridge.ClearSyncConfigurationState();
            }
        }
        finally
        {
            lock (_lockStateGate)
            {
                _logoutInFlightCount = Math.Max(0, _logoutInFlightCount - 1);
            }
            OnPropertyChanged(nameof(IsLoggingOut));
            RaiseSessionChanged();
        }
    }

    public async Task<PasskeyRegistrationVerifyResponse> RegisterPasskeyAsync(
        string? deviceName = "Windows Hello",
        CancellationToken cancellationToken = default)
    {
        var (endpoint, token) = RequireSignedInCredentials();
        return await _passkeyCoordinator.RegisterAsync(
            endpoint,
            token,
            deviceName,
            cancellationToken).ConfigureAwait(false);
    }

    public async Task<PasskeyLoginVerifyResponse> LoginWithPasskeyAsync(
        string endpointUrl,
        CancellationToken cancellationToken = default)
    {
        RequireWorkspaceUnlocked("Workspace must be unlocked before signing in.");
        var normalized = EndpointValidator.NormalizeOrThrow(endpointUrl);
        var verified = await _passkeyCoordinator.AuthenticateAsync(normalized, cancellationToken).ConfigureAwait(false);
        ApplySignedInSession(normalized, verified.Token);
        return verified;
    }

    public void ClearLastCreatedRawToken()
    {
        if (_lastCreatedRawToken is null)
        {
            return;
        }
        _lastCreatedRawToken = null;
        OnPropertyChanged(nameof(LastCreatedRawToken));
    }

    public async Task<CreatedAuthTokenResponse> CreateScopedTokenAsync(
        string name,
        AuthTokenType tokenType,
        IReadOnlyList<AuthTokenScope> scopes,
        IReadOnlyList<string>? folderScope = null,
        int? expiresInSeconds = null,
        CancellationToken cancellationToken = default)
    {
        var (endpoint, token) = RequireSignedInCredentials();
        var created = await _authClient.CreateScopedTokenAsync(
            endpoint,
            token,
            name,
            tokenType,
            scopes,
            folderScope,
            expiresInSeconds,
            cancellationToken).ConfigureAwait(false);

        _lastCreatedRawToken = created.Token;
        _tokens = await _authClient.ListTokensAsync(endpoint, token, cancellationToken).ConfigureAwait(false);
        OnPropertyChanged(nameof(LastCreatedRawToken));
        OnPropertyChanged(nameof(Tokens));
        return created;
    }

    public async Task<IReadOnlyList<AuthTokenRecord>> RefreshTokensAsync(CancellationToken cancellationToken = default)
    {
        var (endpoint, token) = RequireSignedInCredentials();
        _tokens = await _authClient.ListTokensAsync(endpoint, token, cancellationToken).ConfigureAwait(false);
        OnPropertyChanged(nameof(Tokens));
        return _tokens;
    }

    public async Task RevokeTokenAsync(string tokenId, CancellationToken cancellationToken = default)
    {
        var (endpoint, token) = RequireSignedInCredentials();
        await _authClient.RevokeTokenAsync(endpoint, token, tokenId, cancellationToken).ConfigureAwait(false);
        _tokens = _tokens.Where(t => !string.Equals(t.Id, tokenId, StringComparison.Ordinal)).ToList();
        OnPropertyChanged(nameof(Tokens));
    }

    public async Task<IReadOnlyList<PasskeyRecord>> RefreshPasskeysAsync(CancellationToken cancellationToken = default)
    {
        var (endpoint, token) = RequireSignedInCredentials();
        long startAppEpoch;
        long startSessionEpoch;
        lock (_lockStateGate)
        {
            startAppEpoch = _appLockEpoch;
            startSessionEpoch = _sessionEpoch;
        }

        var fetched = await _authClient.ListPasskeysAsync(endpoint, token, cancellationToken).ConfigureAwait(false);
        IReadOnlyList<PasskeyRecord> result = [];
        await DispatchToUiThreadAsync(() =>
        {
            long currentAppEpoch;
            long currentSessionEpoch;
            lock (_lockStateGate)
            {
                currentAppEpoch = _appLockEpoch;
                currentSessionEpoch = _sessionEpoch;
            }
            if (!IsSignedIn || currentAppEpoch != startAppEpoch || currentSessionEpoch != startSessionEpoch)
            {
                return;
            }
            _passkeys = fetched;
            result = _passkeys;
            OnPropertyChanged(nameof(Passkeys));
        }).ConfigureAwait(false);
        return result;
    }

    public async Task<RevokePasskeyResponse> RevokePasskeyAsync(
        string credentialId,
        CancellationToken cancellationToken = default)
    {
        var (endpoint, token) = RequireSignedInCredentials();
        if (string.IsNullOrWhiteSpace(credentialId))
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "Passkey credential ID must not be empty.");
        }

        var trimmedId = credentialId.Trim();
        long startAppEpoch;
        long startSessionEpoch;
        lock (_lockStateGate)
        {
            startAppEpoch = _appLockEpoch;
            startSessionEpoch = _sessionEpoch;
        }

        var response = await _authClient.RevokePasskeyAsync(endpoint, token, trimmedId, cancellationToken)
            .ConfigureAwait(false);

        await DispatchToUiThreadAsync(() =>
        {
            long currentAppEpoch;
            long currentSessionEpoch;
            lock (_lockStateGate)
            {
                currentAppEpoch = _appLockEpoch;
                currentSessionEpoch = _sessionEpoch;
            }
            if (!IsSignedIn || currentAppEpoch != startAppEpoch || currentSessionEpoch != startSessionEpoch)
            {
                return;
            }
            _passkeys = _passkeys
                .Where(p => !string.Equals(p.CredentialId, trimmedId, StringComparison.Ordinal))
                .ToList();
            OnPropertyChanged(nameof(Passkeys));
        }).ConfigureAwait(false);

        return response;
    }

    public async Task<ChangePasswordResponse> ChangePasswordAsync(
        string currentPassword,
        string newPassword,
        string? confirmNewPassword = null,
        bool revokeOtherSessions = true,
        CancellationToken cancellationToken = default)
    {
        var (endpoint, token) = RequireSignedInCredentials();
        if (string.IsNullOrEmpty(currentPassword))
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "Current password must not be empty.");
        }
        if (currentPassword.Length > 1024)
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "Current password must be at most 1024 characters.");
        }
        if (string.IsNullOrEmpty(newPassword) || newPassword.Length < 8)
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "New password must be at least 8 characters.");
        }
        if (newPassword.Length > 1024)
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "New password must be at most 1024 characters.");
        }
        if (confirmNewPassword is not null && !string.Equals(newPassword, confirmNewPassword, StringComparison.Ordinal))
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "New password and confirmation do not match.");
        }

        long startAppEpoch;
        long startSessionEpoch;
        lock (_lockStateGate)
        {
            startAppEpoch = _appLockEpoch;
            startSessionEpoch = _sessionEpoch;
        }

        var response = await _authClient.ChangePasswordAsync(
            endpoint,
            token,
            new ChangePasswordRequest(currentPassword, newPassword, revokeOtherSessions),
            cancellationToken).ConfigureAwait(false);

        await DispatchToUiThreadAsync(() =>
        {
            long currentAppEpoch;
            long currentSessionEpoch;
            lock (_lockStateGate)
            {
                currentAppEpoch = _appLockEpoch;
                currentSessionEpoch = _sessionEpoch;
            }
            if (!IsSignedIn || currentAppEpoch != startAppEpoch || currentSessionEpoch != startSessionEpoch)
            {
                return;
            }
            _lastPasswordRotation = response;
            OnPropertyChanged(nameof(LastPasswordRotation));
        }).ConfigureAwait(false);

        return response;
    }

    public void BootstrapColdStartGated(uint recentLimit = 100)
    {
        _lastColdStartLimit = recentLimit;
        var snapshot = _bridge.ColdStartSnapshot(recentLimit);
        var requireUnlock = snapshot.PinConfigured;

        StartupGate.ApplyColdStartSnapshot(snapshot, requireUnlock);

        if (requireUnlock)
        {
            lock (_lockStateGate)
            {
                _sessionEpoch++;
            }
            _activeBearerToken = null;
            _lastCreatedRawToken = null;
            _tokens = [];
            _passkeys = [];
            _lastPasswordRotation = null;
            _privacyShield.ApplyLockedShield();
            _workspaceStore?.LockVault();
        }
        else
        {
            _privacyShield.ClearLockedShield();
            LoadCachedSessionIfPresent();
            if (_workspaceStore is not null)
            {
                _workspaceStore.BootstrapColdStart(recentLimit);
                SyncDraftMirrorsFromStore();
            }
        }

        _idleMonitor.RecordActivity();
        RaiseLockAndHydrationChanged();
    }

    public void SetLocalPin(string pin, string? confirmPin = null)
    {
        RequireWorkspaceUnlocked("Workspace must be unlocked before configuring the local PIN.");
        if (string.IsNullOrEmpty(pin))
        {
            throw new ArgumentException("PIN must not be empty.", nameof(pin));
        }
        if (confirmPin is not null && !string.Equals(pin, confirmPin, StringComparison.Ordinal))
        {
            throw new ArgumentException("PIN confirmation does not match.", nameof(confirmPin));
        }

        _bridge.SetLocalPin(pin);
        _pinGate.Reset();
        OnPropertyChanged(nameof(PinConfigured));
        OnPropertyChanged(nameof(PinFailedAttempts));
        OnPropertyChanged(nameof(PinLockoutRemainingSeconds));
    }

    public void LockApp(LockReason reason = LockReason.UserInitiated)
    {
        LockWorkspace(reason);
    }

    public void LockWorkspace(LockReason reason = LockReason.UserInitiated)
    {
        SealDirtyDraftIfNeeded();
        lock (_lockStateGate)
        {
            _appLockEpoch++;
            _vaultLockEpoch++;
            _sessionEpoch++;
        }
        _activeBearerToken = null;
        _lastCreatedRawToken = null;
        _tokens = [];
        _passkeys = [];
        _lastPasswordRotation = null;
        StartupGate.Lock(reason);
        _privacyShield.ApplyLockedShield();
        _privacyVault.LockVault();

        if (_workspaceStore is not null)
        {
            _workspaceStore.LockVault();
            ClearDraftMirrors();
        }

        RaiseSessionChanged();
        RaiseLockAndHydrationChanged();
        RaiseVaultChanged();
        RaiseDraftChanged();
    }

    public bool VerifyPinAndUnlock(string pin)
    {
        var verified = _pinGate.VerifyPin(pin, candidate => _bridge.VerifyLocalPin(candidate));
        OnPropertyChanged(nameof(PinFailedAttempts));
        OnPropertyChanged(nameof(PinLockoutRemainingSeconds));

        if (!verified)
        {
            return false;
        }

        CompleteVerifiedAppUnlock();
        return true;
    }

    public async Task<bool> UnlockWithWindowsHelloAsync(CancellationToken cancellationToken = default)
    {
        var availability = await _windowsHelloProvider.CheckAvailabilityAsync(cancellationToken);
        if (availability != WindowsHelloAvailability.Available)
        {
            return false;
        }

        var status = await _windowsHelloProvider.RequestVerificationAsync(
            "Verify your identity with Windows Hello to unlock Typica.",
            cancellationToken);
        if (status != WindowsHelloVerificationStatus.Verified)
        {
            return false;
        }

        var protectedPassphrase = _secretStore.ReadString(SecretAccountKeys.VaultPassphrase);
        await DispatchToUiThreadAsync(() =>
        {
            _pinGate.Reset();
            OnPropertyChanged(nameof(PinFailedAttempts));
            OnPropertyChanged(nameof(PinLockoutRemainingSeconds));

            if (!string.IsNullOrEmpty(protectedPassphrase) && !_privacyVault.IsVaultUnlocked)
            {
                _privacyVault.UnlockVaultWithPassphrase(protectedPassphrase);
            }

            CompleteVerifiedAppUnlock();
        });
        return true;
    }

    public void ConfigureIdleLockTimeout(TimeSpan? timeout)
    {
        RequireWorkspaceUnlocked("Workspace must be unlocked before configuring the idle lock timeout.");
        _idleMonitor.ConfigureTimeout(timeout);
    }

    public void RecordUserActivity()
    {
        _idleMonitor.RecordActivity();
    }

    public bool EvaluateIdleTimeout()
    {
        if (IsAppLocked)
        {
            return false;
        }
        if (!_idleMonitor.IsExpired())
        {
            return false;
        }

        LockWorkspace(LockReason.IdleTimeout);
        return true;
    }

    public PrivacyVaultSetupOutcome SetupVault(string passphrase)
    {
        RequireWorkspaceUnlocked("Workspace must be unlocked before setting up the Privacy Vault.");
        var outcome = _privacyVault.SetupVault(passphrase);
        SyncStoreAfterVaultStateChange();
        RaiseVaultChanged();
        return outcome;
    }

    public void LockVault()
    {
        SealDirtyDraftIfNeeded();
        lock (_lockStateGate)
        {
            _vaultLockEpoch++;
        }
        _privacyVault.LockVault();
        _workspaceStore?.LockVault();
        ClearDraftMirrors();
        RaiseVaultChanged();
        RaiseDraftChanged();
    }

    public void AcknowledgeRecoveryKeySaved()
    {
        _pendingRecoverySetup = null;
        _deferredRecoverySetupWhileLocked = null;
        RaiseVaultChanged();
    }

    public bool UnlockVaultWithPassphrase(string passphrase)
    {
        if (IsAppLocked)
        {
            return false;
        }
        var ok = _privacyVault.UnlockVaultWithPassphrase(passphrase);
        if (ok)
        {
            PromoteDeferredRotationMaterial();
            RestoreSealedDraftAndRefreshWorkspace();
        }
        RaiseVaultChanged();
        return ok;
    }

    public bool UnlockVaultWithRecoveryKey(string recoveryKey)
    {
        if (IsAppLocked)
        {
            return false;
        }
        var ok = _privacyVault.UnlockVaultWithRecoveryKey(recoveryKey);
        if (ok)
        {
            PromoteDeferredRotationMaterial();
            RestoreSealedDraftAndRefreshWorkspace();
        }
        RaiseVaultChanged();
        return ok;
    }

    public PrivacyVaultSetupOutcome RecoverAndRotateVaultPassphrase(string recoveryKey, string newPassphrase)
    {
        RequireWorkspaceUnlocked("Workspace must be unlocked before recovering or rotating the Privacy Vault.");
        var outcome = _privacyVault.RecoverAndRotateVaultPassphrase(recoveryKey, newPassphrase);
        if (_biometricProtector.HasProtectedVaultPassphrase())
        {
            _biometricProtector.ClearProtectedVaultPassphrase();
        }
        _pendingRecoverySetup = outcome;
        RestoreSealedDraftAndRefreshWorkspace();
        RaiseVaultChanged();
        return outcome;
    }

    public async Task<PrivacyVaultRotationOutcome> RecoverVaultWithRemoteSyncAsync(
        string recoveryKey,
        string newPassphrase,
        CancellationToken cancellationToken = default)
    {
        RequireWorkspaceUnlocked("Workspace must be unlocked before recovering or rotating the Privacy Vault.");
        await _rotationGate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            RequireWorkspaceUnlocked("Workspace must be unlocked before recovering or rotating the Privacy Vault.");

            long startAppEpoch;
            long startVaultEpoch;
            lock (_lockStateGate)
            {
                startAppEpoch = _appLockEpoch;
                startVaultEpoch = _vaultLockEpoch;
            }

            var syncToRemote = _bridge.IsSyncConfigured || _workspaceStore?.HasAttachedSyncCoordinator == true;
            var outcome = await _privacyVault.RecoverVaultWithRemoteSyncAsync(
                recoveryKey,
                newPassphrase,
                syncToRemote: syncToRemote,
                cancellationToken: cancellationToken).ConfigureAwait(false);

            if (_biometricProtector.HasProtectedVaultPassphrase())
            {
                _biometricProtector.ClearProtectedVaultPassphrase();
            }

            await DispatchToUiThreadAsync(() =>
            {
                long endAppEpoch;
                long endVaultEpoch;
                lock (_lockStateGate)
                {
                    endAppEpoch = _appLockEpoch;
                    endVaultEpoch = _vaultLockEpoch;
                }

                var lockedOrRelockedDuringRotation = endAppEpoch != startAppEpoch || endVaultEpoch != startVaultEpoch;

                if (outcome.IncompleteRemoteRotation)
                {
                    _hasIncompleteRemoteRotation = true;
                    _incompleteRotationWarning = BuildIncompleteRotationWarning(outcome);
                }
                else if (outcome.SyncedRemote && outcome.PendingOutbox == 0)
                {
                    _hasIncompleteRemoteRotation = false;
                    _incompleteRotationWarning = null;
                }

                if (IsAppLocked)
                {
                    _privacyVault.LockVault();
                    _workspaceStore?.LockVault();
                    ClearDraftMirrors();
                    _deferredRecoverySetupWhileLocked = outcome.ToSetupOutcome();
                    _deferredRotationResultWhileLocked = outcome;
                }
                else if (lockedOrRelockedDuringRotation)
                {
                    if (_workspaceStore is not null
                        && !_privacyVault.HasSealedPendingDraft
                        && (_workspaceStore.HasUnsavedChanges || _workspaceStore.ActiveConflict is not null))
                    {
                        var liveDraft = new SealedPendingDraft(
                            _workspaceStore.SelectedItemDetail?.Item.Id,
                            _workspaceStore.DraftTitle,
                            _workspaceStore.DraftContent,
                            _workspaceStore.HasUnsavedChanges,
                            _workspaceStore.ActiveConflict);
                        if (_workspaceStore.SelectedItemDetail?.Item.EncryptionMode == FfiEncryptionMode.E2eeV1)
                        {
                            _privacyVault.SealPendingDraftWithPassphrase(liveDraft, newPassphrase, outcome.VaultKdfSalt);
                        }
                        else
                        {
                            _pendingOrdinaryDraft = liveDraft;
                        }
                    }

                    _privacyVault.LockVault();
                    _workspaceStore?.LockVault();
                    ClearDraftMirrors();
                    _pendingRecoverySetup = outcome.ToSetupOutcome();
                    _lastVaultRotationResult = outcome;
                    _workspaceStore?.ApplyRemoteVaultRotationState(
                        outcome.PendingOutbox,
                        outcome.SyncedRemote,
                        outcome.IncompleteRemoteRotation,
                        outcome.PushError);
                }
                else
                {
                    SealedPendingDraft? preservedLiveDraft = null;
                    if (_workspaceStore is not null
                        && !_privacyVault.HasSealedPendingDraft
                        && (_workspaceStore.HasUnsavedChanges || _workspaceStore.ActiveConflict is not null))
                    {
                        preservedLiveDraft = new SealedPendingDraft(
                            _workspaceStore.SelectedItemDetail?.Item.Id,
                            _workspaceStore.DraftTitle,
                            _workspaceStore.DraftContent,
                            _workspaceStore.HasUnsavedChanges,
                            _workspaceStore.ActiveConflict);
                    }

                    _pendingRecoverySetup = outcome.ToSetupOutcome();
                    _lastVaultRotationResult = outcome;
                    RestoreSealedDraftAndRefreshWorkspace();
                    if (preservedLiveDraft is not null)
                    {
                        ApplyRestoredDraft(preservedLiveDraft);
                    }
                    _workspaceStore?.ApplyRemoteVaultRotationState(
                        outcome.PendingOutbox,
                        outcome.SyncedRemote,
                        outcome.IncompleteRemoteRotation,
                        outcome.PushError);
                }

                RaiseVaultChanged();
            }).ConfigureAwait(false);

            return outcome;
        }
        finally
        {
            _rotationGate.Release();
        }
    }

    public async Task<FfiSyncReport> SyncIncompleteVaultRotationAsync(CancellationToken cancellationToken = default)
    {
        RequireWorkspaceUnlocked("Workspace must be unlocked before syncing incomplete vault rotation.");
        if (!_bridge.IsSyncConfigured && _workspaceStore?.HasAttachedSyncCoordinator != true)
        {
            throw new InvalidOperationException("Remote sync is not configured.");
        }

        long startAppEpoch;
        lock (_lockStateGate)
        {
            startAppEpoch = _appLockEpoch;
        }

        try
        {
            var report = _workspaceStore is not null
                ? await _workspaceStore.TriggerSyncStrictAsync(cancellationToken).ConfigureAwait(false)
                : await Task.Run(_bridge.SyncNow, cancellationToken).ConfigureAwait(false);

            await DispatchToUiThreadAsync(() =>
            {
                long currentAppEpoch;
                lock (_lockStateGate)
                {
                    currentAppEpoch = _appLockEpoch;
                }

                if (report.OutboxPending == 0)
                {
                    _hasIncompleteRemoteRotation = false;
                    _incompleteRotationWarning = null;
                    if (_lastVaultRotationResult is { IncompleteRemoteRotation: true } current)
                    {
                        _lastVaultRotationResult = current with
                        {
                            SyncedRemote = true,
                            PendingOutbox = 0,
                            IncompleteRemoteRotation = false,
                            PushError = null
                        };
                    }
                    if (_deferredRotationResultWhileLocked is { IncompleteRemoteRotation: true } deferred)
                    {
                        _deferredRotationResultWhileLocked = deferred with
                        {
                            SyncedRemote = true,
                            PendingOutbox = 0,
                            IncompleteRemoteRotation = false,
                            PushError = null
                        };
                    }
                }
                else
                {
                    _hasIncompleteRemoteRotation = true;
                    _incompleteRotationWarning =
                        $"Local and remote vault credentials rotated, but {report.OutboxPending} rekeyed change(s) remain queued in outbox. Retry Sync to push them.";
                }

                if (!IsAppLocked && currentAppEpoch == startAppEpoch)
                {
                    _workspaceStore?.ApplyRemoteVaultRotationState(
                        report.OutboxPending,
                        syncedRemote: report.OutboxPending == 0,
                        incompleteRemoteRotation: report.OutboxPending > 0,
                        pushError: null);
                }

                RaiseVaultChanged();
            }).ConfigureAwait(false);

            return report;
        }
        catch (Exception ex) when (ex is not OperationCanceledException)
        {
            await DispatchToUiThreadAsync(() =>
            {
                _hasIncompleteRemoteRotation = true;
                _incompleteRotationWarning =
                    $"Local and remote vault credentials rotated, but rekey push failed: {ex.Message}. Rekeyed items remain queued; retry Sync to complete remote rotation.";
                RaiseVaultChanged();
            }).ConfigureAwait(false);
            throw;
        }
    }

    public Task SaveProtectedVaultPassphraseAsync(string passphrase, CancellationToken cancellationToken = default)
    {
        RequireWorkspaceUnlocked("Workspace must be unlocked before protecting a Privacy Vault passphrase.");
        return _biometricProtector.SaveProtectedVaultPassphraseAsync(passphrase, cancellationToken);
    }

    public void SetScreenCaptureExcluded(bool excluded)
    {
        RequireWorkspaceUnlocked("Workspace must be unlocked before changing screen capture exclusion.");
        _privacyShield.SetScreenCaptureExcluded(excluded);
    }

    public void Dispose()
    {
        _privacyVault.Dispose();
    }

    private void CompleteVerifiedAppUnlock()
    {
        _privacyShield.ClearLockedShield();
        LoadCachedSessionIfPresent();

        var snapshot = StartupGate.ReleaseOnVerifiedUnlock(() => _bridge.ColdStartSnapshot(_lastColdStartLimit));
        if (_workspaceStore is not null && snapshot is not null)
        {
            if (!snapshot.VaultConfigured || _privacyVault.IsVaultUnlocked)
            {
                _workspaceStore.BootstrapColdStart(_lastColdStartLimit);
                SyncDraftMirrorsFromStore();
            }
            else
            {
                _workspaceStore.LockVault();
            }
        }

        PromoteDeferredRotationMaterial();

        RestorePendingDraftsAfterUnlock();
        _idleMonitor.RecordActivity();
        RaiseSessionChanged();
        RaiseLockAndHydrationChanged();
        RaiseVaultChanged();
    }

    private void PromoteDeferredRotationMaterial()
    {
        if (_deferredRecoverySetupWhileLocked is not null)
        {
            _pendingRecoverySetup = _deferredRecoverySetupWhileLocked;
            _deferredRecoverySetupWhileLocked = null;
        }
        if (_deferredRotationResultWhileLocked is not null)
        {
            _lastVaultRotationResult = _deferredRotationResultWhileLocked;
            _deferredRotationResultWhileLocked = null;
        }
    }

    private void SyncStoreAfterVaultStateChange()
    {
        if (_workspaceStore is null)
        {
            return;
        }

        if (!IsAppLocked && _privacyVault.IsVaultUnlocked)
        {
            _workspaceStore.BootstrapColdStart(_lastColdStartLimit);
            SyncDraftMirrorsFromStore();
            StartupGate.UpdateHydratedAfterRestore(_bridge.ColdStartSnapshot(_lastColdStartLimit));
        }
    }

    private void RestoreSealedDraftAndRefreshWorkspace()
    {
        if (_workspaceStore is not null && !IsAppLocked)
        {
            _workspaceStore.BootstrapColdStart(_lastColdStartLimit);
            SyncDraftMirrorsFromStore();
            StartupGate.UpdateHydratedAfterRestore(_bridge.ColdStartSnapshot(_lastColdStartLimit));
        }
        RestorePendingDraftsAfterUnlock();
    }

    private void SealDirtyDraftIfNeeded()
    {
        if (IsAppLocked)
        {
            return;
        }

        string? itemId = _workspaceStore?.SelectedItemDetail?.Item.Id;
        var title = DraftTitle;
        var content = DraftContent;
        var unsaved = HasUnsavedChanges;
        var conflict = ActiveConflict;

        if (!unsaved && conflict is null)
        {
            return;
        }

        var selectedItem = _workspaceStore?.SelectedItemDetail?.Item;
        if (selectedItem?.EncryptionMode == FfiEncryptionMode.E2eeV1)
        {
            if (!_privacyVault.IsVaultUnlocked)
            {
                return;
            }

            _draftTitle = title;
            _draftContent = content;
            _hasUnsavedChanges = unsaved;
            _activeConflict = conflict;

            _privacyVault.SealPendingDraft(new SealedPendingDraft(
                itemId,
                title,
                content,
                unsaved,
                conflict));
            return;
        }

        _draftTitle = title;
        _draftContent = content;
        _hasUnsavedChanges = unsaved;
        _activeConflict = conflict;
        _pendingOrdinaryDraft = new SealedPendingDraft(
            itemId,
            title,
            content,
            unsaved,
            conflict);
    }

    private void RestorePendingDraftsAfterUnlock()
    {
        if (IsAppLocked || _workspaceStore?.IsVaultLockedScreenActive == true)
        {
            return;
        }

        if (_privacyVault.IsVaultUnlocked && _privacyVault.HasSealedPendingDraft)
        {
            var restored = _privacyVault.ConsumeUnsealedPendingDraft();
            if (restored is not null)
            {
                ApplyRestoredDraft(restored);
            }
        }

        if (_pendingOrdinaryDraft is { } ordinaryDraft)
        {
            _pendingOrdinaryDraft = null;
            ApplyRestoredDraft(ordinaryDraft);
        }
    }

    private void ApplyRestoredDraft(SealedPendingDraft restored)
    {
        _draftTitle = restored.Title;
        _draftContent = restored.Content;
        _hasUnsavedChanges = restored.HasUnsavedChanges;
        _activeConflict = restored.ActiveConflict;

        _workspaceStore?.RestoreDraftState(
            restored.ItemId,
            restored.Title,
            restored.Content,
            restored.HasUnsavedChanges,
            restored.ActiveConflict);

        RaiseDraftChanged();
    }

    private void SyncDraftMirrorsFromStore()
    {
        if (_workspaceStore is null)
        {
            return;
        }
        _draftTitle = _workspaceStore.DraftTitle;
        _draftContent = _workspaceStore.DraftContent;
        _hasUnsavedChanges = _workspaceStore.HasUnsavedChanges;
        _activeConflict = _workspaceStore.ActiveConflict;
    }

    private void ClearDraftMirrors()
    {
        _draftTitle = string.Empty;
        _draftContent = string.Empty;
        _hasUnsavedChanges = false;
        _activeConflict = null;
    }

    private void ApplySignedInSession(string normalizedEndpoint, string token)
    {
        var credentialsChanged = !string.Equals(_endpointUrl, normalizedEndpoint, StringComparison.OrdinalIgnoreCase)
            || !string.Equals(_activeBearerToken, token, StringComparison.Ordinal);
        lock (_lockStateGate)
        {
            _sessionEpoch++;
        }
        _endpointUrl = normalizedEndpoint;
        _activeBearerToken = token;
        if (credentialsChanged)
        {
            _tokens = [];
            _passkeys = [];
        }
        _lastCreatedRawToken = null;
        _lastPasswordRotation = null;
        _secretStore.SaveString(SecretAccountKeys.BearerToken, token);
        _secretStore.SaveString(SecretAccountKeys.EndpointUrl, normalizedEndpoint);
        ConfigureSyncSession(normalizedEndpoint, token);
        RaiseSessionChanged();
    }

    private void LoadCachedSessionIfPresent()
    {
        var token = _secretStore.ReadString(SecretAccountKeys.BearerToken);
        if (!string.IsNullOrWhiteSpace(token))
        {
            _activeBearerToken = token;
        }
        if (string.IsNullOrWhiteSpace(_endpointUrl))
        {
            _endpointUrl = ReadPersistedEndpoint();
        }
        if (!string.IsNullOrWhiteSpace(_endpointUrl) && !string.IsNullOrWhiteSpace(_activeBearerToken))
        {
            ConfigureSyncSession(_endpointUrl, _activeBearerToken);
        }
    }

    private void ConfigureSyncSession(string normalizedEndpoint, string token)
    {
        var deviceId = ReadPersistedStringConfig(DeviceIdConfigKey);
        var config = new WorkspaceSyncConfiguration(normalizedEndpoint, token, deviceId);
        if (_workspaceStore is not null)
        {
            _workspaceStore.ConfigureSync(config);
        }
        else
        {
            _bridge.ConfigureSync(config);
        }
    }

    private string? ReadPersistedEndpoint()
    {
        var candidate = _secretStore.ReadString(SecretAccountKeys.EndpointUrl);
        return EndpointValidator.TryNormalize(candidate);
    }

    private string? ReadPersistedStringConfig(string key)
    {
        var raw = _bridge.GetConfig(key);
        if (string.IsNullOrWhiteSpace(raw))
        {
            return null;
        }
        try
        {
            var decoded = JsonSerializer.Deserialize<string>(raw);
            return string.IsNullOrWhiteSpace(decoded) ? null : decoded.Trim();
        }
        catch (JsonException)
        {
            var fallback = raw.Trim().Trim('"');
            return string.IsNullOrWhiteSpace(fallback) ? null : fallback;
        }
    }

    private Task DispatchToUiThreadAsync(Action action)
    {
        if (_uiDispatcher is not null)
        {
            return _uiDispatcher(action);
        }
        action();
        return Task.CompletedTask;
    }

    private void RequireWorkspaceUnlocked(string message)
    {
        if (IsAppLocked)
        {
            throw new InvalidOperationException(message);
        }
    }

    private (string Endpoint, string BearerToken) RequireSignedInCredentials()
    {
        if (IsAppLocked)
        {
            throw new AuthFlowException(AuthErrorKind.NotSignedIn, "Workspace must be unlocked before authenticating network operations.");
        }
        if (IsLoggingOut || string.IsNullOrWhiteSpace(_endpointUrl) || string.IsNullOrWhiteSpace(_activeBearerToken))
        {
            throw new AuthFlowException(AuthErrorKind.NotSignedIn, "Sign in to Typica before managing passkeys or tokens.");
        }
        return (_endpointUrl, _activeBearerToken);
    }

    private void RaiseSessionChanged()
    {
        OnPropertyChanged(nameof(IsSignedIn));
        OnPropertyChanged(nameof(EndpointUrl));
        OnPropertyChanged(nameof(LastCreatedRawToken));
        OnPropertyChanged(nameof(Tokens));
        OnPropertyChanged(nameof(Passkeys));
        OnPropertyChanged(nameof(LastPasswordRotation));
    }

    private void RaiseLockAndHydrationChanged()
    {
        OnPropertyChanged(nameof(IsAppLocked));
        OnPropertyChanged(nameof(PinConfigured));
        OnPropertyChanged(nameof(PinFailedAttempts));
        OnPropertyChanged(nameof(PinLockoutRemainingSeconds));
        OnPropertyChanged(nameof(ActiveTheme));
        OnPropertyChanged(nameof(HydratedItems));
        OnPropertyChanged(nameof(HydratedFolders));
        OnPropertyChanged(nameof(HydratedTags));
        OnPropertyChanged(nameof(SelectedItemDetail));
    }

    private static string BuildIncompleteRotationWarning(PrivacyVaultRotationOutcome outcome)
    {
        var baseWarning = outcome.PendingOutbox > 0
            ? $"Local and remote vault credentials rotated, but {outcome.PendingOutbox} rekeyed change(s) failed to push to the server."
            : "Local and remote vault credentials rotated, but remote item rekey push did not finish cleanly.";
        return string.IsNullOrWhiteSpace(outcome.PushError)
            ? $"{baseWarning} Save your new recovery key and run Sync Now to push queued items."
            : $"{baseWarning} ({outcome.PushError}). Save your new recovery key and run Sync Now to finish.";
    }

    private void RaiseVaultChanged()
    {
        OnPropertyChanged(nameof(IsVaultUnlocked));
        OnPropertyChanged(nameof(HasSealedPendingDraft));
        OnPropertyChanged(nameof(PendingRecoverySetup));
        OnPropertyChanged(nameof(LastVaultRotationResult));
        OnPropertyChanged(nameof(HasIncompleteRemoteRotation));
        OnPropertyChanged(nameof(IncompleteRotationWarning));
    }

    private void RaiseDraftChanged()
    {
        OnPropertyChanged(nameof(DraftTitle));
        OnPropertyChanged(nameof(DraftContent));
        OnPropertyChanged(nameof(HasUnsavedChanges));
        OnPropertyChanged(nameof(ActiveConflict));
    }

    private void OnPropertyChanged([CallerMemberName] string? propertyName = null)
    {
        PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(propertyName));
    }
}

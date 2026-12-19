using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Typica.App.Security;
using Typica.Core;
using Typica.Core.Security;
using WinRT.Interop;

namespace Typica.App;

public sealed partial class MainWindow
{
    private WorkspaceSecurityCoordinator? _securityCoordinator;
    private LockScreenOverlay? _lockScreenOverlay;
    private Win32WindowPrivacyShield? _windowPrivacyShield;
    private DispatcherQueueTimer? _securityTimer;
    private SecurityCenterControl? _activeSecurityCenterControl;
    private ContentDialog? _activeSecurityCenterDialog;
    private string? _lockStatusMessage;

    public event EventHandler? AppUnlocked;

    public bool IsAppLocked => _securityCoordinator?.IsAppLocked == true;
    public string? ActiveBearerToken => _securityCoordinator?.ActiveBearerToken;
    public string? TrustedSyncEndpointUrl => _securityCoordinator?.EndpointUrl;

    public WorkspaceSecurityCoordinator EnsureSecurityCoordinator(string? configDirectory = null)
    {
        if (_securityCoordinator is not null)
        {
            return _securityCoordinator;
        }

        var localDir = ResolveSecurityConfigDirectory(configDirectory);

        EnsureLockOverlayAttached();
        var hwndProvider = new Func<IntPtr>(() => _isClosed ? IntPtr.Zero : WindowNative.GetWindowHandle(this));

        _windowPrivacyShield = new Win32WindowPrivacyShield(
            hwndProvider,
            WorkspaceContentGrid,
            _lockScreenOverlay,
            DispatcherQueue);

        var secretStore = new CredentialLockerSecretStore(
            Path.Combine(localDir, "secrets"),
            _bridge.WorkspaceIdentifier);
        var helloProvider = new WindowsHelloProvider(hwndProvider);
        var webAuthnProvider = new WindowsWebAuthnProvider(hwndProvider);
        var pinRateLimitStore = new FilePinRateLimitStore(localDir);
        var recoveryStore = new FileVaultRecoveryStore(localDir);

        _securityCoordinator = new WorkspaceSecurityCoordinator(
            _bridge,
            _store,
            secretStore,
            authClient: new TypicaAuthApiClient(),
            webAuthnProvider: webAuthnProvider,
            windowsHelloProvider: helloProvider,
            pinRateLimitStore: pinRateLimitStore,
            recoveryStateStore: recoveryStore,
            envelopeStore: new InMemoryVaultEnvelopeStore(),
            privacyShield: _windowPrivacyShield,
            uiDispatcher: DispatchToUiThreadAsync);

        _securityCoordinator.PropertyChanged += (_, e) =>
        {
            DispatchToUiThread(() =>
            {
                if (_securityCoordinator.IsAppLocked)
                {
                    _syncCoordinator.CancelWatchLoop();
                    DismissDialogsOnLock();
                    _layout.ResetNavigationAndFocusState();
                }
                else if (e.PropertyName == nameof(WorkspaceSecurityCoordinator.IsSignedIn)
                         && !_securityCoordinator.IsSignedIn)
                {
                    _syncCoordinator.ClearConfiguration();
                }
                RefreshLockOverlayVisuals();
                if (e.PropertyName is nameof(WorkspaceSecurityCoordinator.IsAppLocked)
                    or nameof(WorkspaceSecurityCoordinator.IsVaultUnlocked)
                    or nameof(WorkspaceSecurityCoordinator.ActiveTheme))
                {
                    RefreshAllViews();
                    if (e.PropertyName == nameof(WorkspaceSecurityCoordinator.IsAppLocked)
                        && !_securityCoordinator.IsAppLocked)
                    {
                        AppUnlocked?.Invoke(this, EventArgs.Empty);
                    }
                }
            });
        };

        RootGrid.AddHandler(
            UIElement.PointerPressedEvent,
            new PointerEventHandler((_, _) => _securityCoordinator?.RecordUserActivity()),
            handledEventsToo: true);
        RootGrid.AddHandler(
            UIElement.KeyDownEvent,
            new KeyEventHandler((_, _) => _securityCoordinator?.RecordUserActivity()),
            handledEventsToo: true);

        Activated += (_, _) =>
        {
            if (!_isClosed && _securityCoordinator?.IsAppLocked == true)
            {
                _windowPrivacyShield?.ApplyLockedShield();
            }
        };

        _securityTimer = DispatcherQueue.CreateTimer();
        _securityTimer.Interval = TimeSpan.FromSeconds(1);
        _securityTimer.Tick += (_, _) =>
        {
            if (_isClosed || _securityCoordinator is null)
            {
                return;
            }
            if (_securityCoordinator.EvaluateIdleTimeout())
            {
                RefreshLockOverlayVisuals();
                RefreshAllViews();
            }
        };
        _securityTimer.Start();

        Closed += (_, _) =>
        {
            _securityTimer?.Stop();
            DismissDialogsOnLock();
            _securityCoordinator?.Dispose();
        };

        return _securityCoordinator;
    }

    public void InitializeSecuritySupport(string? configDirectory = null)
    {
        var coordinator = EnsureSecurityCoordinator(configDirectory);
        coordinator.BootstrapColdStartGated();
        RefreshLockOverlayVisuals();
        RefreshAllViews();
    }

    public async Task OpenSecurityCenterAsync()
    {
        if (_dialogOpen || _isClosed || IsAppLocked || RootGrid.XamlRoot is null)
        {
            return;
        }

        _dialogOpen = true;
        SecurityCenterControl? control = null;
        try
        {
            var coordinator = EnsureSecurityCoordinator();
            control = new SecurityCenterControl(coordinator);
            control.LockWorkspaceRequested += (_, _) => DismissDialogsOnLock();
            var dialog = new ContentDialog
            {
                Title = "Security Center",
                Content = control,
                CloseButtonText = "Close",
                XamlRoot = RootGrid.XamlRoot
            };
            _activeSecurityCenterControl = control;
            _activeSecurityCenterDialog = dialog;
            await dialog.ShowAsync();
        }
        finally
        {
            control?.ClearSensitiveState();
            control?.Detach();
            _securityCoordinator?.ClearLastCreatedRawToken();
            _activeSecurityCenterControl = null;
            _activeSecurityCenterDialog = null;
            _dialogOpen = false;
            RefreshLockOverlayVisuals();
            RefreshAllViews();
        }
    }

    private void DismissDialogsOnLock()
    {
        _activeSecurityCenterControl?.ClearSensitiveState();
        _activeSecurityCenterControl?.Detach();
        _activeShareControl?.Detach();
        _activeExportControl?.Detach();
        _activeGraphControl?.Detach();
        _activeOrganizationControl?.Detach();
        _activeKeymapStudioControl?.Detach();
        _store.CancelGraphLoad(resetSnapshot: true);
        _securityCoordinator?.ClearLastCreatedRawToken();
        TryHideDialog(_activeSecurityCenterDialog);
        TryHideDialog(_activeShareDialog);
        TryHideDialog(_activeExportDialog);
        TryHideDialog(_activeThemeStudioDialog);
        TryHideDialog(_activeGraphDialog);
        TryHideDialog(_activeOrganizationDialog);
        TryHideDialog(_activeKeymapStudioDialog);
        TryHideDialog(_activeModalDialog);
        _layout.CloseShareDialog();
        _layout.CloseExportDialog();
        _layout.CloseGraphDialog();
        _layout.CloseOrganizationDialog();
        _layout.CloseKeymapStudioDialog();
    }

    private static void TryHideDialog(ContentDialog? dialog)
    {
        if (dialog is null)
        {
            return;
        }
        try
        {
            dialog.Hide();
        }
        catch (Exception)
        {
        }
    }

    private string ResolveSecurityConfigDirectory(string? configDirectory)
    {
        if (!string.IsNullOrWhiteSpace(configDirectory))
        {
            return Path.GetFullPath(configDirectory);
        }
        if (!_bridge.WorkspaceIdentifier.StartsWith("memory:", StringComparison.Ordinal))
        {
            var dbDir = Path.GetDirectoryName(_bridge.WorkspaceIdentifier);
            if (!string.IsNullOrWhiteSpace(dbDir))
            {
                return Path.Combine(dbDir, "config");
            }
        }
        return TypicaWorkspaceBridge.DefaultStorageLocations().ConfigDirectory;
    }

    private void EnsureLockOverlayAttached()
    {
        if (_lockScreenOverlay is not null)
        {
            return;
        }

        _lockScreenOverlay = new LockScreenOverlay();
        Grid.SetRow(_lockScreenOverlay, 0);
        Grid.SetRowSpan(_lockScreenOverlay, 2);
        RootGrid.Children.Add(_lockScreenOverlay);

        _lockScreenOverlay.PinUnlockRequested += (_, pin) =>
        {
            if (_securityCoordinator is null)
            {
                return;
            }
            try
            {
                if (_securityCoordinator.VerifyPinAndUnlock(pin))
                {
                    _lockStatusMessage = null;
                }
                else
                {
                    _lockStatusMessage = "Incorrect PIN.";
                }
            }
            catch (PinLockoutException ex)
            {
                _lockStatusMessage = ex.Message;
            }
            RefreshLockOverlayVisuals();
        };

        _lockScreenOverlay.WindowsHelloUnlockRequested += async (_, _) =>
        {
            if (_securityCoordinator is null)
            {
                return;
            }
            try
            {
                var ok = await _securityCoordinator.UnlockWithWindowsHelloAsync();
                DispatchToUiThread(() =>
                {
                    _lockStatusMessage = ok ? null : "Windows Hello verification did not complete.";
                    RefreshLockOverlayVisuals();
                });
            }
            catch (Exception ex)
            {
                DispatchToUiThread(() =>
                {
                    _lockStatusMessage = ex.Message;
                    RefreshLockOverlayVisuals();
                });
            }
        };
    }

    private void RefreshLockOverlayVisuals()
    {
        if (_lockScreenOverlay is null || _securityCoordinator is null)
        {
            return;
        }

        _lockScreenOverlay.UpdateState(
            _securityCoordinator.IsAppLocked,
            _securityCoordinator.StartupGate.CurrentReason,
            _securityCoordinator.PinFailedAttempts,
            _securityCoordinator.PinLockoutRemainingSeconds,
            _lockStatusMessage);
    }
}

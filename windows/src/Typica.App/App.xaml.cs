using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.Windows.AppLifecycle;
using Typica.App.Share;
using Typica.Core;
using Windows.Graphics;

namespace Typica.App;

public sealed partial class App : Application
{
    private TypicaWorkspaceBridge? _bridge;
    private SyncHubCoordinator? _syncCoordinator;
    private WorkspaceStore? _store;
    private MainWindow? _window;
    private Window? _shareWindow;
    private Task? _activeShareTask;

    public App()
    {
        InitializeComponent();
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        var locations = TypicaWorkspaceBridge.DefaultStorageLocations();
        _bridge = TypicaWorkspaceBridge.Open(locations);

        if (TryGetShareTargetActivationArgs() is { } shareArgs)
        {
            LaunchShareTargetWindow(shareArgs);
            return;
        }

        _syncCoordinator = new SyncHubCoordinator(_bridge);
        _store = new WorkspaceStore(_bridge, _syncCoordinator);

        var layout = new WorkspaceLayoutState(1320);
        _window = new MainWindow(_bridge, _store, layout, _syncCoordinator, locations.ConfigDirectory);
        _window.AppUnlocked += OnWindowAppUnlocked;
        _window.Closed += OnWindowClosed;
        _window.Activate();

        if (!_window.IsAppLocked)
        {
            _window.DispatcherQueue.TryEnqueue(StartDeferredBackgroundSync);
        }
    }

    private static Windows.ApplicationModel.Activation.ShareTargetActivatedEventArgs? TryGetShareTargetActivationArgs()
    {
        try
        {
            var activationArgs = AppInstance.GetCurrent().GetActivatedEventArgs();
            if (activationArgs.Kind == ExtendedActivationKind.ShareTarget
                && activationArgs.Data is Windows.ApplicationModel.Activation.ShareTargetActivatedEventArgs shareArgs)
            {
                return shareArgs;
            }
        }
        catch
        {
        }
        return null;
    }

    private void LaunchShareTargetWindow(Windows.ApplicationModel.Activation.ShareTargetActivatedEventArgs shareArgs)
    {
        if (_bridge is null)
        {
            return;
        }

        var page = new ShareTargetPage();
        var handler = new ShareTargetHandler(_bridge);
        page.AttachHandler(handler);

        var shareWindow = new Window
        {
            Title = "Share to Typica",
            Content = page
        };
        shareWindow.AppWindow.Resize(new SizeInt32(560, 520));
        shareWindow.Closed += OnShareWindowClosed;
        _shareWindow = shareWindow;
        shareWindow.Activate();

        _activeShareTask = DispatchShareOperationAsync(handler, shareArgs.ShareOperation, page);
    }

    private static async Task DispatchShareOperationAsync(
        ShareTargetHandler handler,
        Windows.ApplicationModel.DataTransfer.ShareTarget.ShareOperation operation,
        ShareTargetPage page)
    {
        try
        {
            var results = await handler.HandleShareOperationAsync(operation);
            page.SetStatus(results.Count == 0
                ? "No supported share payloads found."
                : $"Saved {results.Count} shared item(s) to Typica.");
        }
        catch (Exception ex)
        {
            page.SetStatus($"Share failed: {ex.Message}");
        }
    }

    private async void OnShareWindowClosed(object sender, WindowEventArgs args)
    {
        if (_activeShareTask is not null)
        {
            try
            {
                await _activeShareTask.ConfigureAwait(false);
            }
            catch
            {
            }
        }
        _shareWindow = null;
        _bridge?.Dispose();
    }

    private void OnWindowAppUnlocked(object? sender, EventArgs e)
    {
        _window?.DispatcherQueue.TryEnqueue(StartDeferredBackgroundSync);
    }

    private void StartDeferredBackgroundSync()
    {
        if (_bridge is null || _store is null || _syncCoordinator is null || _window?.IsAppLocked == true)
        {
            return;
        }

        var endpointRaw = _window?.TrustedSyncEndpointUrl;
        if (string.IsNullOrWhiteSpace(endpointRaw))
        {
            return;
        }

        var normalized = EndpointValidator.TryNormalize(endpointRaw);
        if (normalized is null)
        {
            return;
        }

        var token = _window?.ActiveBearerToken;
        var deviceId = TryReadStringConfig(_bridge, "sync.device_id");
        _store.ConfigureSync(new WorkspaceSyncConfiguration(normalized, token, deviceId));
        _ = _store.TriggerBackgroundSyncAsync();
        _ = _store.StartBackgroundWatchLoopAsync();
    }

    private static string? TryReadStringConfig(TypicaWorkspaceBridge bridge, string key)
    {
        var raw = bridge.GetConfig(key);
        if (string.IsNullOrWhiteSpace(raw))
        {
            return null;
        }
        try
        {
            return JsonSerializer.Deserialize<string>(raw);
        }
        catch (JsonException)
        {
            return null;
        }
    }

    private async void OnWindowClosed(object sender, WindowEventArgs args)
    {
        if (_store is not null)
        {
            await _store.DisposeAsync().ConfigureAwait(false);
        }
        if (_syncCoordinator is not null)
        {
            await _syncCoordinator.DisposeAsync().ConfigureAwait(false);
        }
        _bridge?.Dispose();
    }
}

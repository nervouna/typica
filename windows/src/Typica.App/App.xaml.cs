using System.Text.Json;
using Microsoft.UI.Xaml;
using Typica.Core;

namespace Typica.App;

public sealed partial class App : Application
{
    private TypicaWorkspaceBridge? _bridge;
    private SyncHubCoordinator? _syncCoordinator;
    private WorkspaceStore? _store;
    private MainWindow? _window;

    public App()
    {
        InitializeComponent();
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        var locations = TypicaWorkspaceBridge.DefaultStorageLocations();
        _bridge = TypicaWorkspaceBridge.Open(locations);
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

        var endpointRaw = TryReadStringConfig(_bridge, "sync.endpoint");
        if (string.IsNullOrWhiteSpace(endpointRaw))
        {
            return;
        }

        var normalized = EndpointValidator.TryNormalize(endpointRaw);
        if (normalized is null)
        {
            return;
        }

        var token = _window?.ActiveBearerToken ?? TryReadStringConfig(_bridge, "sync.bearer_token");
        var deviceId = TryReadStringConfig(_bridge, "sync.device_id");
        _store.ConfigureSync(new WorkspaceSyncConfiguration(normalized, token, deviceId));
        _ = _store.TriggerBackgroundSyncAsync();
        _ = _syncCoordinator.StartLiveUpdatesAsync();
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
        if (_syncCoordinator is not null)
        {
            await _syncCoordinator.DisposeAsync().ConfigureAwait(false);
        }
        _bridge?.Dispose();
    }
}

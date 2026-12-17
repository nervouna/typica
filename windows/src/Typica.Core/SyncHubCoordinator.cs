using Typica.Core.Ffi;

namespace Typica.Core;

public sealed class SyncHubCoordinator : IAsyncDisposable
{
    private readonly TypicaWorkspaceBridge _bridge;
    private readonly Func<FfiSyncReport> _syncAction;
    private readonly Func<ulong?, ulong?, bool, FfiWatchReport> _watchAction;
    private readonly SemaphoreSlim _syncGate = new(1, 1);
    private readonly SemaphoreSlim _watchGate = new(1, 1);
    private readonly object _lifecycleLock = new();
    private WorkspaceSyncConfiguration? _configuration;
    private CancellationTokenSource? _watchCts;
    private Task? _watchLoopTask;
    private bool _disposed;

    public SyncHubCoordinator(
        TypicaWorkspaceBridge bridge,
        Func<FfiSyncReport>? syncAction = null,
        Func<ulong?, ulong?, bool, FfiWatchReport>? watchAction = null)
    {
        _bridge = bridge ?? throw new ArgumentNullException(nameof(bridge));
        _syncAction = syncAction ?? bridge.SyncNow;
        _watchAction = watchAction ?? ((maxEvents, timeoutSecs, pullOnly) =>
            bridge.WatchSyncOnce(maxEvents, timeoutSecs, pullOnly));
    }

    public WorkspaceSyncConfiguration? CurrentConfiguration => _configuration;

    public bool IsLiveConnected { get; private set; }

    public bool IsWatching { get; private set; }

    public FfiWatchReport? LastWatchReport { get; private set; }

    public event Action<FfiSyncReport>? SyncCompleted;

    public event Action<Exception>? SyncFailed;

    public event Action<FfiWatchReport>? WatchCompleted;

    public event Action<Exception>? WatchFailed;

    public WorkspaceSyncConfiguration Configure(WorkspaceSyncConfiguration configuration)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        ArgumentNullException.ThrowIfNull(configuration);

        var normalizedUrl = EndpointValidator.NormalizeOrThrow(configuration.BaseUrl);
        _ = EndpointValidator.BuildWebSocketUri(normalizedUrl);
        var normalized = configuration with { BaseUrl = normalizedUrl };
        _bridge.ConfigureSync(normalized);
        _configuration = normalized;
        return normalized;
    }

    public void ClearConfiguration()
    {
        _configuration = null;
        LastWatchReport = null;
        CancelWatchLoop();
    }

    public async Task<FfiSyncReport> TriggerSyncAsync(CancellationToken cancellationToken = default)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        await _syncGate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            var report = await Task.Run(_syncAction, cancellationToken).ConfigureAwait(false);
            if (!_disposed && _configuration is not null && !cancellationToken.IsCancellationRequested)
            {
                SyncCompleted?.Invoke(report);
            }
            return report;
        }
        catch (Exception ex) when (ex is not OperationCanceledException)
        {
            if (!_disposed && _configuration is not null && !cancellationToken.IsCancellationRequested)
            {
                SyncFailed?.Invoke(ex);
            }
            throw;
        }
        finally
        {
            _syncGate.Release();
        }
    }

    public async Task<FfiWatchReport> WatchOnceAsync(
        ulong? maxEvents = null,
        ulong? timeoutSecs = 15,
        bool pullOnly = false,
        CancellationToken cancellationToken = default)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        if (_configuration is null)
        {
            throw new InvalidOperationException("Sync endpoint has not been configured.");
        }

        await _watchGate.WaitAsync(cancellationToken).ConfigureAwait(false);
        var setWatching = false;
        lock (_lifecycleLock)
        {
            if (!IsWatching)
            {
                IsWatching = true;
                setWatching = true;
            }
        }

        try
        {
            var inFlight = Task.Run(() =>
            {
                try
                {
                    return _watchAction(maxEvents, timeoutSecs, pullOnly);
                }
                finally
                {
                    try
                    {
                        _watchGate.Release();
                    }
                    catch (ObjectDisposedException)
                    {
                    }
                }
            }, CancellationToken.None);

            var report = await inFlight.WaitAsync(cancellationToken).ConfigureAwait(false);
            if (!_disposed && _configuration is not null && !cancellationToken.IsCancellationRequested)
            {
                LastWatchReport = report;
                WatchCompleted?.Invoke(report);
            }
            return report;
        }
        catch (Exception ex) when (ex is not OperationCanceledException)
        {
            if (!_disposed && _configuration is not null && !cancellationToken.IsCancellationRequested)
            {
                WatchFailed?.Invoke(ex);
            }
            throw;
        }
        finally
        {
            if (setWatching)
            {
                lock (_lifecycleLock)
                {
                    if (_watchCts is null)
                    {
                        IsWatching = false;
                    }
                }
            }
        }
    }

    public async Task StartWatchLoopAsync(
        ulong? maxEvents = 10,
        ulong? timeoutSecs = 15,
        bool pullOnly = false,
        TimeSpan? reconnectBaseDelay = null,
        TimeSpan? reconnectMaxDelay = null,
        CancellationToken cancellationToken = default)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        if (_configuration is null)
        {
            throw new InvalidOperationException("Sync endpoint has not been configured.");
        }

        await StopWatchLoopAsync().ConfigureAwait(false);
        if (_disposed || _configuration is null || cancellationToken.IsCancellationRequested)
        {
            return;
        }

        var baseDelay = reconnectBaseDelay is { } b && b >= TimeSpan.FromMilliseconds(10)
            ? b
            : TimeSpan.FromSeconds(1);
        var maxDelay = reconnectMaxDelay is { } m && m >= baseDelay
            ? m
            : TimeSpan.FromSeconds(30) >= baseDelay ? TimeSpan.FromSeconds(30) : baseDelay;

        var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        var token = cts.Token;

        lock (_lifecycleLock)
        {
            if (_disposed || _configuration is null || token.IsCancellationRequested)
            {
                cts.Dispose();
                return;
            }

            _watchCts = cts;
            IsWatching = true;
            IsLiveConnected = true;
            _watchLoopTask = Task.Run(
                () => RunWatchLoopAsync(cts, token, maxEvents, timeoutSecs, pullOnly, baseDelay, maxDelay),
                CancellationToken.None);
        }
    }

    public void CancelWatchLoop()
    {
        CancellationTokenSource? cts;
        lock (_lifecycleLock)
        {
            cts = _watchCts;
            IsWatching = false;
            IsLiveConnected = false;
        }

        if (cts is not null)
        {
            try
            {
                cts.Cancel();
            }
            catch (ObjectDisposedException)
            {
            }
        }
    }

    public async Task StopWatchLoopAsync()
    {
        CancellationTokenSource? cts;
        Task? loopTask;
        lock (_lifecycleLock)
        {
            cts = _watchCts;
            _watchCts = null;
            loopTask = _watchLoopTask;
            _watchLoopTask = null;
            IsWatching = false;
            IsLiveConnected = false;
        }

        if (cts is not null)
        {
            try
            {
                await cts.CancelAsync().ConfigureAwait(false);
            }
            catch (ObjectDisposedException)
            {
            }
        }

        if (loopTask is not null)
        {
            try
            {
                await loopTask.ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
            }
            catch
            {
            }
        }

        cts?.Dispose();
    }

    public Task StartLiveUpdatesAsync(CancellationToken cancellationToken = default) =>
        StartWatchLoopAsync(
            maxEvents: 10,
            timeoutSecs: 15,
            pullOnly: false,
            cancellationToken: cancellationToken);

    public Task StopLiveUpdatesAsync() => StopWatchLoopAsync();

    private async Task RunWatchLoopAsync(
        CancellationTokenSource ownedCts,
        CancellationToken token,
        ulong? maxEvents,
        ulong? timeoutSecs,
        bool pullOnly,
        TimeSpan baseDelay,
        TimeSpan maxDelay)
    {
        var backoff = baseDelay;
        try
        {
            while (!token.IsCancellationRequested && !_disposed && _configuration is not null)
            {
                try
                {
                    var report = await WatchOnceAsync(maxEvents, timeoutSecs, pullOnly, token).ConfigureAwait(false);
                    backoff = baseDelay;
                    if (report.Reconnects > 0
                        && report.EventsReceived == 0
                        && report.PullsRun == 0
                        && report.PushesRun == 0)
                    {
                        await Task.Delay(baseDelay, token).ConfigureAwait(false);
                    }
                }
                catch (OperationCanceledException)
                {
                    break;
                }
                catch
                {
                    if (token.IsCancellationRequested || _disposed || _configuration is null)
                    {
                        break;
                    }
                    try
                    {
                        await Task.Delay(backoff, token).ConfigureAwait(false);
                    }
                    catch (OperationCanceledException)
                    {
                        break;
                    }
                    var doubled = TimeSpan.FromMilliseconds(backoff.TotalMilliseconds * 2);
                    backoff = doubled <= maxDelay ? doubled : maxDelay;
                }
            }
        }
        finally
        {
            var shouldDispose = false;
            lock (_lifecycleLock)
            {
                if (ReferenceEquals(_watchCts, ownedCts))
                {
                    _watchCts = null;
                    _watchLoopTask = null;
                    IsWatching = false;
                    IsLiveConnected = false;
                    shouldDispose = true;
                }
            }
            if (shouldDispose)
            {
                ownedCts.Dispose();
            }
        }
    }

    public async ValueTask DisposeAsync()
    {
        if (_disposed)
        {
            return;
        }
        _disposed = true;
        await StopWatchLoopAsync().ConfigureAwait(false);
        _syncGate.Dispose();
        _watchGate.Dispose();
    }
}

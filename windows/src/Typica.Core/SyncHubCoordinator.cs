using System.Net.WebSockets;
using System.Text;
using Typica.Core.Ffi;

namespace Typica.Core;

public sealed class SyncHubCoordinator : IAsyncDisposable
{
    private readonly TypicaWorkspaceBridge _bridge;
    private readonly Func<FfiSyncReport> _syncAction;
    private readonly SemaphoreSlim _syncGate = new(1, 1);
    private WorkspaceSyncConfiguration? _configuration;
    private CancellationTokenSource? _wsCts;
    private Task? _wsLoopTask;
    private bool _disposed;

    public SyncHubCoordinator(TypicaWorkspaceBridge bridge, Func<FfiSyncReport>? syncAction = null)
    {
        _bridge = bridge ?? throw new ArgumentNullException(nameof(bridge));
        _syncAction = syncAction ?? bridge.SyncNow;
    }

    public WorkspaceSyncConfiguration? CurrentConfiguration => _configuration;

    public bool IsLiveConnected { get; private set; }

    public event Action<FfiSyncReport>? SyncCompleted;

    public event Action<Exception>? SyncFailed;

    public WorkspaceSyncConfiguration Configure(WorkspaceSyncConfiguration configuration)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        ArgumentNullException.ThrowIfNull(configuration);

        var normalizedUrl = EndpointValidator.NormalizeOrThrow(configuration.BaseUrl);
        var normalized = configuration with { BaseUrl = normalizedUrl };
        _bridge.ConfigureSync(normalized);
        _configuration = normalized;
        return normalized;
    }

    public async Task<FfiSyncReport> TriggerSyncAsync(CancellationToken cancellationToken = default)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        await _syncGate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            var report = await Task.Run(_syncAction, cancellationToken).ConfigureAwait(false);
            SyncCompleted?.Invoke(report);
            return report;
        }
        catch (Exception ex) when (ex is not OperationCanceledException)
        {
            SyncFailed?.Invoke(ex);
            throw;
        }
        finally
        {
            _syncGate.Release();
        }
    }

    public async Task StartLiveUpdatesAsync(CancellationToken cancellationToken = default)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        var config = _configuration ?? throw new InvalidOperationException("Sync endpoint has not been configured.");

        await StopLiveUpdatesAsync().ConfigureAwait(false);
        var wsUri = EndpointValidator.BuildWebSocketUri(config.BaseUrl);
        var cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        _wsCts = cts;

        _wsLoopTask = Task.Run(() => RunWebSocketLoopAsync(wsUri, config.BearerToken, cts.Token), cts.Token);
    }

    public async Task StopLiveUpdatesAsync()
    {
        if (_wsCts is not null)
        {
            await _wsCts.CancelAsync().ConfigureAwait(false);
            _wsCts.Dispose();
            _wsCts = null;
        }

        if (_wsLoopTask is not null)
        {
            try
            {
                await _wsLoopTask.ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
            }
            catch
            {
            }
            _wsLoopTask = null;
        }

        IsLiveConnected = false;
    }

    private async Task RunWebSocketLoopAsync(Uri wsUri, string? bearerToken, CancellationToken token)
    {
        using var socket = new ClientWebSocket();
        if (!string.IsNullOrWhiteSpace(bearerToken))
        {
            socket.Options.SetRequestHeader("Authorization", $"Bearer {bearerToken}");
        }

        try
        {
            await socket.ConnectAsync(wsUri, token).ConfigureAwait(false);
            IsLiveConnected = true;

            var buffer = new byte[4096];
            while (!token.IsCancellationRequested && socket.State == WebSocketState.Open)
            {
                var result = await socket.ReceiveAsync(new ArraySegment<byte>(buffer), token).ConfigureAwait(false);
                if (result.MessageType == WebSocketMessageType.Close)
                {
                    break;
                }

                if (result.MessageType == WebSocketMessageType.Text && result.Count > 0)
                {
                    var message = Encoding.UTF8.GetString(buffer, 0, result.Count);
                    if (!string.IsNullOrWhiteSpace(message))
                    {
                        try
                        {
                            await TriggerSyncAsync(token).ConfigureAwait(false);
                        }
                        catch (OperationCanceledException)
                        {
                            break;
                        }
                        catch
                        {
                        }
                    }
                }
            }
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex)
        {
            SyncFailed?.Invoke(ex);
        }
        finally
        {
            IsLiveConnected = false;
            if (socket.State == WebSocketState.Open)
            {
                try
                {
                    await socket.CloseAsync(WebSocketCloseStatus.NormalClosure, "shutdown", CancellationToken.None)
                        .ConfigureAwait(false);
                }
                catch
                {
                }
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
        await StopLiveUpdatesAsync().ConfigureAwait(false);
        _syncGate.Dispose();
    }
}

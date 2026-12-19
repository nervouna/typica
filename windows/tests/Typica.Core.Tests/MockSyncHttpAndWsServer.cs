using System.Collections.Concurrent;
using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;

namespace Typica.Core.Tests;

internal sealed class MockSyncHttpAndWsServer : IDisposable
{
    public sealed record SeededItem(
        string Id,
        string Kind,
        string MimeType,
        string Title,
        string? ContentInline,
        string? BlobSha256,
        string? FolderId,
        long Revision,
        long Seq,
        long? DeletedAt = null);

    public sealed record SeededConfigDelta(
        string Key,
        string ValueJson,
        long Revision,
        long UpdatedAt,
        long Seq);

    public sealed record MockGraphNode(
        string Id,
        string Title,
        string Kind,
        string? FolderId,
        bool Pinned,
        long UpdatedAt,
        bool FromVault = false);

    public sealed record MockGraphEdge(
        string Source,
        string Target,
        string LinkType = "reference",
        string? ContextSnippet = null);

    public sealed record MockSearchHit(
        string ItemId,
        string Title,
        string Kind,
        string MimeType,
        string? FolderId,
        string Snippet,
        double Score,
        uint? FtsRank,
        uint? VectorRank,
        double? VectorScore,
        IReadOnlyList<string> Tags,
        long CreatedAt,
        long UpdatedAt);

    public sealed record RecordedSearchCall(string Mode, string Query, string? FolderId, string? Kind);

    public sealed record RecordedAiCall(string Method, string ItemId);

    public sealed record RecordedConfigCall(string Method, string Key);

    public sealed record RecordedHttpRequest(string Method, string Path, string Query, string Body);

    public sealed record SeededVaultParams(
        bool Configured,
        string? VaultKdfSalt,
        string? VaultKeyCheck,
        long UpdatedAt = 1700000000000L);

    public sealed record SeededItemRevision(
        string Id,
        string ItemId,
        long Revision,
        string Kind,
        string MimeType,
        string? Title,
        string? ContentInline,
        string? BlobSha256,
        string EncryptionMode,
        string? EncryptionMetaJson,
        string Actor = "owner",
        long CreatedAt = 1700000000000L);

    public sealed record SeededPasskey(
        string CredentialId,
        string DeviceName,
        IReadOnlyList<string> Transports,
        long CreatedAt,
        long? LastUsedAt = null);

    private sealed class MultipartSession
    {
        public required string UploadId { get; init; }
        public required string Sha256 { get; init; }
        public required string MimeType { get; init; }
        public required long ExpectedByteSize { get; init; }
        public ConcurrentDictionary<int, (string Etag, byte[] Bytes)> Parts { get; } = new();
    }

    private readonly string _expectedToken;
    private readonly long _multipartThresholdBytes;
    private readonly int _multipartPartSizeBytes;
    private readonly TcpListener _listener;
    private readonly CancellationTokenSource _cts = new();
    private readonly Task _acceptTask;
    private readonly object _syncGate = new();
    private readonly List<SeededItem> _items = [];
    private readonly ConcurrentDictionary<string, (byte[] Bytes, string MimeType)> _blobs = new(StringComparer.Ordinal);
    private readonly ConcurrentDictionary<string, (byte[] Bytes, string MimeType)> _thumbs = new(StringComparer.Ordinal);
    private readonly ConcurrentDictionary<string, MultipartSession> _multipartSessions = new(StringComparer.Ordinal);
    private readonly ConcurrentDictionary<string, int> _requestCounts = new(StringComparer.Ordinal);
    private readonly ConcurrentBag<string> _abortedUploads = [];
    private readonly List<TcpClient> _wsClients = [];
    private readonly object _wsGate = new();
    private readonly List<MockGraphNode> _remoteGraphNodes = [];
    private readonly List<MockGraphEdge> _remoteGraphEdges = [];
    private readonly List<MockSearchHit> _remoteSearchHits = [];
    private readonly List<RecordedSearchCall> _recordedSearchCalls = [];
    private readonly List<RecordedAiCall> _recordedAiCalls = [];
    private readonly Dictionary<string, (string Status, bool AiEnabled, string? PolicyReason, long Revision, long UpdatedAt)> _aiStatuses = new(StringComparer.Ordinal);
    private readonly Dictionary<string, (bool Queued, string Status, string? Reason)> _aiReindexOverrides = new(StringComparer.Ordinal);
    private readonly Dictionary<string, (string ValueJson, long Revision, long UpdatedAt)> _configs = new(StringComparer.Ordinal);
    private readonly Dictionary<string, Queue<(string ValueJson, long? RevisionOverride)>> _queuedConfigPutOverrides = new(StringComparer.Ordinal);
    private readonly List<SeededConfigDelta> _configDeltas = [];
    private readonly HashSet<string> _folderScopedTokens = new(StringComparer.Ordinal);
    private readonly HashSet<string> _nonSessionOwnerTokens = new(StringComparer.Ordinal);
    private readonly HashSet<string> _nonOwnerTokens = new(StringComparer.Ordinal);
    private readonly List<SeededPasskey> _passkeys = [];
    private string _ownerPassword = "initial-owner-password";
    private int _otherActiveSessionsCount;
    private readonly Queue<int> _queuedPasswordRateLimits = new();
    private readonly List<RecordedConfigCall> _recordedConfigCalls = [];
    private string? _remoteSearchModeUsedOverride;
    private bool _remoteSearchDegraded;
    private long _configClock = 1700000000000L;
    private (TaskCompletionSource Arrival, TaskCompletionSource Release)? _syncDeltaGate;
    private (TaskCompletionSource Arrival, TaskCompletionSource Release)? _graphGate;
    private (TaskCompletionSource Arrival, TaskCompletionSource Release)? _aiStatusGate;
    private (TaskCompletionSource Arrival, TaskCompletionSource Release)? _aiReindexGate;
    private (TaskCompletionSource Arrival, TaskCompletionSource Release)? _configGetGate;
    private (TaskCompletionSource Arrival, TaskCompletionSource Release)? _configPutGate;
    private readonly List<RecordedHttpRequest> _recordedHttpRequests = [];
    private readonly Dictionary<string, (string Mode, string? MetaJson)> _itemEncryption = new(StringComparer.Ordinal);
    private readonly Dictionary<string, List<SeededItemRevision>> _itemRevisions = new(StringComparer.Ordinal);
    private readonly Queue<(int StatusCode, string JsonBody)> _queuedPushResponses = new();
    private readonly Dictionary<string, string> _conflictPushItems = new(StringComparer.Ordinal);
    private readonly Dictionary<string, (TaskCompletionSource Arrival, TaskCompletionSource Release)> _requestGates = new(StringComparer.Ordinal);
    private SeededVaultParams _vaultParams = new(false, null, null, 1700000000000L);
    private long _latestSeq;
    private bool _disposed;

    public MockSyncHttpAndWsServer(
        string expectedToken = "pat_test",
        long multipartThresholdBytes = 20L * 1024L * 1024L,
        int multipartPartSizeBytes = 5 * 1024 * 1024)
    {
        _expectedToken = expectedToken;
        _multipartThresholdBytes = multipartThresholdBytes;
        _multipartPartSizeBytes = multipartPartSizeBytes;
        _listener = new TcpListener(IPAddress.Loopback, 0);
        _listener.Start();
        var port = ((IPEndPoint)_listener.LocalEndpoint).Port;
        BaseUrl = $"http://127.0.0.1:{port}";
        _acceptTask = Task.Run(() => AcceptLoopAsync(_cts.Token));
    }

    public string BaseUrl { get; }

    public int RequestCount(string method, string path)
    {
        var key = $"{method.ToUpperInvariant()} {path}";
        return _requestCounts.TryGetValue(key, out var count) ? count : 0;
    }

    public byte[]? StoredBlob(string sha256) =>
        _blobs.TryGetValue(sha256, out var entry) ? entry.Bytes : null;

    public byte[]? StoredThumbnail(string sha256) =>
        _thumbs.TryGetValue(sha256, out var entry) ? entry.Bytes : null;

    public IReadOnlyCollection<string> AbortedUploadIds => _abortedUploads.ToArray();

    public bool FailThumbnailUpload { get; set; }

    public void PutBlob(string sha256, byte[] bytes, string mimeType)
    {
        _blobs[sha256] = (bytes, mimeType);
    }

    public void PutThumbnail(string sha256, byte[] bytes, string mimeType)
    {
        _thumbs[sha256] = (bytes, mimeType);
    }

    public void SetRemoteGraph(IReadOnlyList<MockGraphNode> nodes, IReadOnlyList<MockGraphEdge> edges)
    {
        lock (_syncGate)
        {
            _remoteGraphNodes.Clear();
            _remoteGraphNodes.AddRange(nodes);
            _remoteGraphEdges.Clear();
            _remoteGraphEdges.AddRange(edges);
        }
    }

    public void SetRemoteSearchResponse(
        IReadOnlyList<MockSearchHit> hits,
        string? modeUsedOverride = null,
        bool degraded = false)
    {
        lock (_syncGate)
        {
            _remoteSearchHits.Clear();
            _remoteSearchHits.AddRange(hits);
            _remoteSearchModeUsedOverride = modeUsedOverride;
            _remoteSearchDegraded = degraded;
        }
    }

    public void SetAiStatus(
        string itemId,
        string status,
        bool aiEnabled = true,
        string? policyReason = null,
        long revision = 1,
        long updatedAt = 1700000000000L)
    {
        lock (_syncGate)
        {
            _aiStatuses[itemId] = (status, aiEnabled, policyReason, revision, updatedAt);
        }
    }

    public void SetAiReindexOverride(string itemId, bool queued, string status, string? reason = null)
    {
        lock (_syncGate)
        {
            _aiReindexOverrides[itemId] = (queued, status, reason);
        }
    }

    public void AddFolderScopedToken(string token)
    {
        lock (_syncGate)
        {
            _folderScopedTokens.Add(token);
        }
    }

    public void AddNonSessionOwnerToken(string token)
    {
        lock (_syncGate)
        {
            _nonSessionOwnerTokens.Add(token);
        }
    }

    public void AddNonOwnerToken(string token)
    {
        lock (_syncGate)
        {
            _nonOwnerTokens.Add(token);
        }
    }

    public void SeedPasskey(SeededPasskey passkey)
    {
        lock (_syncGate)
        {
            _passkeys.RemoveAll(p => string.Equals(p.CredentialId, passkey.CredentialId, StringComparison.Ordinal));
            _passkeys.Add(passkey);
        }
    }

    public IReadOnlyList<SeededPasskey> CurrentPasskeys()
    {
        lock (_syncGate)
        {
            return _passkeys
                .OrderByDescending(p => p.CreatedAt)
                .ThenBy(p => p.CredentialId, StringComparer.Ordinal)
                .ToList();
        }
    }

    public void SetOwnerPassword(string password, int otherActiveSessions = 0)
    {
        lock (_syncGate)
        {
            _ownerPassword = password;
            _otherActiveSessionsCount = otherActiveSessions;
        }
    }

    public string CurrentOwnerPassword()
    {
        lock (_syncGate)
        {
            return _ownerPassword;
        }
    }

    public void QueuePasswordRateLimit(int retryAfterSeconds)
    {
        lock (_syncGate)
        {
            _queuedPasswordRateLimits.Enqueue(retryAfterSeconds);
        }
    }

    public void SetConfigEntry(string key, string valueJson, long revision = 1, long updatedAt = 1700000000000L)
    {
        lock (_syncGate)
        {
            _configs[key] = (valueJson, revision, updatedAt);
        }
    }

    public void RemoveConfigEntry(string key)
    {
        lock (_syncGate)
        {
            _configs.Remove(key);
        }
    }

    public void QueueConfigPutResponseOverride(string key, string valueJson, long? revision = null)
    {
        lock (_syncGate)
        {
            if (!_queuedConfigPutOverrides.TryGetValue(key, out var queue))
            {
                queue = new Queue<(string ValueJson, long? RevisionOverride)>();
                _queuedConfigPutOverrides[key] = queue;
            }
            queue.Enqueue((valueJson, revision));
        }
    }

    public SeededConfigDelta SeedConfigDelta(
        string key,
        string valueJson,
        long revision = 1,
        long updatedAt = 1700000000000L)
    {
        SeededConfigDelta delta;
        lock (_syncGate)
        {
            _latestSeq++;
            _configs[key] = (valueJson, revision, updatedAt);
            delta = new SeededConfigDelta(key, valueJson, revision, updatedAt, _latestSeq);
            _configDeltas.Add(delta);
        }
        return delta;
    }

    public void SetConfigGetGate(TaskCompletionSource? arrival, TaskCompletionSource? release)
    {
        lock (_syncGate)
        {
            _configGetGate = arrival is not null && release is not null ? (arrival, release) : null;
        }
    }

    public void SetConfigPutGate(TaskCompletionSource? arrival, TaskCompletionSource? release)
    {
        lock (_syncGate)
        {
            _configPutGate = arrival is not null && release is not null ? (arrival, release) : null;
        }
    }

    public IReadOnlyList<RecordedConfigCall> RecordedConfigRequests()
    {
        lock (_syncGate)
        {
            return _recordedConfigCalls.ToList();
        }
    }

    public void SetSyncDeltaGate(TaskCompletionSource? arrival, TaskCompletionSource? release)
    {
        lock (_syncGate)
        {
            _syncDeltaGate = arrival is not null && release is not null ? (arrival, release) : null;
        }
    }

    public void SetGraphGate(TaskCompletionSource? arrival, TaskCompletionSource? release)
    {
        lock (_syncGate)
        {
            _graphGate = arrival is not null && release is not null ? (arrival, release) : null;
        }
    }

    public void SetAiStatusGate(TaskCompletionSource? arrival, TaskCompletionSource? release)
    {
        lock (_syncGate)
        {
            _aiStatusGate = arrival is not null && release is not null ? (arrival, release) : null;
        }
    }

    public void SetAiReindexGate(TaskCompletionSource? arrival, TaskCompletionSource? release)
    {
        lock (_syncGate)
        {
            _aiReindexGate = arrival is not null && release is not null ? (arrival, release) : null;
        }
    }

    public IReadOnlyList<RecordedSearchCall> RecordedSearchRequests()
    {
        lock (_syncGate)
        {
            return _recordedSearchCalls.ToList();
        }
    }

    public IReadOnlyList<RecordedAiCall> RecordedAiRequests()
    {
        lock (_syncGate)
        {
            return _recordedAiCalls.ToList();
        }
    }

    public SeededItem SeedItem(
        string id,
        string kind,
        string mimeType,
        string title,
        string? contentInline,
        string? blobSha256 = null,
        string? folderId = null)
    {
        SeededItem item;
        lock (_syncGate)
        {
            _latestSeq++;
            item = new SeededItem(
                id,
                kind,
                mimeType,
                title,
                contentInline,
                blobSha256,
                folderId,
                Revision: 1,
                Seq: _latestSeq);
            _items.Add(item);
        }
        return item;
    }

    public SeededItem UpsertRemoteItem(
        string id,
        string kind,
        string mimeType,
        string title,
        string? contentInline,
        string? blobSha256 = null,
        string? folderId = null,
        long revision = 1,
        long? deletedAt = null)
    {
        SeededItem item;
        lock (_syncGate)
        {
            _latestSeq++;
            item = new SeededItem(
                id,
                kind,
                mimeType,
                title,
                contentInline,
                blobSha256,
                folderId,
                Revision: revision,
                Seq: _latestSeq,
                DeletedAt: deletedAt);
            var existingIdx = _items.FindIndex(existing => string.Equals(existing.Id, id, StringComparison.Ordinal));
            if (existingIdx >= 0)
            {
                _items[existingIdx] = item;
            }
            else
            {
                _items.Add(item);
            }
        }
        return item;
    }

    public void SetVaultParams(bool configured, string? vaultKdfSalt, string? vaultKeyCheck)
    {
        lock (_syncGate)
        {
            _configClock++;
            _vaultParams = new SeededVaultParams(configured, vaultKdfSalt, vaultKeyCheck, _configClock);
        }
    }

    public SeededVaultParams CurrentVaultParams()
    {
        lock (_syncGate)
        {
            return _vaultParams;
        }
    }

    public IReadOnlyList<RecordedHttpRequest> RecordedHttpRequests()
    {
        lock (_syncGate)
        {
            return _recordedHttpRequests.ToList();
        }
    }

    public IReadOnlyList<SeededItemRevision> RevisionsForItem(string itemId)
    {
        lock (_syncGate)
        {
            return _itemRevisions.TryGetValue(itemId, out var list)
                ? list.ToList()
                : [];
        }
    }

    public void EnqueuePushHttpResponse(int statusCode, string jsonBody)
    {
        lock (_syncGate)
        {
            _queuedPushResponses.Enqueue((statusCode, jsonBody));
        }
    }

    public void FailNextPushWithConflict(string entityId, string reason = "revision_mismatch")
    {
        lock (_syncGate)
        {
            _conflictPushItems[entityId] = reason;
        }
    }

    public void SetRequestGate(string methodAndPath, TaskCompletionSource arrival, TaskCompletionSource release)
    {
        var gateKey = NormalizeRequestGateKey(methodAndPath);
        lock (_syncGate)
        {
            _requestGates[gateKey] = (arrival, release);
        }
    }

    private static string NormalizeRequestGateKey(string methodAndPath)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(methodAndPath);
        var trimmed = methodAndPath.Trim();
        var spaceIndex = trimmed.IndexOf(' ');
        if (spaceIndex <= 0 || spaceIndex == trimmed.Length - 1)
        {
            throw new ArgumentException("Request gate key must be formatted as '<METHOD> <path>'.", nameof(methodAndPath));
        }

        var method = trimmed[..spaceIndex].ToUpperInvariant();
        var path = trimmed[(spaceIndex + 1)..].TrimStart();
        return $"{method} {path}";
    }

    public async Task<bool> WaitForWebSocketClientAsync(TimeSpan timeout, CancellationToken ct = default)
    {
        var deadline = DateTime.UtcNow + timeout;
        while (DateTime.UtcNow < deadline && !ct.IsCancellationRequested)
        {
            lock (_wsGate)
            {
                if (_wsClients.Count > 0)
                {
                    return true;
                }
            }
            await Task.Delay(15, ct).ConfigureAwait(false);
        }
        return false;
    }

    public void BroadcastItemEvent(SeededItem item)
    {
        var json = JsonSerializer.Serialize(new
        {
            seq = item.Seq,
            entity_type = "item",
            entity_id = item.Id,
            op = "upsert"
        });
        BroadcastWebSocketText(json);
    }

    public void BroadcastConfigEvent(SeededConfigDelta delta)
    {
        var json = JsonSerializer.Serialize(new
        {
            seq = delta.Seq,
            entity_type = "config",
            entity_id = delta.Key,
            op = "upsert"
        });
        BroadcastWebSocketText(json);
    }

    public void BroadcastWebSocketText(string text)
    {
        var frame = EncodeWebSocketTextFrame(text);
        lock (_wsGate)
        {
            for (var i = _wsClients.Count - 1; i >= 0; i--)
            {
                var client = _wsClients[i];
                try
                {
                    if (!client.Connected)
                    {
                        _wsClients.RemoveAt(i);
                        continue;
                    }
                    var stream = client.GetStream();
                    stream.Write(frame, 0, frame.Length);
                    stream.Flush();
                }
                catch
                {
                    _wsClients.RemoveAt(i);
                }
            }
        }
    }

    private async Task AcceptLoopAsync(CancellationToken ct)
    {
        while (!ct.IsCancellationRequested)
        {
            TcpClient client;
            try
            {
                client = await _listener.AcceptTcpClientAsync(ct).ConfigureAwait(false);
            }
            catch
            {
                break;
            }
            _ = Task.Run(() => HandleConnectionAsync(client, ct), ct);
        }
    }

    private async Task HandleConnectionAsync(TcpClient client, CancellationToken ct)
    {
        var keepOpenForWs = false;
        try
        {
            var stream = client.GetStream();
            while (!ct.IsCancellationRequested && client.Connected)
            {
                var req = await ReadHttpRequestAsync(stream, ct).ConfigureAwait(false);
                if (req is null)
                {
                    break;
                }

                var (method, rawTarget, headers, body) = req.Value;
                var qIdx = rawTarget.IndexOf('?');
                var path = qIdx >= 0 ? rawTarget[..qIdx] : rawTarget;
                var query = qIdx >= 0 ? rawTarget[(qIdx + 1)..] : string.Empty;
                _requestCounts.AddOrUpdate($"{method.ToUpperInvariant()} {path}", 1, (_, c) => c + 1);

                if (!IsAuthorized(headers))
                {
                    await WriteJsonResponseAsync(stream, 401, "{\"error\":\"Unauthorized\"}", ct).ConfigureAwait(false);
                    continue;
                }

                if (string.Equals(method, "GET", StringComparison.OrdinalIgnoreCase)
                    && string.Equals(path, "/v1/sync/ws", StringComparison.Ordinal))
                {
                    if (headers.TryGetValue("sec-websocket-key", out var wsKey))
                    {
                        await CompleteWebSocketHandshakeAsync(stream, wsKey, ct).ConfigureAwait(false);
                        lock (_wsGate)
                        {
                            _wsClients.Add(client);
                        }
                        keepOpenForWs = true;
                        await KeepWebSocketOpenAsync(client, stream, ct).ConfigureAwait(false);
                        return;
                    }
                    await WriteJsonResponseAsync(stream, 400, "{\"error\":\"Missing Sec-WebSocket-Key\"}", ct).ConfigureAwait(false);
                    return;
                }

                await RouteHttpAsync(stream, method, path, query, headers, body, ct).ConfigureAwait(false);
            }
        }
        catch
        {
        }
        finally
        {
            if (keepOpenForWs)
            {
                lock (_wsGate)
                {
                    _wsClients.Remove(client);
                }
            }
            try
            {
                client.Dispose();
            }
            catch
            {
            }
        }
    }

    private async Task RouteHttpAsync(
        NetworkStream stream,
        string method,
        string path,
        string query,
        Dictionary<string, string> headers,
        byte[] body,
        CancellationToken ct)
    {
        var bodyText = body.Length > 0 ? Encoding.UTF8.GetString(body) : string.Empty;
        (TaskCompletionSource Arrival, TaskCompletionSource Release)? namedGate = null;
        lock (_syncGate)
        {
            _recordedHttpRequests.Add(new RecordedHttpRequest(method.ToUpperInvariant(), path, query, bodyText));
            var gateKey = NormalizeRequestGateKey($"{method} {path}");
            if (_requestGates.TryGetValue(gateKey, out var registeredGate))
            {
                namedGate = registeredGate;
                _requestGates.Remove(gateKey);
            }
        }
        if (namedGate is { } ng)
        {
            ng.Arrival.TrySetResult();
            await ng.Release.Task.WaitAsync(ct).ConfigureAwait(false);
        }

        if (method == "GET" && path == "/v1/sync/delta")
        {
            (TaskCompletionSource Arrival, TaskCompletionSource Release)? deltaGate;
            lock (_syncGate)
            {
                deltaGate = _syncDeltaGate;
                _syncDeltaGate = null;
            }
            if (deltaGate is { } g)
            {
                g.Arrival.TrySetResult();
                await g.Release.Task.WaitAsync(ct).ConfigureAwait(false);
            }

            long sinceSeq = 0;
            foreach (var part in query.Split('&', StringSplitOptions.RemoveEmptyEntries))
            {
                var eq = part.IndexOf('=');
                if (eq > 0 && part[..eq] == "since_seq" && long.TryParse(part[(eq + 1)..], out var parsed))
                {
                    sinceSeq = parsed;
                }
            }
            List<object> entries;
            List<object> items;
            List<object> configs;
            long latestSeq;
            lock (_syncGate)
            {
                latestSeq = _latestSeq;
                var deltaItems = _items
                    .Where(i => i.Seq > sinceSeq)
                    .OrderBy(i => i.Seq)
                    .ToList();
                var deltaConfigs = _configDeltas
                    .Where(c => c.Seq > sinceSeq)
                    .OrderBy(c => c.Seq)
                    .ToList();
                entries = deltaItems
                    .Select(i => (Seq: i.Seq, Entry: (object)new
                    {
                        seq = i.Seq,
                        entity_type = "item",
                        entity_id = i.Id,
                        op = "upsert",
                        payload = (object?)null,
                        created_at = 1700000000000L + i.Seq
                    }))
                    .Concat(deltaConfigs.Select(c => (Seq: c.Seq, Entry: (object)new
                    {
                        seq = c.Seq,
                        entity_type = "config",
                        entity_id = c.Key,
                        op = "upsert",
                        payload = (object?)null,
                        created_at = c.UpdatedAt
                    })))
                    .OrderBy(x => x.Seq)
                    .Select(x => x.Entry)
                    .ToList();
                items = deltaItems
                    .Select(i =>
                    {
                        var encryptionMode = "none";
                        object? encryptionMeta = null;
                        if (_itemEncryption.TryGetValue(i.Id, out var enc))
                        {
                            encryptionMode = enc.Mode;
                            if (!string.IsNullOrWhiteSpace(enc.MetaJson))
                            {
                                using var metaDoc = JsonDocument.Parse(enc.MetaJson);
                                encryptionMeta = metaDoc.RootElement.Clone();
                            }
                        }
                        return (object)new
                        {
                            id = i.Id,
                            folder_id = i.FolderId,
                            kind = i.Kind,
                            mime_type = i.MimeType,
                            title = i.Title,
                            content_inline = i.ContentInline,
                            blob_sha256 = i.BlobSha256,
                            blob_url = (string?)null,
                            byte_size = i.BlobSha256 is not null && _blobs.TryGetValue(i.BlobSha256, out var b)
                                ? b.Bytes.Length
                                : (i.ContentInline is not null ? Encoding.UTF8.GetByteCount(i.ContentInline) : 0),
                            metadata = new { },
                            extracted_text = (string?)null,
                            encryption_mode = encryptionMode,
                            encryption_meta = encryptionMeta,
                            ai_index_status = "pending",
                            revision = i.Revision,
                            pinned = false,
                            created_at = 1700000000000L + i.Seq,
                            updated_at = 1700000000000L + i.Seq,
                            deleted_at = i.DeletedAt,
                            tags = Array.Empty<object>(),
                            backlinks = Array.Empty<object>(),
                            outgoing_links = Array.Empty<object>()
                        };
                    })
                    .ToList();
                configs = deltaConfigs
                    .GroupBy(c => c.Key, StringComparer.Ordinal)
                    .Select(g => g.Last())
                    .Select(c =>
                    {
                        using var valDoc = JsonDocument.Parse(c.ValueJson);
                        return (object)new
                        {
                            key = c.Key,
                            value = valDoc.RootElement.Clone(),
                            revision = c.Revision,
                            updated_at = c.UpdatedAt
                        };
                    })
                    .ToList();
            }
            var json = JsonSerializer.Serialize(new
            {
                since_seq = sinceSeq,
                latest_seq = latestSeq,
                has_more = false,
                entries,
                entities = new
                {
                    items,
                    folders = Array.Empty<object>(),
                    tags = Array.Empty<object>(),
                    config = configs
                }
            });
            await WriteJsonResponseAsync(stream, 200, json, ct).ConfigureAwait(false);
            return;
        }

        if (method == "POST" && path == "/v1/sync/push")
        {
            (int StatusCode, string JsonBody)? queuedFailure = null;
            lock (_syncGate)
            {
                if (_queuedPushResponses.Count > 0)
                {
                    queuedFailure = _queuedPushResponses.Dequeue();
                }
            }
            if (queuedFailure is { } failure)
            {
                await WriteJsonResponseAsync(stream, failure.StatusCode, failure.JsonBody, ct).ConfigureAwait(false);
                return;
            }

            using var doc = JsonDocument.Parse(body);
            var results = new List<object>();
            if (doc.RootElement.TryGetProperty("mutations", out var muts))
            {
                foreach (var mut in muts.EnumerateArray())
                {
                    var mutId = mut.GetProperty("client_mutation_id").GetString() ?? Guid.NewGuid().ToString("D");
                    var entityType = mut.TryGetProperty("entity_type", out var et) ? et.GetString() ?? "item" : "item";
                    var entityId = mut.TryGetProperty("entity_id", out var eid) ? eid.GetString() ?? string.Empty : string.Empty;
                    var op = mut.TryGetProperty("op", out var opProp) ? opProp.GetString() ?? "upsert" : "upsert";
                    long? baseRevision = mut.TryGetProperty("base_revision", out var baseRevProp) && baseRevProp.ValueKind == JsonValueKind.Number
                        ? baseRevProp.GetInt64()
                        : null;

                    lock (_syncGate)
                    {
                        if (!string.IsNullOrWhiteSpace(entityId) && _conflictPushItems.Remove(entityId, out var conflictReason))
                        {
                            var currentRev = _items.FirstOrDefault(x => x.Id == entityId)?.Revision ?? baseRevision ?? 1;
                            results.Add(new
                            {
                                client_mutation_id = mutId,
                                status = "conflict",
                                entity_type = entityType,
                                entity_id = entityId,
                                op,
                                conflict = new
                                {
                                    reason = conflictReason,
                                    base_revision = baseRevision,
                                    current_revision = currentRev
                                }
                            });
                            continue;
                        }

                        _latestSeq++;
                        long itemRevision = 1;
                        if (string.Equals(entityType, "item", StringComparison.Ordinal)
                            && string.Equals(op, "upsert", StringComparison.Ordinal)
                            && !string.IsNullOrWhiteSpace(entityId))
                        {
                            var dataObj = default(JsonElement);
                            var hasDataObj = (mut.TryGetProperty("data", out var dataProp) && dataProp.ValueKind == JsonValueKind.Object && (dataObj = dataProp).ValueKind == JsonValueKind.Object)
                                || (mut.TryGetProperty("payload", out var payloadProp) && payloadProp.ValueKind == JsonValueKind.Object && (dataObj = payloadProp).ValueKind == JsonValueKind.Object);

                            var existingIdx = _items.FindIndex(x => string.Equals(x.Id, entityId, StringComparison.Ordinal));
                            var existing = existingIdx >= 0 ? _items[existingIdx] : null;
                            itemRevision = existing is null
                                ? 1
                                : (baseRevision.HasValue && baseRevision.Value >= existing.Revision ? baseRevision.Value + 1 : existing.Revision + 1);

                            var kind = existing?.Kind ?? "note";
                            var mimeType = existing?.MimeType ?? "text/markdown";
                            var title = existing?.Title ?? string.Empty;
                            var contentInline = existing?.ContentInline;
                            var blobSha256 = existing?.BlobSha256;
                            var folderId = existing?.FolderId;
                            var hasPrevEnc = _itemEncryption.TryGetValue(entityId, out var prevEnc);
                            var encMode = hasPrevEnc ? prevEnc.Mode : "none";
                            var encMetaJson = hasPrevEnc ? prevEnc.MetaJson : null;

                            if (hasDataObj)
                            {
                                if (dataObj.TryGetProperty("kind", out var p) && p.ValueKind == JsonValueKind.String)
                                {
                                    kind = p.GetString() ?? kind;
                                }
                                if (dataObj.TryGetProperty("mime_type", out var pm) && pm.ValueKind == JsonValueKind.String)
                                {
                                    mimeType = pm.GetString() ?? mimeType;
                                }
                                if (dataObj.TryGetProperty("title", out var pt) && pt.ValueKind == JsonValueKind.String)
                                {
                                    title = pt.GetString() ?? title;
                                }
                                if (dataObj.TryGetProperty("content_inline", out var pc))
                                {
                                    contentInline = pc.ValueKind == JsonValueKind.Null ? null : pc.GetString();
                                }
                                if (dataObj.TryGetProperty("blob_sha256", out var pb))
                                {
                                    blobSha256 = pb.ValueKind == JsonValueKind.Null ? null : pb.GetString();
                                }
                                if (dataObj.TryGetProperty("folder_id", out var pf))
                                {
                                    folderId = pf.ValueKind == JsonValueKind.Null ? null : pf.GetString();
                                }
                                if (dataObj.TryGetProperty("encryption_mode", out var pem) && pem.ValueKind == JsonValueKind.String)
                                {
                                    encMode = pem.GetString() ?? encMode;
                                }
                                if (dataObj.TryGetProperty("encryption_meta", out var pemeta))
                                {
                                    encMetaJson = pemeta.ValueKind == JsonValueKind.Null ? null : pemeta.GetRawText();
                                }
                            }

                            var updatedItem = new SeededItem(
                                entityId,
                                kind,
                                mimeType,
                                title,
                                contentInline,
                                blobSha256,
                                folderId,
                                itemRevision,
                                _latestSeq);
                            if (existingIdx >= 0)
                            {
                                _items[existingIdx] = updatedItem;
                            }
                            else
                            {
                                _items.Add(updatedItem);
                            }
                            _itemEncryption[entityId] = (encMode, encMetaJson);
                            if (!_itemRevisions.TryGetValue(entityId, out var revList))
                            {
                                revList = [];
                                _itemRevisions[entityId] = revList;
                            }
                            revList.Add(new SeededItemRevision(
                                Id: $"rev_{entityId}_{itemRevision}",
                                ItemId: entityId,
                                Revision: itemRevision,
                                Kind: kind,
                                MimeType: mimeType,
                                Title: title,
                                ContentInline: contentInline,
                                BlobSha256: blobSha256,
                                EncryptionMode: encMode,
                                EncryptionMetaJson: encMetaJson,
                                Actor: "owner",
                                CreatedAt: 1700000000000L + _latestSeq));
                        }

                        results.Add(new
                        {
                            client_mutation_id = mutId,
                            status = "applied",
                            seq = _latestSeq,
                            entity_type = entityType,
                            entity_id = entityId,
                            op,
                            revision = itemRevision
                        });
                    }
                }
            }
            long seq;
            lock (_syncGate)
            {
                seq = _latestSeq;
            }
            var json = JsonSerializer.Serialize(new { latest_seq = seq, results });
            await WriteJsonResponseAsync(stream, 200, json, ct).ConfigureAwait(false);
            return;
        }

        if (method == "GET" && path == "/v1/auth/vault/params")
        {
            SeededVaultParams vaultParams;
            lock (_syncGate)
            {
                vaultParams = _vaultParams;
            }
            var json = JsonSerializer.Serialize(new
            {
                configured = vaultParams.Configured,
                vault_kdf_salt = vaultParams.VaultKdfSalt,
                vault_key_check = vaultParams.VaultKeyCheck,
                updated_at = vaultParams.UpdatedAt
            });
            await WriteJsonResponseAsync(stream, 200, json, ct).ConfigureAwait(false);
            return;
        }

        if (method == "PUT" && path == "/v1/auth/vault/setup")
        {
            using var doc = JsonDocument.Parse(body);
            var root = doc.RootElement;
            if (!root.TryGetProperty("vault_kdf_salt", out var saltProp)
                || saltProp.ValueKind != JsonValueKind.String
                || !root.TryGetProperty("vault_key_check", out var checkProp)
                || checkProp.ValueKind != JsonValueKind.String)
            {
                await WriteJsonResponseAsync(stream, 400, "{\"error\":\"Missing vault setup parameters\"}", ct).ConfigureAwait(false);
                return;
            }

            var salt = saltProp.GetString()!;
            var keyCheck = checkProp.GetString()!;
            var overwrite = root.TryGetProperty("overwrite", out var overwriteProp)
                && overwriteProp.ValueKind == JsonValueKind.True;
            var hasRekeyedRevisions = root.TryGetProperty("rekeyed_revisions", out var revProp)
                && revProp.ValueKind == JsonValueKind.Array
                && revProp.GetArrayLength() > 0;
            if (hasRekeyedRevisions && !overwrite)
            {
                await WriteJsonResponseAsync(stream, 400, "{\"error\":\"rekeyed_revisions requires overwrite: true\"}", ct).ConfigureAwait(false);
                return;
            }

            long rekeyedCount = 0;
            long updatedAt;
            lock (_syncGate)
            {
                if (!overwrite && _vaultParams.Configured)
                {
                    updatedAt = _vaultParams.UpdatedAt;
                    rekeyedCount = -1;
                }
                else
                {
                    _configClock++;
                    updatedAt = _configClock;
                    _vaultParams = new SeededVaultParams(true, salt, keyCheck, updatedAt);
                    if (hasRekeyedRevisions)
                    {
                        foreach (var rekey in revProp.EnumerateArray())
                        {
                            var id = rekey.TryGetProperty("id", out var idP) ? idP.GetString() : null;
                            var itemId = rekey.TryGetProperty("item_id", out var itemIdP) ? itemIdP.GetString() : null;
                            var revNum = rekey.TryGetProperty("revision", out var revNumP) && revNumP.ValueKind == JsonValueKind.Number
                                ? revNumP.GetInt64()
                                : 0L;
                            var metaJson = rekey.TryGetProperty("encryption_meta_json", out var metaP) ? metaP.GetString() : null;
                            var contentInline = rekey.TryGetProperty("content_inline", out var contentP) && contentP.ValueKind == JsonValueKind.String
                                ? contentP.GetString()
                                : null;
                            if (string.IsNullOrWhiteSpace(id)
                                || string.IsNullOrWhiteSpace(itemId)
                                || revNum < 1
                                || string.IsNullOrWhiteSpace(metaJson)
                                || !_itemRevisions.TryGetValue(itemId, out var revs))
                            {
                                continue;
                            }
                            for (var idx = 0; idx < revs.Count; idx++)
                            {
                                var existingRev = revs[idx];
                                if (string.Equals(existingRev.Id, id, StringComparison.Ordinal)
                                    && existingRev.Revision == revNum
                                    && string.Equals(existingRev.EncryptionMode, "e2ee_v1", StringComparison.Ordinal))
                                {
                                    revs[idx] = existingRev with
                                    {
                                        EncryptionMetaJson = metaJson,
                                        ContentInline = contentInline ?? existingRev.ContentInline
                                    };
                                    rekeyedCount++;
                                }
                            }
                        }
                    }
                }
            }
            if (rekeyedCount < 0)
            {
                await WriteJsonResponseAsync(stream, 409, "{\"error\":\"Vault is already configured\"}", ct).ConfigureAwait(false);
                return;
            }
            var json = JsonSerializer.Serialize(new
            {
                configured = true,
                vault_kdf_salt = salt,
                vault_key_check = keyCheck,
                updated_at = updatedAt,
                rekeyed_revisions = rekeyedCount
            });
            await WriteJsonResponseAsync(stream, 200, json, ct).ConfigureAwait(false);
            return;
        }

        if (method == "GET"
            && path.StartsWith("/v1/items/", StringComparison.Ordinal)
            && path.EndsWith("/revisions", StringComparison.Ordinal))
        {
            var inner = path["/v1/items/".Length..^"/revisions".Length];
            if (!string.IsNullOrWhiteSpace(inner) && !inner.Contains('/'))
            {
                var itemId = Uri.UnescapeDataString(inner);
                List<SeededItemRevision>? revsCopy = null;
                bool exists;
                lock (_syncGate)
                {
                    exists = _items.Any(i => string.Equals(i.Id, itemId, StringComparison.Ordinal));
                    if (_itemRevisions.TryGetValue(itemId, out var list))
                    {
                        revsCopy = list.OrderByDescending(r => r.Revision).ToList();
                    }
                }
                if (!exists && (revsCopy is null || revsCopy.Count == 0))
                {
                    await WriteJsonResponseAsync(stream, 404, "{\"error\":\"Item not found\"}", ct).ConfigureAwait(false);
                    return;
                }
                var revPayload = (revsCopy ?? []).Select(r =>
                {
                    object? encMeta = null;
                    if (!string.IsNullOrWhiteSpace(r.EncryptionMetaJson))
                    {
                        using var metaDoc = JsonDocument.Parse(r.EncryptionMetaJson);
                        encMeta = metaDoc.RootElement.Clone();
                    }
                    return new
                    {
                        id = r.Id,
                        item_id = r.ItemId,
                        revision = r.Revision,
                        kind = r.Kind,
                        mime_type = r.MimeType,
                        title = r.Title,
                        content_inline = r.ContentInline,
                        blob_sha256 = r.BlobSha256,
                        metadata = new { },
                        encryption_mode = r.EncryptionMode,
                        encryption_meta = encMeta,
                        actor = r.Actor,
                        created_at = r.CreatedAt
                    };
                }).ToList();
                var json = JsonSerializer.Serialize(new { item_id = itemId, revisions = revPayload });
                await WriteJsonResponseAsync(stream, 200, json, ct).ConfigureAwait(false);
                return;
            }
        }

        if (method == "POST" && path == "/v1/auth/logout")
        {
            await WriteJsonResponseAsync(stream, 200, "{}", ct).ConfigureAwait(false);
            return;
        }

        if (method == "GET" && path == "/v1/auth/passkeys")
        {
            if (IsNonOwnerToken(headers) || IsFolderScopedToken(headers))
            {
                await WriteJsonResponseAsync(
                    stream,
                    403,
                    "{\"error\":\"Forbidden\",\"message\":\"Missing owner scope\"}",
                    ct).ConfigureAwait(false);
                return;
            }

            List<SeededPasskey> snapshot;
            lock (_syncGate)
            {
                snapshot = _passkeys
                    .OrderByDescending(p => p.CreatedAt)
                    .ThenBy(p => p.CredentialId, StringComparer.Ordinal)
                    .ToList();
            }

            var json = JsonSerializer.Serialize(new
            {
                passkeys = snapshot.Select(p => new
                {
                    credential_id = p.CredentialId,
                    device_name = p.DeviceName,
                    transports = p.Transports,
                    created_at = p.CreatedAt,
                    last_used_at = p.LastUsedAt
                })
            });
            await WriteJsonResponseAsync(stream, 200, json, ct).ConfigureAwait(false);
            return;
        }

        if (method == "DELETE" && path.StartsWith("/v1/auth/passkeys/", StringComparison.Ordinal))
        {
            if (IsNonOwnerToken(headers) || IsFolderScopedToken(headers) || IsNonSessionOwnerToken(headers))
            {
                await WriteJsonResponseAsync(
                    stream,
                    403,
                    "{\"error\":\"Forbidden\",\"message\":\"Revoking passkeys requires an owner session\"}",
                    ct).ConfigureAwait(false);
                return;
            }

            var rawId = path["/v1/auth/passkeys/".Length..];
            var credentialId = Uri.UnescapeDataString(rawId).Trim();
            if (string.IsNullOrWhiteSpace(credentialId))
            {
                await WriteJsonResponseAsync(
                    stream,
                    400,
                    "{\"error\":\"Passkey credential_id is required\"}",
                    ct).ConfigureAwait(false);
                return;
            }

            bool removed;
            lock (_syncGate)
            {
                removed = _passkeys.RemoveAll(p => string.Equals(p.CredentialId, credentialId, StringComparison.Ordinal)) > 0;
            }

            if (!removed)
            {
                await WriteJsonResponseAsync(stream, 404, "{\"error\":\"Passkey not found\"}", ct).ConfigureAwait(false);
                return;
            }

            var json = JsonSerializer.Serialize(new
            {
                ok = true,
                credential_id = credentialId,
                deleted = true
            });
            await WriteJsonResponseAsync(stream, 200, json, ct).ConfigureAwait(false);
            return;
        }

        if (method == "PUT" && path == "/v1/auth/password")
        {
            if (IsNonOwnerToken(headers) || IsFolderScopedToken(headers) || IsNonSessionOwnerToken(headers))
            {
                await WriteJsonResponseAsync(
                    stream,
                    403,
                    "{\"error\":\"Forbidden\",\"message\":\"Changing password requires an owner session\"}",
                    ct).ConfigureAwait(false);
                return;
            }

            int? retryAfter = null;
            lock (_syncGate)
            {
                if (_queuedPasswordRateLimits.Count > 0)
                {
                    retryAfter = _queuedPasswordRateLimits.Dequeue();
                }
            }
            if (retryAfter.HasValue)
            {
                var rateJson = JsonSerializer.Serialize(new
                {
                    error = "Too many password attempts",
                    retry_after_seconds = retryAfter.Value
                });
                var rateHeaders = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
                {
                    ["Retry-After"] = retryAfter.Value.ToString()
                };
                await WriteJsonResponseAsync(stream, 429, rateJson, ct, rateHeaders).ConfigureAwait(false);
                return;
            }

            string? currentPassword = null;
            string? newPassword = null;
            var revokeOtherSessions = true;
            try
            {
                using var doc = JsonDocument.Parse(body);
                var root = doc.RootElement;
                if (root.TryGetProperty("current_password", out var curProp) && curProp.ValueKind == JsonValueKind.String)
                {
                    currentPassword = curProp.GetString();
                }
                if (root.TryGetProperty("new_password", out var newProp) && newProp.ValueKind == JsonValueKind.String)
                {
                    newPassword = newProp.GetString();
                }
                if (root.TryGetProperty("revoke_other_sessions", out var revProp)
                    && (revProp.ValueKind == JsonValueKind.True || revProp.ValueKind == JsonValueKind.False))
                {
                    revokeOtherSessions = revProp.GetBoolean();
                }
            }
            catch (JsonException)
            {
                await WriteJsonResponseAsync(stream, 400, "{\"error\":\"Invalid JSON\"}", ct).ConfigureAwait(false);
                return;
            }

            if (string.IsNullOrEmpty(currentPassword)
                || currentPassword.Length > 1024
                || string.IsNullOrEmpty(newPassword)
                || newPassword.Length < 8
                || newPassword.Length > 1024)
            {
                await WriteJsonResponseAsync(stream, 400, "{\"error\":\"Validation failed\"}", ct).ConfigureAwait(false);
                return;
            }

            int revokedSessions;
            long updatedAt;
            bool passwordMatches;
            lock (_syncGate)
            {
                passwordMatches = string.Equals(_ownerPassword, currentPassword, StringComparison.Ordinal);
                if (passwordMatches)
                {
                    _ownerPassword = newPassword;
                    _configClock++;
                    updatedAt = _configClock;
                    revokedSessions = revokeOtherSessions ? _otherActiveSessionsCount : 0;
                    if (revokeOtherSessions)
                    {
                        _otherActiveSessionsCount = 0;
                    }
                }
                else
                {
                    updatedAt = 0;
                    revokedSessions = 0;
                }
            }

            if (!passwordMatches)
            {
                await WriteJsonResponseAsync(stream, 401, "{\"error\":\"Invalid current password\"}", ct).ConfigureAwait(false);
                return;
            }

            var okJson = JsonSerializer.Serialize(new
            {
                ok = true,
                updated_at = updatedAt,
                revoked_sessions = revokedSessions
            });
            await WriteJsonResponseAsync(stream, 200, okJson, ct).ConfigureAwait(false);
            return;
        }

        if (method == "POST" && path == "/v1/blobs/presign")
        {
            using var doc = JsonDocument.Parse(body);
            var sha = doc.RootElement.GetProperty("sha256").GetString()!;
            var mime = doc.RootElement.TryGetProperty("mime_type", out var mEl) ? mEl.GetString() ?? "application/octet-stream" : "application/octet-stream";
            var byteSize = doc.RootElement.TryGetProperty("byte_size", out var sEl) ? sEl.GetInt64() : 0L;
            if (_blobs.TryGetValue(sha, out var existing))
            {
                var existsJson = JsonSerializer.Serialize(new
                {
                    exists = true,
                    deduplicated = true,
                    sha256 = sha,
                    r2_key = $"blobs/{sha[..2]}/{sha[2..4]}/{sha}",
                    upload_method = (string?)null,
                    upload_url = (string?)null,
                    commit_url = "/v1/blobs/commit",
                    blob = new
                    {
                        sha256 = sha,
                        r2_key = $"blobs/{sha[..2]}/{sha[2..4]}/{sha}",
                        mime_type = existing.MimeType,
                        byte_size = existing.Bytes.Length,
                        is_encrypted = false,
                        thumb_r2_key = _thumbs.ContainsKey(sha) ? $"thumbs/{sha[..2]}/{sha[2..4]}/{sha}.webp" : null,
                        created_at = 1700000000000L
                    }
                });
                await WriteJsonResponseAsync(stream, 200, existsJson, ct).ConfigureAwait(false);
                return;
            }

            if (byteSize > _multipartThresholdBytes)
            {
                var mpJson = JsonSerializer.Serialize(new
                {
                    exists = false,
                    deduplicated = false,
                    sha256 = sha,
                    r2_key = $"blobs/{sha[..2]}/{sha[2..4]}/{sha}",
                    mime_type = mime,
                    byte_size = byteSize,
                    upload_method = "MULTIPART",
                    upload_url = (string?)null,
                    commit_url = "/v1/blobs/commit",
                    multipart = new
                    {
                        create_url = "/v1/blobs/multipart/create",
                        part_size_bytes = _multipartPartSizeBytes,
                        threshold_bytes = _multipartThresholdBytes
                    }
                });
                await WriteJsonResponseAsync(stream, 200, mpJson, ct).ConfigureAwait(false);
                return;
            }

            var putJson = JsonSerializer.Serialize(new
            {
                exists = false,
                deduplicated = false,
                sha256 = sha,
                r2_key = $"blobs/{sha[..2]}/{sha[2..4]}/{sha}",
                mime_type = mime,
                byte_size = byteSize,
                upload_method = "PUT",
                upload_url = $"/v1/blobs/upload/{sha}",
                commit_url = "/v1/blobs/commit"
            });
            await WriteJsonResponseAsync(stream, 200, putJson, ct).ConfigureAwait(false);
            return;
        }

        if (method == "POST" && path == "/v1/blobs/multipart/create")
        {
            using var doc = JsonDocument.Parse(body);
            var sha = doc.RootElement.GetProperty("sha256").GetString()!;
            var mime = doc.RootElement.TryGetProperty("mime_type", out var mEl) ? mEl.GetString() ?? "application/octet-stream" : "application/octet-stream";
            var byteSize = doc.RootElement.TryGetProperty("byte_size", out var sEl) ? sEl.GetInt64() : 0L;
            if (_blobs.ContainsKey(sha))
            {
                var dedup = JsonSerializer.Serialize(new
                {
                    deduplicated = true,
                    exists = true,
                    upload_id = (string?)null,
                    key = $"blobs/{sha[..2]}/{sha[2..4]}/{sha}",
                    r2_key = $"blobs/{sha[..2]}/{sha[2..4]}/{sha}",
                    sha256 = sha
                });
                await WriteJsonResponseAsync(stream, 200, dedup, ct).ConfigureAwait(false);
                return;
            }
            var uploadId = $"mp-{Guid.NewGuid():N}";
            _multipartSessions[uploadId] = new MultipartSession
            {
                UploadId = uploadId,
                Sha256 = sha,
                MimeType = mime,
                ExpectedByteSize = byteSize
            };
            var createdJson = JsonSerializer.Serialize(new
            {
                deduplicated = false,
                exists = false,
                upload_id = uploadId,
                key = $"blobs/{sha[..2]}/{sha[2..4]}/{sha}",
                r2_key = $"blobs/{sha[..2]}/{sha[2..4]}/{sha}",
                sha256 = sha
            });
            await WriteJsonResponseAsync(stream, 201, createdJson, ct).ConfigureAwait(false);
            return;
        }

        if (method == "PUT" && path.StartsWith("/v1/blobs/multipart/", StringComparison.Ordinal) && path.Contains("/part/", StringComparison.Ordinal))
        {
            var rest = path["/v1/blobs/multipart/".Length..];
            var marker = "/part/";
            var idx = rest.IndexOf(marker, StringComparison.Ordinal);
            var uploadId = Uri.UnescapeDataString(rest[..idx]);
            var partNum = int.Parse(rest[(idx + marker.Length)..]);
            if (!_multipartSessions.TryGetValue(uploadId, out var session))
            {
                await WriteJsonResponseAsync(stream, 404, "{\"error\":\"Multipart upload not found\"}", ct).ConfigureAwait(false);
                return;
            }
            var etag = $"\"etag-{partNum}\"";
            session.Parts[partNum] = (etag, body);
            var json = JsonSerializer.Serialize(new { part_number = partNum, etag });
            await WriteJsonResponseAsync(stream, 200, json, ct).ConfigureAwait(false);
            return;
        }

        if (method == "POST" && path.StartsWith("/v1/blobs/multipart/", StringComparison.Ordinal) && path.EndsWith("/complete", StringComparison.Ordinal))
        {
            var uploadId = Uri.UnescapeDataString(path["/v1/blobs/multipart/".Length..^"/complete".Length]);
            if (!_multipartSessions.TryRemove(uploadId, out var session))
            {
                await WriteJsonResponseAsync(stream, 404, "{\"error\":\"Multipart upload not found\"}", ct).ConfigureAwait(false);
                return;
            }
            using var ms = new MemoryStream();
            foreach (var kv in session.Parts.OrderBy(p => p.Key))
            {
                ms.Write(kv.Value.Bytes, 0, kv.Value.Bytes.Length);
            }
            var combined = ms.ToArray();
            var actualSha = Convert.ToHexString(SHA256.HashData(combined)).ToLowerInvariant();
            if (!string.Equals(actualSha, session.Sha256, StringComparison.Ordinal))
            {
                await WriteJsonResponseAsync(stream, 422, "{\"error\":\"SHA-256 mismatch\"}", ct).ConfigureAwait(false);
                return;
            }
            _blobs[session.Sha256] = (combined, session.MimeType);
            var json = JsonSerializer.Serialize(new
            {
                sha256 = session.Sha256,
                r2_key = $"blobs/{session.Sha256[..2]}/{session.Sha256[2..4]}/{session.Sha256}",
                byte_size = combined.Length,
                mime_type = session.MimeType
            });
            await WriteJsonResponseAsync(stream, 200, json, ct).ConfigureAwait(false);
            return;
        }

        if (method == "DELETE" && path.StartsWith("/v1/blobs/multipart/", StringComparison.Ordinal))
        {
            var uploadId = Uri.UnescapeDataString(path["/v1/blobs/multipart/".Length..]);
            _multipartSessions.TryRemove(uploadId, out _);
            _abortedUploads.Add(uploadId);
            await WriteJsonResponseAsync(stream, 200, "{\"aborted\":true}", ct).ConfigureAwait(false);
            return;
        }

        if (method == "PUT" && path.StartsWith("/v1/blobs/upload/", StringComparison.Ordinal))
        {
            var sha = path["/v1/blobs/upload/".Length..];
            var mime = headers.TryGetValue("content-type", out var ctHeader) ? ctHeader : "application/octet-stream";
            _blobs[sha] = (body, mime);
            var json = JsonSerializer.Serialize(new
            {
                sha256 = sha,
                r2_key = $"blobs/{sha[..2]}/{sha[2..4]}/{sha}",
                byte_size = body.Length,
                mime_type = mime,
                deduplicated = false
            });
            await WriteJsonResponseAsync(stream, 201, json, ct).ConfigureAwait(false);
            return;
        }

        if (method == "POST" && path == "/v1/blobs/commit")
        {
            using var doc = JsonDocument.Parse(body);
            var sha = doc.RootElement.GetProperty("sha256").GetString()!;
            var mime = doc.RootElement.TryGetProperty("mime_type", out var mEl) ? mEl.GetString() ?? "application/octet-stream" : "application/octet-stream";
            if (!_blobs.TryGetValue(sha, out var existing))
            {
                await WriteJsonResponseAsync(stream, 404, "{\"error\":\"Blob not found\"}", ct).ConfigureAwait(false);
                return;
            }
            _blobs[sha] = (existing.Bytes, mime);
            var json = JsonSerializer.Serialize(new
            {
                sha256 = sha,
                r2_key = $"blobs/{sha[..2]}/{sha[2..4]}/{sha}",
                mime_type = mime,
                byte_size = existing.Bytes.Length,
                is_encrypted = false,
                thumb_r2_key = _thumbs.ContainsKey(sha) ? $"thumbs/{sha[..2]}/{sha[2..4]}/{sha}.webp" : null,
                created_at = 1700000000000L,
                deduplicated = false
            });
            await WriteJsonResponseAsync(stream, 201, json, ct).ConfigureAwait(false);
            return;
        }

        if (method == "PUT" && path.StartsWith("/v1/blobs/thumb/", StringComparison.Ordinal))
        {
            if (FailThumbnailUpload)
            {
                await WriteJsonResponseAsync(stream, 500, "{\"error\":\"Simulated thumbnail failure\"}", ct).ConfigureAwait(false);
                return;
            }
            var sha = path["/v1/blobs/thumb/".Length..];
            if (body.Length == 0)
            {
                await WriteJsonResponseAsync(stream, 400, "{\"error\":\"Empty thumbnail\"}", ct).ConfigureAwait(false);
                return;
            }
            var mime = headers.TryGetValue("content-type", out var ctHeader) ? ctHeader : "image/webp";
            _thumbs[sha] = (body, mime);
            var json = JsonSerializer.Serialize(new
            {
                sha256 = sha,
                thumb_r2_key = $"thumbs/{sha[..2]}/{sha[2..4]}/{sha}.webp",
                byte_size = body.Length,
                mime_type = mime,
                etag = "\"thumb-etag\""
            });
            await WriteJsonResponseAsync(stream, 201, json, ct).ConfigureAwait(false);
            return;
        }

        if (method == "GET" && path.StartsWith("/v1/blobs/", StringComparison.Ordinal) && path.EndsWith("/thumb", StringComparison.Ordinal))
        {
            var sha = path["/v1/blobs/".Length..^"/thumb".Length];
            if (!_thumbs.TryGetValue(sha, out var thumb))
            {
                await WriteJsonResponseAsync(stream, 404, "{\"error\":\"Thumbnail not found\"}", ct).ConfigureAwait(false);
                return;
            }
            await WriteBytesResponseAsync(stream, 200, thumb.MimeType, thumb.Bytes, ct).ConfigureAwait(false);
            return;
        }

        if (method == "GET" && path == "/v1/graph")
        {
            (TaskCompletionSource Arrival, TaskCompletionSource Release)? graphGate;
            lock (_syncGate)
            {
                graphGate = _graphGate;
                _graphGate = null;
            }
            if (graphGate is { } g)
            {
                g.Arrival.TrySetResult();
                await g.Release.Task.WaitAsync(ct).ConfigureAwait(false);
            }

            string? folderFilter = null;
            foreach (var part in query.Split('&', StringSplitOptions.RemoveEmptyEntries))
            {
                var eq = part.IndexOf('=');
                if (eq > 0 && part[..eq] == "folder_id")
                {
                    folderFilter = Uri.UnescapeDataString(part[(eq + 1)..]);
                }
            }

            List<object> nodes;
            List<object> edges;
            lock (_syncGate)
            {
                var filteredNodes = string.IsNullOrWhiteSpace(folderFilter)
                    ? _remoteGraphNodes.ToList()
                    : _remoteGraphNodes.Where(n => string.Equals(n.FolderId, folderFilter, StringComparison.Ordinal)).ToList();
                var nodeIds = filteredNodes.Select(n => n.Id).ToHashSet(StringComparer.Ordinal);
                nodes = filteredNodes.Select(n => (object)new
                {
                    id = n.Id,
                    title = n.Title,
                    kind = n.Kind,
                    folder_id = n.FolderId,
                    pinned = n.Pinned,
                    updated_at = n.UpdatedAt,
                    from_vault = n.FromVault
                }).ToList();
                edges = _remoteGraphEdges
                    .Where(e => nodeIds.Contains(e.Source) && nodeIds.Contains(e.Target))
                    .Select(e => (object)new
                    {
                        source = e.Source,
                        target = e.Target,
                        link_type = e.LinkType,
                        context_snippet = e.ContextSnippet
                    }).ToList();
            }

            var graphJson = JsonSerializer.Serialize(new { nodes, edges });
            await WriteJsonResponseAsync(stream, 200, graphJson, ct).ConfigureAwait(false);
            return;
        }

        if (method == "POST" && path == "/v1/search")
        {
            using var doc = JsonDocument.Parse(body);
            var root = doc.RootElement;
            var searchQuery = root.TryGetProperty("query", out var qEl) ? qEl.GetString() ?? string.Empty : string.Empty;
            var mode = root.TryGetProperty("mode", out var mEl) ? mEl.GetString() ?? "hybrid" : "hybrid";
            var folderFilter = root.TryGetProperty("folder_id", out var fEl) && fEl.ValueKind == JsonValueKind.String ? fEl.GetString() : null;
            var kindFilter = root.TryGetProperty("kind", out var kEl) && kEl.ValueKind == JsonValueKind.String ? kEl.GetString() : null;
            var limit = root.TryGetProperty("limit", out var lEl) && lEl.TryGetInt32(out var lVal) ? lVal : 20;
            var offset = root.TryGetProperty("offset", out var oEl) && oEl.TryGetInt32(out var oVal) ? oVal : 0;

            string responseJson;
            lock (_syncGate)
            {
                _recordedSearchCalls.Add(new RecordedSearchCall(mode, searchQuery, folderFilter, kindFilter));
                var filtered = _remoteSearchHits.Where(h =>
                {
                    if (!string.IsNullOrWhiteSpace(folderFilter) && !string.Equals(h.FolderId, folderFilter, StringComparison.Ordinal))
                    {
                        return false;
                    }
                    if (!string.IsNullOrWhiteSpace(kindFilter) && !string.Equals(h.Kind, kindFilter, StringComparison.Ordinal))
                    {
                        return false;
                    }
                    return true;
                }).ToList();

                var sliced = filtered.Skip(Math.Max(0, offset)).Take(Math.Max(1, limit)).Select(h => (object)new
                {
                    item_id = h.ItemId,
                    title = h.Title,
                    kind = h.Kind,
                    mime_type = h.MimeType,
                    folder_id = h.FolderId,
                    snippet = h.Snippet,
                    score = h.Score,
                    fts_rank = h.FtsRank,
                    vector_rank = h.VectorRank,
                    vector_score = h.VectorScore,
                    tags = h.Tags,
                    created_at = h.CreatedAt,
                    updated_at = h.UpdatedAt
                }).ToList();

                var modeUsed = _remoteSearchModeUsedOverride ?? mode switch
                {
                    "keyword" => "fts5_only",
                    "semantic" => "semantic",
                    _ => "hybrid"
                };

                responseJson = JsonSerializer.Serialize(new
                {
                    query = searchQuery,
                    mode_requested = mode,
                    mode_used = modeUsed,
                    degraded = _remoteSearchDegraded,
                    total = filtered.Count,
                    limit,
                    offset,
                    results = sliced
                });
            }

            await WriteJsonResponseAsync(stream, 200, responseJson, ct).ConfigureAwait(false);
            return;
        }

        if (path.StartsWith("/v1/config/", StringComparison.Ordinal))
        {
            var key = Uri.UnescapeDataString(path["/v1/config/".Length..]).Trim();
            if (string.IsNullOrEmpty(key) || key.Length > 128)
            {
                await WriteJsonResponseAsync(stream, 400, "{\"error\":\"Invalid config key\"}", ct).ConfigureAwait(false);
                return;
            }
            if (IsFolderScopedToken(headers))
            {
                await WriteJsonResponseAsync(
                    stream,
                    403,
                    "{\"error\":\"Forbidden\",\"message\":\"Folder-scoped tokens cannot access global config\"}",
                    ct).ConfigureAwait(false);
                return;
            }

            (TaskCompletionSource Arrival, TaskCompletionSource Release)? configGate;
            string? preCapturedGetJson = null;
            lock (_syncGate)
            {
                _recordedConfigCalls.Add(new RecordedConfigCall(method, key));
                if (method == "GET")
                {
                    configGate = _configGetGate;
                    _configGetGate = null;
                    if (_configs.TryGetValue(key, out var entry))
                    {
                        using var valDoc = JsonDocument.Parse(entry.ValueJson);
                        preCapturedGetJson = JsonSerializer.Serialize(new
                        {
                            key,
                            value = valDoc.RootElement.Clone(),
                            revision = entry.Revision,
                            updated_at = entry.UpdatedAt
                        });
                    }
                }
                else if (method == "PUT")
                {
                    configGate = _configPutGate;
                    _configPutGate = null;
                }
                else
                {
                    configGate = null;
                }
            }
            if (configGate is { } cg)
            {
                cg.Arrival.TrySetResult();
                await cg.Release.Task.WaitAsync(ct).ConfigureAwait(false);
            }

            if (method == "GET")
            {
                if (preCapturedGetJson is null)
                {
                    await WriteJsonResponseAsync(stream, 404, "{\"error\":\"Config entry not found\"}", ct).ConfigureAwait(false);
                    return;
                }
                await WriteJsonResponseAsync(stream, 200, preCapturedGetJson, ct).ConfigureAwait(false);
                return;
            }

            if (method == "PUT")
            {
                JsonElement valueEl;
                ulong? baseRevision = null;
                try
                {
                    using var doc = JsonDocument.Parse(body);
                    if (!doc.RootElement.TryGetProperty("value", out var rawVal))
                    {
                        await WriteJsonResponseAsync(stream, 400, "{\"error\":\"Config value is required\"}", ct).ConfigureAwait(false);
                        return;
                    }
                    valueEl = rawVal.Clone();
                    if (doc.RootElement.TryGetProperty("base_revision", out var baseRevEl)
                        && baseRevEl.ValueKind == JsonValueKind.Number
                        && baseRevEl.TryGetUInt64(out var parsedRev))
                    {
                        baseRevision = parsedRev;
                    }
                }
                catch (JsonException)
                {
                    await WriteJsonResponseAsync(stream, 400, "{\"error\":\"Invalid JSON body\"}", ct).ConfigureAwait(false);
                    return;
                }

                var normalizedValueJson = JsonSerializer.Serialize(valueEl);
                int statusCode;
                string respJson;
                lock (_syncGate)
                {
                    _configClock++;
                    var updatedAt = _configClock;
                    if (!_configs.TryGetValue(key, out var existing))
                    {
                        if (baseRevision.HasValue)
                        {
                            statusCode = 409;
                            respJson = JsonSerializer.Serialize(new
                            {
                                error = "Config entry not found for base_revision",
                                base_revision = baseRevision.Value
                            });
                        }
                        else
                        {
                            var respValueJson = normalizedValueJson;
                            var respRev = 1L;
                            if (_queuedConfigPutOverrides.TryGetValue(key, out var putQueue) && putQueue.Count > 0)
                            {
                                var ov = putQueue.Dequeue();
                                respValueJson = ov.ValueJson;
                                if (ov.RevisionOverride.HasValue)
                                {
                                    respRev = ov.RevisionOverride.Value;
                                }
                            }
                            using var respDoc = JsonDocument.Parse(respValueJson);
                            _configs[key] = (respValueJson, respRev, updatedAt);
                            statusCode = 200;
                            respJson = JsonSerializer.Serialize(new
                            {
                                key,
                                value = respDoc.RootElement.Clone(),
                                revision = respRev,
                                updated_at = updatedAt
                            });
                        }
                    }
                    else if (baseRevision.HasValue && (ulong)existing.Revision != baseRevision.Value)
                    {
                        statusCode = 409;
                        respJson = JsonSerializer.Serialize(new
                        {
                            error = "Config revision conflict",
                            current_revision = existing.Revision,
                            base_revision = baseRevision.Value
                        });
                    }
                    else
                    {
                        var nextRev = existing.Revision + 1L;
                        var respValueJson = normalizedValueJson;
                        if (_queuedConfigPutOverrides.TryGetValue(key, out var putQueue) && putQueue.Count > 0)
                        {
                            var ov = putQueue.Dequeue();
                            respValueJson = ov.ValueJson;
                            if (ov.RevisionOverride.HasValue)
                            {
                                nextRev = ov.RevisionOverride.Value;
                            }
                        }
                        using var respDoc = JsonDocument.Parse(respValueJson);
                        _configs[key] = (respValueJson, nextRev, updatedAt);
                        statusCode = 200;
                        respJson = JsonSerializer.Serialize(new
                        {
                            key,
                            value = respDoc.RootElement.Clone(),
                            revision = nextRev,
                            updated_at = updatedAt
                        });
                    }
                }
                await WriteJsonResponseAsync(stream, statusCode, respJson, ct).ConfigureAwait(false);
                return;
            }
        }

        if (path.StartsWith("/v1/ai/reindex/", StringComparison.Ordinal))
        {
            var itemId = Uri.UnescapeDataString(path["/v1/ai/reindex/".Length..]);
            (TaskCompletionSource Arrival, TaskCompletionSource Release)? aiGate;
            lock (_syncGate)
            {
                _recordedAiCalls.Add(new RecordedAiCall(method, itemId));
                if (method == "GET")
                {
                    aiGate = _aiStatusGate;
                    _aiStatusGate = null;
                }
                else if (method == "POST")
                {
                    aiGate = _aiReindexGate;
                    _aiReindexGate = null;
                }
                else
                {
                    aiGate = null;
                }
            }
            if (aiGate is { } g)
            {
                g.Arrival.TrySetResult();
                await g.Release.Task.WaitAsync(ct).ConfigureAwait(false);
            }

            if (method == "GET")
            {
                string statusJson;
                lock (_syncGate)
                {
                    if (_aiStatuses.TryGetValue(itemId, out var st))
                    {
                        var globalDisabled = IsGlobalAiDisabledLocked();
                        statusJson = JsonSerializer.Serialize(new
                        {
                            item_id = itemId,
                            ai_index_status = st.Status,
                            ai_enabled = globalDisabled ? false : st.AiEnabled,
                            policy_reason = globalDisabled ? "global_disabled" : st.PolicyReason,
                            revision = st.Revision,
                            updated_at = st.UpdatedAt
                        });
                    }
                    else
                    {
                        var globalDisabled = IsGlobalAiDisabledLocked();
                        statusJson = JsonSerializer.Serialize(new
                        {
                            item_id = itemId,
                            ai_index_status = globalDisabled ? "disabled" : "pending",
                            ai_enabled = !globalDisabled,
                            policy_reason = globalDisabled ? "global_disabled" : (string?)null,
                            revision = 1L,
                            updated_at = 1700000000000L
                        });
                    }
                }
                await WriteJsonResponseAsync(stream, 200, statusJson, ct).ConfigureAwait(false);
                return;
            }

            if (method == "POST")
            {
                int reindexStatus = 202;
                string reindexJson;
                lock (_syncGate)
                {
                    if (_aiReindexOverrides.TryGetValue(itemId, out var ov))
                    {
                        reindexStatus = ov.Queued ? 202 : 200;
                        reindexJson = JsonSerializer.Serialize(new
                        {
                            item_id = itemId,
                            queued = ov.Queued,
                            ai_index_status = ov.Status,
                            reason = ov.Reason
                        });
                    }
                    else if (IsGlobalAiDisabledLocked())
                    {
                        reindexStatus = 200;
                        _aiStatuses[itemId] = ("disabled", false, "global_disabled", 1, 1700000000001L);
                        reindexJson = JsonSerializer.Serialize(new
                        {
                            item_id = itemId,
                            queued = false,
                            ai_index_status = "disabled",
                            reason = "global_disabled"
                        });
                    }
                    else
                    {
                        _aiStatuses[itemId] = ("pending", true, null, 1, 1700000000001L);
                        reindexJson = JsonSerializer.Serialize(new
                        {
                            item_id = itemId,
                            queued = true,
                            ai_index_status = "pending",
                            reason = (string?)null
                        });
                    }
                }
                await WriteJsonResponseAsync(stream, reindexStatus, reindexJson, ct).ConfigureAwait(false);
                return;
            }
        }

        if (method == "GET" && path.StartsWith("/v1/blobs/", StringComparison.Ordinal))
        {
            var sha = path["/v1/blobs/".Length..];
            if (!_blobs.TryGetValue(sha, out var blob))
            {
                await WriteJsonResponseAsync(stream, 404, "{\"error\":\"Blob not found\"}", ct).ConfigureAwait(false);
                return;
            }
            await WriteBytesResponseAsync(stream, 200, blob.MimeType, blob.Bytes, ct).ConfigureAwait(false);
            return;
        }

        await WriteJsonResponseAsync(stream, 404, "{\"error\":\"Not found\"}", ct).ConfigureAwait(false);
    }

    private bool IsAuthorized(Dictionary<string, string> headers)
    {
        if (!headers.TryGetValue("authorization", out var auth))
        {
            return false;
        }
        if (string.Equals(auth, $"Bearer {_expectedToken}", StringComparison.Ordinal))
        {
            return true;
        }
        lock (_syncGate)
        {
            return _folderScopedTokens.Any(tok => string.Equals(auth, $"Bearer {tok}", StringComparison.Ordinal))
                || _nonSessionOwnerTokens.Any(tok => string.Equals(auth, $"Bearer {tok}", StringComparison.Ordinal))
                || _nonOwnerTokens.Any(tok => string.Equals(auth, $"Bearer {tok}", StringComparison.Ordinal));
        }
    }

    private bool IsNonSessionOwnerToken(Dictionary<string, string> headers)
    {
        if (!headers.TryGetValue("authorization", out var auth))
        {
            return false;
        }
        lock (_syncGate)
        {
            return _nonSessionOwnerTokens.Any(tok => string.Equals(auth, $"Bearer {tok}", StringComparison.Ordinal));
        }
    }

    private bool IsNonOwnerToken(Dictionary<string, string> headers)
    {
        if (!headers.TryGetValue("authorization", out var auth))
        {
            return false;
        }
        lock (_syncGate)
        {
            return _nonOwnerTokens.Any(tok => string.Equals(auth, $"Bearer {tok}", StringComparison.Ordinal));
        }
    }

    private bool IsFolderScopedToken(Dictionary<string, string> headers)
    {
        if (!headers.TryGetValue("authorization", out var auth))
        {
            return false;
        }
        lock (_syncGate)
        {
            return _folderScopedTokens.Any(tok => string.Equals(auth, $"Bearer {tok}", StringComparison.Ordinal));
        }
    }

    private bool IsGlobalAiDisabledLocked()
    {
        if (!_configs.TryGetValue("ai.global_enabled", out var cfg))
        {
            return false;
        }
        try
        {
            using var doc = JsonDocument.Parse(cfg.ValueJson);
            if (doc.RootElement.ValueKind == JsonValueKind.False)
            {
                return true;
            }
            if (doc.RootElement.ValueKind == JsonValueKind.Object
                && doc.RootElement.TryGetProperty("enabled", out var en)
                && en.ValueKind == JsonValueKind.False)
            {
                return true;
            }
        }
        catch (JsonException)
        {
        }
        return false;
    }

    private static async Task<(string Method, string Target, Dictionary<string, string> Headers, byte[] Body)?> ReadHttpRequestAsync(
        NetworkStream stream,
        CancellationToken ct)
    {
        var headerBytes = new MemoryStream();
        var buf = new byte[1];
        var matchCount = 0;
        while (true)
        {
            var read = await stream.ReadAsync(buf.AsMemory(0, 1), ct).ConfigureAwait(false);
            if (read == 0)
            {
                return null;
            }
            var b = buf[0];
            headerBytes.WriteByte(b);
            if ((matchCount == 0 && b == '\r')
                || (matchCount == 1 && b == '\n')
                || (matchCount == 2 && b == '\r')
                || (matchCount == 3 && b == '\n'))
            {
                matchCount++;
                if (matchCount == 4)
                {
                    break;
                }
            }
            else
            {
                matchCount = b == '\r' ? 1 : 0;
            }
        }

        var headerText = Encoding.ASCII.GetString(headerBytes.ToArray());
        var lines = headerText.Split(["\r\n"], StringSplitOptions.RemoveEmptyEntries);
        if (lines.Length == 0)
        {
            return null;
        }
        var requestLine = lines[0].Split(' ');
        if (requestLine.Length < 2)
        {
            return null;
        }
        var method = requestLine[0];
        var target = requestLine[1];
        var headers = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        for (var i = 1; i < lines.Length; i++)
        {
            var colon = lines[i].IndexOf(':');
            if (colon > 0)
            {
                headers[lines[i][..colon].Trim().ToLowerInvariant()] = lines[i][(colon + 1)..].Trim();
            }
        }

        var contentLength = 0;
        if (headers.TryGetValue("content-length", out var lenStr))
        {
            int.TryParse(lenStr, out contentLength);
        }

        var body = new byte[contentLength];
        var offset = 0;
        while (offset < contentLength)
        {
            var read = await stream.ReadAsync(body.AsMemory(offset, contentLength - offset), ct).ConfigureAwait(false);
            if (read == 0)
            {
                break;
            }
            offset += read;
        }

        return (method, target, headers, body);
    }

    private static async Task CompleteWebSocketHandshakeAsync(NetworkStream stream, string secKey, CancellationToken ct)
    {
        var concat = secKey.Trim() + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
        var hash = SHA1.HashData(Encoding.ASCII.GetBytes(concat));
        var accept = Convert.ToBase64String(hash);
        var response = $"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n";
        var bytes = Encoding.ASCII.GetBytes(response);
        await stream.WriteAsync(bytes, ct).ConfigureAwait(false);
        await stream.FlushAsync(ct).ConfigureAwait(false);
    }

    private static async Task KeepWebSocketOpenAsync(TcpClient client, NetworkStream stream, CancellationToken ct)
    {
        var buffer = new byte[1024];
        while (!ct.IsCancellationRequested && client.Connected)
        {
            var read = await stream.ReadAsync(buffer, ct).ConfigureAwait(false);
            if (read == 0)
            {
                break;
            }
            var opcode = buffer[0] & 0x0F;
            if (opcode == 0x8)
            {
                break;
            }
        }
    }

    private static byte[] EncodeWebSocketTextFrame(string text)
    {
        var payload = Encoding.UTF8.GetBytes(text);
        using var ms = new MemoryStream();
        ms.WriteByte(0x81);
        if (payload.Length < 126)
        {
            ms.WriteByte((byte)payload.Length);
        }
        else if (payload.Length <= ushort.MaxValue)
        {
            ms.WriteByte(126);
            ms.WriteByte((byte)(payload.Length >> 8));
            ms.WriteByte((byte)(payload.Length & 0xFF));
        }
        else
        {
            ms.WriteByte(127);
            var len = (ulong)payload.Length;
            for (var shift = 56; shift >= 0; shift -= 8)
            {
                ms.WriteByte((byte)((len >> shift) & 0xFF));
            }
        }
        ms.Write(payload, 0, payload.Length);
        return ms.ToArray();
    }

    private static Task WriteJsonResponseAsync(
        NetworkStream stream,
        int statusCode,
        string json,
        CancellationToken ct,
        IReadOnlyDictionary<string, string>? extraHeaders = null) =>
        WriteBytesResponseAsync(stream, statusCode, "application/json", Encoding.UTF8.GetBytes(json), ct, extraHeaders);

    private static async Task WriteBytesResponseAsync(
        NetworkStream stream,
        int statusCode,
        string contentType,
        byte[] payload,
        CancellationToken ct,
        IReadOnlyDictionary<string, string>? extraHeaders = null)
    {
        var reason = statusCode switch
        {
            200 => "OK",
            201 => "Created",
            202 => "Accepted",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            409 => "Conflict",
            422 => "Unprocessable Entity",
            429 => "Too Many Requests",
            _ => "Error"
        };
        var sb = new StringBuilder();
        sb.Append($"HTTP/1.1 {statusCode} {reason}\r\nContent-Type: {contentType}\r\nContent-Length: {payload.Length}\r\nConnection: keep-alive\r\n");
        if (extraHeaders is not null)
        {
            foreach (var kv in extraHeaders)
            {
                sb.Append($"{kv.Key}: {kv.Value}\r\n");
            }
        }
        sb.Append("\r\n");
        var headerBytes = Encoding.ASCII.GetBytes(sb.ToString());
        await stream.WriteAsync(headerBytes, ct).ConfigureAwait(false);
        if (payload.Length > 0)
        {
            await stream.WriteAsync(payload, ct).ConfigureAwait(false);
        }
        await stream.FlushAsync(ct).ConfigureAwait(false);
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }
        _disposed = true;
        _cts.Cancel();
        try
        {
            _listener.Stop();
        }
        catch
        {
        }
        lock (_wsGate)
        {
            foreach (var ws in _wsClients)
            {
                try
                {
                    ws.Dispose();
                }
                catch
                {
                }
            }
            _wsClients.Clear();
        }
        _cts.Dispose();
    }
}

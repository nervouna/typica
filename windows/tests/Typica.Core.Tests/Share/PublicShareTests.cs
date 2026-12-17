using System.Collections.Concurrent;
using System.Net;
using System.Text;
using System.Text.Json;
using Typica.Core;
using Typica.Core.Ffi;
using Typica.Core.Security;
using Typica.Core.Share;
using Xunit;

namespace Typica.Core.Tests.Share;

public sealed class PublicShareTests : IDisposable
{
    private sealed class AsyncTestGate
    {
        private readonly TaskCompletionSource _arrived = new(TaskCreationOptions.RunContinuationsAsynchronously);
        private readonly TaskCompletionSource _release = new(TaskCreationOptions.RunContinuationsAsynchronously);

        public async Task SignalArrivalAndWaitAsync()
        {
            _arrived.TrySetResult();
            await _release.Task.ConfigureAwait(false);
        }

        public Task WaitForArrivalAsync() => _arrived.Task;

        public void Release() => _release.TrySetResult();
    }

    private sealed record RecordedHttpRequest(
        string Method,
        Uri Uri,
        string? Authorization,
        string Body);

    private sealed class MockShareTransport : IAuthHttpTransport
    {
        private readonly ConcurrentQueue<RecordedHttpRequest> _requests = new();
        private Func<HttpRequestMessage, string, Task<(HttpStatusCode StatusCode, string Body, IReadOnlyDictionary<string, string> Headers)>> _handler;

        public MockShareTransport(
            Func<HttpRequestMessage, string, Task<(HttpStatusCode StatusCode, string Body, IReadOnlyDictionary<string, string> Headers)>> handler)
        {
            _handler = handler;
        }

        public void SetHandler(
            Func<HttpRequestMessage, string, Task<(HttpStatusCode StatusCode, string Body, IReadOnlyDictionary<string, string> Headers)>> handler)
        {
            _handler = handler;
        }

        public IReadOnlyList<RecordedHttpRequest> Requests => _requests.ToArray();

        public async Task<(HttpStatusCode StatusCode, string Body, IReadOnlyDictionary<string, string> Headers)> SendAsync(
            HttpRequestMessage request,
            CancellationToken cancellationToken = default)
        {
            var body = request.Content is null
                ? string.Empty
                : await request.Content.ReadAsStringAsync(cancellationToken).ConfigureAwait(false);
            _requests.Enqueue(new RecordedHttpRequest(
                request.Method.Method,
                request.RequestUri!,
                request.Headers.Authorization?.ToString(),
                body));

            return await _handler(request, body).ConfigureAwait(false);
        }
    }

    private sealed class MutableSessionProvider : IShareSessionProvider
    {
        private bool _isAppLocked;
        private ShareAuthSession? _session;

        public MutableSessionProvider(ShareAuthSession? initialSession = null)
        {
            _session = initialSession;
        }

        public bool IsAppLocked => _isAppLocked;
        public bool IsSignedIn => !_isAppLocked && _session is not null;

        public event EventHandler? SessionChanged;

        public ShareAuthSession? GetActiveSession() => IsSignedIn ? _session : null;

        public void SetSession(ShareAuthSession? session)
        {
            _session = session;
            SessionChanged?.Invoke(this, EventArgs.Empty);
        }

        public void SetAppLocked(bool locked)
        {
            _isAppLocked = locked;
            SessionChanged?.Invoke(this, EventArgs.Empty);
        }
    }

    private readonly string _tempRoot;
    private readonly StorageLocations _locations;
    private readonly TypicaWorkspaceBridge _bridge;

    public PublicShareTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-pubshare-{Guid.NewGuid():N}");
        _locations = TypicaWorkspaceBridge.DefaultStorageLocations(_tempRoot);
        _bridge = TypicaWorkspaceBridge.Open(_locations);
    }

    public void Dispose()
    {
        _bridge.Dispose();
        if (Directory.Exists(_tempRoot))
        {
            Directory.Delete(_tempRoot, recursive: true);
        }
    }

    private static string ShareJson(
        string slug,
        string itemId,
        bool hasPassword = false,
        long? expiresAt = null,
        bool allowDownload = true,
        long createdAt = 1735603200000L,
        long? revokedAt = null)
    {
        return JsonSerializer.Serialize(new
        {
            slug,
            item_id = itemId,
            has_password = hasPassword,
            expires_at = expiresAt,
            allow_download = allowDownload,
            created_at = createdAt,
            revoked_at = revokedAt,
            share_url = $"/s/{slug}"
        });
    }

    [Fact]
    public async Task ApiClientEnforcesEndpointValidationAndOpenApiShareContracts()
    {
        var transport = new MockShareTransport((req, body) =>
        {
            var path = req.RequestUri!.AbsolutePath;
            var query = req.RequestUri.Query;

            if (req.Method == HttpMethod.Get && path == "/v1/shares")
            {
                Assert.Equal("?item_id=item-1", query);
                return Task.FromResult<(HttpStatusCode, string, IReadOnlyDictionary<string, string>)>((
                    HttpStatusCode.OK,
                    $"{{\"shares\":[{ShareJson("share-a1", "item-1", hasPassword: true, allowDownload: false)}]}}",
                    new Dictionary<string, string>()));
            }

            if (req.Method == HttpMethod.Post && path == "/v1/shares")
            {
                using var doc = JsonDocument.Parse(body);
                var root = doc.RootElement;
                var itemId = root.GetProperty("item_id").GetString()!;
                var slug = root.TryGetProperty("slug", out var slugEl) ? slugEl.GetString()! : "auto-slug-1";
                var hasPw = root.TryGetProperty("password", out var pwEl) && !string.IsNullOrEmpty(pwEl.GetString());
                long? expiresAt = root.TryGetProperty("expires_in_seconds", out var expEl)
                    ? 1735603200000L + expEl.GetInt64() * 1000L
                    : null;
                var allowDownload = !root.TryGetProperty("allow_download", out var dlEl) || dlEl.GetBoolean();
                Assert.Equal(string.Empty, query);
                Assert.Equal("item-1", itemId);
                return Task.FromResult<(HttpStatusCode, string, IReadOnlyDictionary<string, string>)>((
                    HttpStatusCode.Created,
                    ShareJson(slug, itemId, hasPassword: hasPw, expiresAt: expiresAt, allowDownload: allowDownload),
                    new Dictionary<string, string>()));
            }

            if (req.Method == HttpMethod.Delete && path.StartsWith("/v1/shares/", StringComparison.Ordinal))
            {
                var slug = Uri.UnescapeDataString(path["/v1/shares/".Length..]);
                Assert.Equal(string.Empty, query);
                return Task.FromResult<(HttpStatusCode, string, IReadOnlyDictionary<string, string>)>((
                    HttpStatusCode.OK,
                    JsonSerializer.Serialize(new { ok = true, slug, revoked_at = 1735603500000L }),
                    new Dictionary<string, string>()));
            }

            return Task.FromResult<(HttpStatusCode, string, IReadOnlyDictionary<string, string>)>((
                HttpStatusCode.NotFound,
                "{\"error\":\"Not found\"}",
                new Dictionary<string, string>()));
        });

        var client = new PublicShareApiClient(transport);

        await Assert.ThrowsAsync<EndpointValidationException>(() =>
            client.ListSharesAsync("http://notes.example.com", "pat_1", "item-1"));
        await Assert.ThrowsAsync<EndpointValidationException>(() =>
            client.CreateShareAsync("https://user:pass@notes.example.com", "pat_1", new CreatePublicShareRequest("item-1")));
        await Assert.ThrowsAsync<EndpointValidationException>(() =>
            client.RevokeShareAsync("http://192.168.1.50:8787", "pat_1", "slug-1"));
        Assert.Empty(transport.Requests);

        var badSlugEx = await Assert.ThrowsAsync<ShareFlowException>(() =>
            client.CreateShareAsync("https://notes.example.com", "pat_1", new CreatePublicShareRequest("item-1", slug: "bad slug!")));
        Assert.Equal(ShareErrorKind.InvalidInput, badSlugEx.Kind);
        Assert.Empty(transport.Requests);

        var listed = await client.ListSharesAsync("https://notes.example.com/", "pat_1", "item-1");
        Assert.Single(listed);
        Assert.Equal("share-a1", listed[0].Slug);
        Assert.True(listed[0].HasPassword);
        Assert.False(listed[0].AllowDownload);
        Assert.Equal(new Uri("https://notes.example.com/s/share-a1"), listed[0].ResolveUri("https://notes.example.com/"));
        Assert.Equal("https://notes.example.com/v1/shares?item_id=item-1", transport.Requests[0].Uri.ToString());
        Assert.Equal("Bearer pat_1", transport.Requests[0].Authorization);

        var createdCustom = await client.CreateShareAsync(
            "http://localhost:8787/",
            "pat_local",
            new CreatePublicShareRequest(
                itemId: "item-1",
                slug: "custom_slug-9",
                password: "secret-pass",
                expiresInSeconds: 3600,
                allowDownload: false));
        Assert.Equal("custom_slug-9", createdCustom.Slug);
        Assert.True(createdCustom.HasPassword);
        Assert.False(createdCustom.AllowDownload);
        Assert.NotNull(createdCustom.ExpiresAt);
        Assert.Equal("http://localhost:8787/v1/shares", transport.Requests[1].Uri.ToString());
        Assert.Equal("Bearer pat_local", transport.Requests[1].Authorization);

        var createdDefaults = await client.CreateShareAsync(
            "https://notes.example.com",
            "pat_1",
            new CreatePublicShareRequest(itemId: "item-1"));
        Assert.Equal("auto-slug-1", createdDefaults.Slug);
        using (var defaultBodyDoc = JsonDocument.Parse(transport.Requests[2].Body))
        {
            Assert.False(defaultBodyDoc.RootElement.TryGetProperty("slug", out _));
            Assert.False(defaultBodyDoc.RootElement.TryGetProperty("expires_in_seconds", out _));
            Assert.False(defaultBodyDoc.RootElement.TryGetProperty("expires_at", out _));
            Assert.True(defaultBodyDoc.RootElement.GetProperty("allow_download").GetBoolean());
        }

        var revoked = await client.RevokeShareAsync("https://notes.example.com", "pat_1", "custom_slug-9");
        Assert.True(revoked.Ok);
        Assert.Equal("custom_slug-9", revoked.Slug);
        Assert.Equal("DELETE", transport.Requests[3].Method);
        Assert.Equal("https://notes.example.com/v1/shares/custom_slug-9", transport.Requests[3].Uri.ToString());
    }

    [Fact]
    public async Task E2eeV1VaultItemsAreRejectedLocallyBeforeAnyNetworkCalls()
    {
        var transport = new MockShareTransport((_, _) =>
        {
            throw new InvalidOperationException("Network must not be called for e2ee_v1 vault items.");
        });

        var security = new WorkspaceSecurityCoordinator(
            _bridge,
            secretStore: new InMemorySecretStore(),
            recoveryStateStore: new FileVaultRecoveryStore(_locations.ConfigDirectory));
        security.SetupVault("vault-share-guard-pass");
        security.ConfigureManualPat("https://notes.example.com", "pat_vault_test");

        var vaultFolder = _bridge.CreateFolder("Private Vault", isVault: true);
        var vaultItem = _bridge.CreateItem(new FfiItemCreate(
            Id: null,
            Kind: FfiItemKind.Markdown,
            Title: "Secret Note",
            ContentInline: "Top secret",
            FolderId: vaultFolder.Id,
            TagNames: [],
            Pinned: false,
            Encrypt: false));
        Assert.Equal(FfiEncryptionMode.E2eeV1, vaultItem.Item.EncryptionMode);

        var regularFolder = _bridge.CreateFolder("General", isVault: false);
        var vaultFlaggedItem = _bridge.CreateItem(new FfiItemCreate(
            Id: null,
            Kind: FfiItemKind.Plaintext,
            Title: "Encrypted Note",
            ContentInline: "Encrypted body",
            FolderId: regularFolder.Id,
            TagNames: [],
            Pinned: false,
            Encrypt: true));
        Assert.Equal(FfiEncryptionMode.E2eeV1, vaultFlaggedItem.Item.EncryptionMode);

        var client = new PublicShareApiClient(transport);
        var apiEx = await Assert.ThrowsAsync<ShareFlowException>(() =>
            client.CreateShareAsync("https://notes.example.com", "pat_vault_test", vaultFlaggedItem.Item));
        Assert.Equal(ShareErrorKind.VaultItemNotShareable, apiEx.Kind);
        Assert.Empty(transport.Requests);

        using var sessionProvider = new SecurityCoordinatorShareSessionProvider(security);
        using var controller = new PublicShareController(client, sessionProvider, new InMemoryShareClipboardWriter());

        await controller.LoadSharesAsync(vaultItem.Item, vaultFolder);
        Assert.True(controller.IsVaultBlocked);
        Assert.Empty(controller.ActiveShares);
        Assert.False(controller.IsLoading);
        Assert.NotNull(controller.ErrorMessage);
        Assert.Empty(transport.Requests);

        var created = await controller.CreateShareAsync(vaultFlaggedItem.Item, regularFolder);
        Assert.Null(created);
        Assert.True(controller.IsVaultBlocked);
        Assert.False(controller.IsSubmitting);
        Assert.Contains("e2ee_v1", controller.ErrorMessage!, StringComparison.OrdinalIgnoreCase);
        Assert.Empty(transport.Requests);
    }

    [Fact]
    public async Task TracksPerSlugConcurrentRevokesWithoutDroppingOtherSlugsOrErrors()
    {
        var item = _bridge.CreateItem(new FfiItemCreate(
            Id: null,
            Kind: FfiItemKind.Markdown,
            Title: "Multi Share Item",
            ContentInline: "Body",
            FolderId: null,
            TagNames: [],
            Pinned: false,
            Encrypt: false));

        var gateAlpha = new AsyncTestGate();
        var gateBeta = new AsyncTestGate();
        var gateGamma = new AsyncTestGate();
        var gateDelta = new AsyncTestGate();

        var transport = new MockShareTransport(async (req, _) =>
        {
            var path = req.RequestUri!.AbsolutePath;
            if (req.Method == HttpMethod.Get && path == "/v1/shares")
            {
                var sharesJson = string.Join(",",
                    ShareJson("slug-alpha", item.Item.Id, createdAt: 1735603100000L),
                    ShareJson("slug-beta", item.Item.Id, createdAt: 1735603200000L),
                    ShareJson("slug-gamma", item.Item.Id, createdAt: 1735603300000L),
                    ShareJson("slug-delta", item.Item.Id, createdAt: 1735603400000L));
                return (HttpStatusCode.OK, $"{{\"shares\":[{sharesJson}]}}", new Dictionary<string, string>());
            }

            if (req.Method == HttpMethod.Delete && path == "/v1/shares/slug-alpha")
            {
                await gateAlpha.SignalArrivalAndWaitAsync();
                return (HttpStatusCode.OK, "{\"ok\":true,\"slug\":\"slug-alpha\",\"revoked_at\":1735603500000}", new Dictionary<string, string>());
            }

            if (req.Method == HttpMethod.Delete && path == "/v1/shares/slug-beta")
            {
                await gateBeta.SignalArrivalAndWaitAsync();
                return (HttpStatusCode.OK, "{\"ok\":true,\"slug\":\"slug-beta\",\"revoked_at\":1735603501000}", new Dictionary<string, string>());
            }

            if (req.Method == HttpMethod.Delete && path == "/v1/shares/slug-gamma")
            {
                await gateGamma.SignalArrivalAndWaitAsync();
                return (HttpStatusCode.InternalServerError, "{\"error\":\"Failed to revoke gamma\"}", new Dictionary<string, string>());
            }

            if (req.Method == HttpMethod.Delete && path == "/v1/shares/slug-delta")
            {
                await gateDelta.SignalArrivalAndWaitAsync();
                return (HttpStatusCode.OK, "{\"ok\":true,\"slug\":\"slug-delta\",\"revoked_at\":1735603502000}", new Dictionary<string, string>());
            }

            return (HttpStatusCode.NotFound, "{}", new Dictionary<string, string>());
        });

        var sessionProvider = new MutableSessionProvider(new ShareAuthSession("https://notes.example.com", "pat_revoke"));
        using var controller = new PublicShareController(new PublicShareApiClient(transport), sessionProvider);

        await controller.LoadSharesAsync(item.Item);
        Assert.Equal(new[] { "slug-alpha", "slug-beta", "slug-gamma", "slug-delta" }, controller.ActiveShares.Select(s => s.Slug));

        var revokeAlphaTask = controller.RevokeShareAsync("slug-alpha");
        await gateAlpha.WaitForArrivalAsync();
        Assert.True(controller.IsRevokingSlug("slug-alpha"));

        var revokeBetaTask = controller.RevokeShareAsync("slug-beta");
        await gateBeta.WaitForArrivalAsync();
        Assert.Equal(new[] { "slug-alpha", "slug-beta" }, controller.RevokingSlugs.OrderBy(s => s));

        gateAlpha.Release();
        Assert.True(await revokeAlphaTask);
        Assert.Equal(new[] { "slug-beta", "slug-gamma", "slug-delta" }, controller.ActiveShares.Select(s => s.Slug));
        Assert.False(controller.IsRevokingSlug("slug-alpha"));
        Assert.True(controller.IsRevokingSlug("slug-beta"));
        Assert.Equal("Revoked share link slug-alpha.", controller.StatusMessage);
        Assert.Null(controller.ErrorMessage);

        gateBeta.Release();
        Assert.True(await revokeBetaTask);
        Assert.Equal(new[] { "slug-gamma", "slug-delta" }, controller.ActiveShares.Select(s => s.Slug));
        Assert.Empty(controller.RevokingSlugs);

        var revokeGammaTask = controller.RevokeShareAsync("slug-gamma");
        await gateGamma.WaitForArrivalAsync();
        var revokeDeltaTask = controller.RevokeShareAsync("slug-delta");
        await gateDelta.WaitForArrivalAsync();
        Assert.Equal(new[] { "slug-delta", "slug-gamma" }, controller.RevokingSlugs.OrderBy(s => s));

        gateGamma.Release();
        Assert.False(await revokeGammaTask);
        Assert.Equal(new[] { "slug-gamma", "slug-delta" }, controller.ActiveShares.Select(s => s.Slug));
        Assert.Contains("Failed to revoke gamma", controller.ErrorMessage);
        Assert.Equal(new[] { "slug-delta" }, controller.RevokingSlugs.ToArray());

        gateDelta.Release();
        Assert.True(await revokeDeltaTask);
        Assert.Equal(new[] { "slug-gamma" }, controller.ActiveShares.Select(s => s.Slug));
        Assert.Empty(controller.RevokingSlugs);
    }

    [Fact]
    public async Task StaleLoadInvalidationAndReconciliationPreservesExistingLinksAcrossItemChangeAndMutation()
    {
        var itemA = _bridge.CreateItem(new FfiItemCreate(null, FfiItemKind.Markdown, "Item A", "Alpha", null, [], false, false));
        var itemB = _bridge.CreateItem(new FfiItemCreate(null, FfiItemKind.Markdown, "Item B", "Beta", null, [], false, false));

        var loadGateA = new AsyncTestGate();
        var loadGateB = new AsyncTestGate();
        var createGateA = new AsyncTestGate();

        var transport = new MockShareTransport(async (req, _) =>
        {
            var path = req.RequestUri!.AbsolutePath;
            var query = req.RequestUri.Query;
            if (req.Method == HttpMethod.Get && path == "/v1/shares")
            {
                if (query.Contains(itemA.Item.Id, StringComparison.Ordinal))
                {
                    await loadGateA.SignalArrivalAndWaitAsync();
                    return (HttpStatusCode.OK, $"{{\"shares\":[{ShareJson("stale-a", itemA.Item.Id)}]}}", new Dictionary<string, string>());
                }
                if (query.Contains(itemB.Item.Id, StringComparison.Ordinal))
                {
                    await loadGateB.SignalArrivalAndWaitAsync();
                    return (HttpStatusCode.OK, $"{{\"shares\":[{ShareJson("fresh-b", itemB.Item.Id)}]}}", new Dictionary<string, string>());
                }
            }
            if (req.Method == HttpMethod.Post && path == "/v1/shares")
            {
                await createGateA.SignalArrivalAndWaitAsync();
                return (HttpStatusCode.Created, ShareJson("created-late-a", itemA.Item.Id), new Dictionary<string, string>());
            }
            return (HttpStatusCode.NotFound, "{}", new Dictionary<string, string>());
        });

        var sessionProvider = new MutableSessionProvider(new ShareAuthSession("https://notes.example.com", "pat_stale"));
        using var controller = new PublicShareController(new PublicShareApiClient(transport), sessionProvider);

        var loadATask = controller.LoadSharesAsync(itemA.Item);
        await loadGateA.WaitForArrivalAsync();
        Assert.True(controller.IsLoading);

        var loadBTask = controller.LoadSharesAsync(itemB.Item);
        await loadGateB.WaitForArrivalAsync();
        Assert.Equal(itemB.Item.Id, controller.ActiveItemId);

        loadGateA.Release();
        await loadATask;
        Assert.True(controller.IsLoading);
        Assert.Empty(controller.ActiveShares);
        Assert.Null(controller.ErrorMessage);

        loadGateB.Release();
        await loadBTask;
        Assert.False(controller.IsLoading);
        Assert.Equal(new[] { "fresh-b" }, controller.ActiveShares.Select(s => s.Slug));

        var createATask = controller.CreateShareAsync(itemA.Item);
        await createGateA.WaitForArrivalAsync();
        Assert.True(controller.IsSubmitting);
        controller.ResetForItemChange();
        Assert.False(controller.IsSubmitting);
        createGateA.Release();
        Assert.Null(await createATask);
        Assert.Empty(controller.ActiveShares);
        Assert.Null(controller.StatusMessage);

        var initialLoadGate = new AsyncTestGate();
        var serverShares = new List<string> { "existing-link-1", "existing-link-2" };
        var getCount = 0;

        transport.SetHandler(async (req, body) =>
        {
            var path = req.RequestUri!.AbsolutePath;
            if (req.Method == HttpMethod.Get && path == "/v1/shares")
            {
                var attempt = Interlocked.Increment(ref getCount);
                if (attempt == 1)
                {
                    await initialLoadGate.SignalArrivalAndWaitAsync();
                    var snapshotJson = string.Join(",",
                        ShareJson("existing-link-1", itemA.Item.Id, createdAt: 1735603100000L),
                        ShareJson("existing-link-2", itemA.Item.Id, createdAt: 1735603200000L));
                    return (HttpStatusCode.OK, $"{{\"shares\":[{snapshotJson}]}}", new Dictionary<string, string>());
                }

                List<string> currentSlugs;
                lock (serverShares)
                {
                    currentSlugs = [.. serverShares];
                }
                var payload = string.Join(",", currentSlugs.Select(slug => ShareJson(slug, itemA.Item.Id)));
                return (HttpStatusCode.OK, $"{{\"shares\":[{payload}]}}", new Dictionary<string, string>());
            }

            if (req.Method == HttpMethod.Post && path == "/v1/shares")
            {
                lock (serverShares)
                {
                    serverShares.Insert(0, "created-during-load");
                }
                return (HttpStatusCode.Created, ShareJson("created-during-load", itemA.Item.Id, createdAt: 1735603300000L), new Dictionary<string, string>());
            }

            if (req.Method == HttpMethod.Delete && path == "/v1/shares/existing-link-1")
            {
                lock (serverShares)
                {
                    serverShares.Remove("existing-link-1");
                }
                return (HttpStatusCode.OK, "{\"ok\":true,\"slug\":\"existing-link-1\",\"revoked_at\":1735603400000}", new Dictionary<string, string>());
            }

            return (HttpStatusCode.NotFound, "{}", new Dictionary<string, string>());
        });

        var initialLoadTask = controller.LoadSharesAsync(itemA.Item);
        await initialLoadGate.WaitForArrivalAsync();
        Assert.True(controller.IsLoading);

        var createdWhileLoading = await controller.CreateShareAsync(itemA.Item);
        Assert.NotNull(createdWhileLoading);
        Assert.False(controller.IsLoading);
        Assert.Equal(
            new[] { "created-during-load", "existing-link-1", "existing-link-2" },
            controller.ActiveShares.Select(s => s.Slug));

        initialLoadGate.Release();
        await initialLoadTask;
        Assert.False(controller.IsLoading);
        Assert.Equal(
            new[] { "created-during-load", "existing-link-1", "existing-link-2" },
            controller.ActiveShares.Select(s => s.Slug));

        getCount = 0;
        var secondLoadGate = new AsyncTestGate();
        transport.SetHandler(async (req, _) =>
        {
            var path = req.RequestUri!.AbsolutePath;
            if (req.Method == HttpMethod.Get && path == "/v1/shares")
            {
                var attempt = Interlocked.Increment(ref getCount);
                if (attempt == 1)
                {
                    await secondLoadGate.SignalArrivalAndWaitAsync();
                    var stalePayload = string.Join(",",
                        ShareJson("created-during-load", itemA.Item.Id),
                        ShareJson("existing-link-1", itemA.Item.Id),
                        ShareJson("existing-link-2", itemA.Item.Id));
                    return (HttpStatusCode.OK, $"{{\"shares\":[{stalePayload}]}}", new Dictionary<string, string>());
                }

                List<string> currentSlugs;
                lock (serverShares)
                {
                    currentSlugs = [.. serverShares];
                }
                var freshPayload = string.Join(",", currentSlugs.Select(slug => ShareJson(slug, itemA.Item.Id)));
                return (HttpStatusCode.OK, $"{{\"shares\":[{freshPayload}]}}", new Dictionary<string, string>());
            }

            if (req.Method == HttpMethod.Delete && path == "/v1/shares/existing-link-1")
            {
                lock (serverShares)
                {
                    serverShares.Remove("existing-link-1");
                }
                return (HttpStatusCode.OK, "{\"ok\":true,\"slug\":\"existing-link-1\",\"revoked_at\":1735603500000}", new Dictionary<string, string>());
            }

            return (HttpStatusCode.NotFound, "{}", new Dictionary<string, string>());
        });

        var secondLoadTask = controller.LoadSharesAsync(itemA.Item);
        await secondLoadGate.WaitForArrivalAsync();

        var revokedDuringLoad = await controller.RevokeShareAsync("existing-link-1");
        Assert.True(revokedDuringLoad);
        Assert.False(controller.IsLoading);
        Assert.Equal(new[] { "created-during-load", "existing-link-2" }, controller.ActiveShares.Select(s => s.Slug));

        secondLoadGate.Release();
        await secondLoadTask;
        Assert.Equal(new[] { "created-during-load", "existing-link-2" }, controller.ActiveShares.Select(s => s.Slug));
    }

    [Fact]
    public async Task AuthEndpointSwitchAndLogoutResetShareStateAndDiscardInFlightResults()
    {
        var item = _bridge.CreateItem(new FfiItemCreate(null, FfiItemKind.Markdown, "Auth Guard Item", "Body", null, [], false, false));

        var alphaGate = new AsyncTestGate();
        var transport = new MockShareTransport(async (req, _) =>
        {
            var host = req.RequestUri!.Host;
            var path = req.RequestUri.AbsolutePath;
            if (req.Method == HttpMethod.Post && path == "/v1/auth/logout")
            {
                return (HttpStatusCode.OK, "{\"ok\":true,\"revoked\":true}", new Dictionary<string, string>());
            }
            if (req.Method == HttpMethod.Get && path == "/v1/shares")
            {
                if (host == "alpha.example.com")
                {
                    await alphaGate.SignalArrivalAndWaitAsync();
                    return (HttpStatusCode.OK, $"{{\"shares\":[{ShareJson("alpha-share", item.Item.Id)}]}}", new Dictionary<string, string>());
                }
                if (host == "beta.example.com")
                {
                    return (HttpStatusCode.OK, $"{{\"shares\":[{ShareJson("beta-share", item.Item.Id)}]}}", new Dictionary<string, string>());
                }
            }
            return (HttpStatusCode.NotFound, "{}", new Dictionary<string, string>());
        });

        var security = new WorkspaceSecurityCoordinator(
            _bridge,
            secretStore: new InMemorySecretStore(),
            authClient: new TypicaAuthApiClient(transport));
        security.ConfigureManualPat("https://alpha.example.com", "pat_alpha");

        var clipboard = new InMemoryShareClipboardWriter();
        using var sessionProvider = new SecurityCoordinatorShareSessionProvider(security);
        using var controller = new PublicShareController(new PublicShareApiClient(transport), sessionProvider, clipboard);

        controller.Password = "draft-pw";
        controller.CustomSlug = "draft-slug";

        var alphaLoadTask = controller.LoadSharesAsync(item.Item);
        await alphaGate.WaitForArrivalAsync();
        Assert.True(controller.IsLoading);

        security.ConfigureManualPat("https://beta.example.com", "pat_beta");
        Assert.False(controller.IsLoading);
        Assert.Empty(controller.ActiveShares);
        Assert.Equal(string.Empty, controller.Password);
        Assert.Equal(string.Empty, controller.CustomSlug);

        alphaGate.Release();
        await alphaLoadTask;
        Assert.Empty(controller.ActiveShares);
        Assert.Null(controller.ErrorMessage);

        await controller.LoadSharesAsync(item.Item);
        Assert.Single(controller.ActiveShares);
        Assert.Equal("beta-share", controller.ActiveShares[0].Slug);
        Assert.Equal("https://beta.example.com", controller.ActiveEndpoint);

        var copied = controller.CopyShareLink(controller.ActiveShares[0]);
        Assert.Equal("https://beta.example.com/s/beta-share", copied);
        Assert.Equal(copied, clipboard.LastCopiedText);

        await security.LogoutAsync();
        Assert.False(controller.IsSignedIn);
        Assert.Empty(controller.ActiveShares);
        Assert.Null(controller.ActiveEndpoint);
        Assert.Null(controller.LastCopiedShareUrl);

        var reqCountAfterLogout = transport.Requests.Count;
        await controller.LoadSharesAsync(item.Item);
        Assert.NotNull(controller.ErrorMessage);
        Assert.Empty(controller.ActiveShares);
        Assert.Equal(reqCountAfterLogout, transport.Requests.Count);
    }

    [Fact]
    public async Task ItemShareCommandWiringAndCreatePreflightSaveAndSyncWorkEndToEnd()
    {
        var catalog = CommandPaletteEngine.BuildCatalog();
        Assert.Contains(catalog, entry => entry.Id == "item.share");

        var store = new WorkspaceStore(_bridge);
        store.BootstrapColdStart();
        var layout = new WorkspaceLayoutState(1280);
        var isAppLocked = false;
        var dispatcher = new WorkspaceCommandDispatcher(store, layout, isAppLocked: () => isAppLocked);

        Assert.False(dispatcher.Execute("item.share"));
        Assert.False(layout.IsShareDialogOpen);

        var created = store.CreateItem("Initial Title", "Initial Body");
        Assert.NotNull(created);

        isAppLocked = true;
        Assert.False(dispatcher.Execute("item.share"));
        Assert.False(layout.IsShareDialogOpen);

        isAppLocked = false;
        store.UpdateDraft("Edited Before Share", "Edited Body");
        Assert.True(dispatcher.Execute("item.share"));
        Assert.True(layout.IsShareDialogOpen);
        Assert.False(store.HasUnsavedChanges);
        Assert.Equal("Edited Before Share", store.SelectedItemDetail?.Item.Title);
        layout.CloseShareDialog();

        var latestRev = store.SelectedItemDetail!.Item.Revision;
        _bridge.PatchItem(created.Item.Id, new FfiItemPatch(
            Title: "External Bump",
            ContentInline: "External Body",
            ClearContent: false,
            FolderId: null,
            ClearFolder: false,
            Pinned: null,
            Archived: null,
            TagNames: null,
            BaseRevision: latestRev));
        store.UpdateDraft("Conflicting Draft", "Conflicting Body");
        Assert.False(dispatcher.Execute("item.share"));
        Assert.False(layout.IsShareDialogOpen);
        Assert.NotNull(store.ActiveConflict);

        store.ResolveConflictDiscardLocalDraft();
        Assert.Null(store.ActiveConflict);

        var syncCalls = 0;
        var syncShouldReject = true;
        await using var syncCoordinator = new SyncHubCoordinator(_bridge, () =>
        {
            Interlocked.Increment(ref syncCalls);
            if (syncShouldReject)
            {
                return new FfiSyncReport(0, 0, 1, 0, 1);
            }
            return new FfiSyncReport(0, 1, 0, 2, 0);
        });
        store.AttachSyncCoordinator(syncCoordinator);
        syncCoordinator.Configure(new WorkspaceSyncConfiguration("https://notes.example.com", "pat_preflight"));

        var postCalls = 0;
        var transport = new MockShareTransport((req, body) =>
        {
            if (req.Method == HttpMethod.Post && req.RequestUri!.AbsolutePath == "/v1/shares")
            {
                Interlocked.Increment(ref postCalls);
                Assert.Equal(string.Empty, req.RequestUri.Query);
                using var doc = JsonDocument.Parse(body);
                Assert.Equal(created.Item.Id, doc.RootElement.GetProperty("item_id").GetString());
                return Task.FromResult<(HttpStatusCode, string, IReadOnlyDictionary<string, string>)>((
                    HttpStatusCode.Created,
                    ShareJson("preflight-slug", created.Item.Id),
                    new Dictionary<string, string>()));
            }
            return Task.FromResult<(HttpStatusCode, string, IReadOnlyDictionary<string, string>)>((
                HttpStatusCode.NotFound,
                "{}",
                new Dictionary<string, string>()));
        });

        var sessionProvider = new MutableSessionProvider(new ShareAuthSession("https://notes.example.com", "pat_preflight"));
        using var controller = new PublicShareController(
            new PublicShareApiClient(transport),
            sessionProvider,
            workspaceStore: store,
            bridge: _bridge);

        store.UpdateDraft("Dirty Unsynced", "Dirty Body");
        var failedShare = await controller.CreateShareAsync(store.SelectedItemDetail!.Item);
        Assert.Null(failedShare);
        Assert.Equal(0, postCalls);
        Assert.True(syncCalls >= 1);
        Assert.NotNull(controller.ErrorMessage);

        syncShouldReject = false;
        var succeededShare = await controller.CreateShareAsync(store.SelectedItemDetail!.Item);
        Assert.NotNull(succeededShare);
        Assert.Equal("preflight-slug", succeededShare.Slug);
        Assert.Equal(1, postCalls);
        Assert.Null(controller.ErrorMessage);
    }
}

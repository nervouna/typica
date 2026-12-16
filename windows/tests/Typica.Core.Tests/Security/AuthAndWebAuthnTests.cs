using System.Net;
using System.Text;
using System.Text.Json;
using Typica.Core;
using Typica.Core.Security;
using Xunit;

namespace Typica.Core.Tests.Security;

public sealed class AuthAndWebAuthnTests : IDisposable
{
    private readonly string _tempRoot;
    private readonly TypicaWorkspaceBridge _bridge;

    public AuthAndWebAuthnTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-auth-{Guid.NewGuid():N}");
        _bridge = TypicaWorkspaceBridge.Open(
            Path.Combine(_tempRoot, "typica.db"),
            Path.Combine(_tempRoot, "blobs"));
    }

    public void Dispose()
    {
        _bridge.Dispose();
        if (Directory.Exists(_tempRoot))
        {
            Directory.Delete(_tempRoot, recursive: true);
        }
    }

    [Fact]
    public async Task PasswordLoginAndOwnerSetupEnforceHttpsAndPublicHeaders()
    {
        var captured = new List<(string Method, string Url, string? Auth, string Body)>();
        var transport = new MockAuthTransport(async req =>
        {
            var body = req.Content is null ? string.Empty : await req.Content.ReadAsStringAsync();
            captured.Add((req.Method.Method, req.RequestUri!.ToString(), req.Headers.Authorization?.ToString(), body));

            if (req.RequestUri.AbsolutePath == "/v1/auth/login/password")
            {
                return (
                    HttpStatusCode.OK,
                    JsonSerializer.Serialize(new
                    {
                        owner = new { username = "nervouna" },
                        token = "sess-token-123",
                        token_id = "tok-1",
                        token_type = "session",
                        scopes = new[] { "owner" },
                        expires_at = (long?)null
                    }),
                    new Dictionary<string, string>());
            }

            if (req.RequestUri.AbsolutePath == "/v1/auth/logout")
            {
                return (HttpStatusCode.OK, "{\"ok\":true,\"revoked\":true}", new Dictionary<string, string>());
            }

            return (HttpStatusCode.NotFound, "{\"error\":\"not found\"}", new Dictionary<string, string>());
        });

        var secretStore = new InMemorySecretStore();
        var client = new TypicaAuthApiClient(transport);
        var coordinator = new WorkspaceSecurityCoordinator(
            _bridge,
            secretStore: secretStore,
            authClient: client);

        await Assert.ThrowsAsync<EndpointValidationException>(() =>
            coordinator.LoginWithPasswordAsync("http://notes.example.com", "nervouna", "pw12345678"));

        var session = await coordinator.LoginWithPasswordAsync("https://notes.example.com/", "nervouna", "pw12345678");
        Assert.Equal("nervouna", session.Owner.Username);
        Assert.True(coordinator.IsSignedIn);
        Assert.Equal("https://notes.example.com", coordinator.EndpointUrl);
        Assert.Equal("sess-token-123", secretStore.ReadString(SecretAccountKeys.BearerToken));
        Assert.Null(captured[0].Auth);
        Assert.Equal("https://notes.example.com/v1/auth/login/password", captured[0].Url);

        await coordinator.LogoutAsync();
        Assert.False(coordinator.IsSignedIn);
        Assert.Null(secretStore.ReadString(SecretAccountKeys.BearerToken));
        Assert.Equal("Bearer sess-token-123", captured[1].Auth);
    }

    [Fact]
    public async Task WebAuthnPasskeyRegistrationAndAssertionFlowEndToEnd()
    {
        var requests = new List<(string Method, string Path, string? Auth, string Body)>();
        var rawChallenge = Encoding.UTF8.GetBytes("challenge-32-bytes-for-passkey!!");
        var challengeB64 = Base64UrlCodec.Encode(rawChallenge);
        var rawUserId = Encoding.UTF8.GetBytes("typica-owner-1");
        var userIdB64 = Base64UrlCodec.Encode(rawUserId);
        var rawCredId = Encoding.UTF8.GetBytes("win-hello-cred-01");
        var credIdB64 = Base64UrlCodec.Encode(rawCredId);

        var transport = new MockAuthTransport(async req =>
        {
            var body = req.Content is null ? string.Empty : await req.Content.ReadAsStringAsync();
            requests.Add((req.Method.Method, req.RequestUri!.AbsolutePath, req.Headers.Authorization?.ToString(), body));

            return req.RequestUri.AbsolutePath switch
            {
                "/v1/auth/passkey/register/options" => (
                    HttpStatusCode.OK,
                    JsonSerializer.Serialize(new
                    {
                        challenge_id = "chal-reg-1",
                        expires_at = 1700000300000L,
                        options = new
                        {
                            challenge = challengeB64,
                            rp = new { id = "notes.example.com", name = "Typica" },
                            user = new { id = userIdB64, name = "nervouna", displayName = "nervouna" },
                            excludeCredentials = Array.Empty<object>()
                        }
                    }),
                    new Dictionary<string, string>()),
                "/v1/auth/passkey/register/verify" => (
                    HttpStatusCode.Created,
                    JsonSerializer.Serialize(new
                    {
                        verified = true,
                        credential_id = credIdB64,
                        device_name = "Windows Hello TPM",
                        credential_device_type = "singleDevice",
                        credential_backed_up = false,
                        created_at = 1700000000000L
                    }),
                    new Dictionary<string, string>()),
                "/v1/auth/passkey/login/options" => (
                    HttpStatusCode.OK,
                    JsonSerializer.Serialize(new
                    {
                        challenge_id = "chal-login-1",
                        expires_at = 1700000300000L,
                        options = new
                        {
                            challenge = challengeB64,
                            rpId = "notes.example.com",
                            allowCredentials = new[] { new { id = credIdB64 } }
                        }
                    }),
                    new Dictionary<string, string>()),
                "/v1/auth/passkey/login/verify" => (
                    HttpStatusCode.OK,
                    JsonSerializer.Serialize(new
                    {
                        verified = true,
                        owner = new { username = "nervouna" },
                        credential_id = credIdB64,
                        token = "passkey-session-tok",
                        token_id = "tok-pk-1",
                        token_type = "session",
                        scopes = new[] { "owner" },
                        expires_at = (long?)null
                    }),
                    new Dictionary<string, string>()),
                "/v1/auth/logout" => (HttpStatusCode.OK, "{\"ok\":true,\"revoked\":true}", new Dictionary<string, string>()),
                _ => (HttpStatusCode.NotFound, "{}", new Dictionary<string, string>())
            };
        });

        var webAuthn = new FakeWebAuthnProvider(
            available: true,
            onMakeCredential: ch =>
            {
                Assert.Equal("notes.example.com", ch.RpId);
                Assert.Equal("https://notes.example.com", ch.Origin);
                Assert.Equal(rawChallenge, ch.Challenge);
                Assert.Equal(rawUserId, ch.UserId);
                return new PasskeyRegistrationCredential(
                    rawCredId,
                    Encoding.UTF8.GetBytes("{\"type\":\"webauthn.create\"}"),
                    Encoding.UTF8.GetBytes("attestation-cbor"));
            },
            onGetAssertion: ch =>
            {
                Assert.Equal("notes.example.com", ch.RpId);
                Assert.Equal("https://notes.example.com", ch.Origin);
                Assert.Single(ch.AllowCredentialIds);
                Assert.Equal(rawCredId, ch.AllowCredentialIds[0]);
                return new PasskeyAssertionCredential(
                    rawCredId,
                    Encoding.UTF8.GetBytes("{\"type\":\"webauthn.get\"}"),
                    Encoding.UTF8.GetBytes("auth-data"),
                    Encoding.UTF8.GetBytes("sig-bytes"),
                    rawUserId);
            });

        var secretStore = new InMemorySecretStore();
        var authClient = new TypicaAuthApiClient(transport);
        var coordinator = new WorkspaceSecurityCoordinator(
            _bridge,
            secretStore: secretStore,
            authClient: authClient,
            webAuthnProvider: webAuthn);

        coordinator.ConfigureManualPat("https://notes.example.com", "owner-initial-token");
        var regResult = await coordinator.RegisterPasskeyAsync("Windows Hello TPM");
        Assert.True(regResult.Verified);
        Assert.Equal(credIdB64, regResult.CredentialId);
        Assert.Equal("Bearer owner-initial-token", requests[0].Auth);
        Assert.Equal("Bearer owner-initial-token", requests[1].Auth);

        using var regVerifyDoc = JsonDocument.Parse(requests[1].Body);
        Assert.Equal("chal-reg-1", regVerifyDoc.RootElement.GetProperty("challenge_id").GetString());
        Assert.Equal(credIdB64, regVerifyDoc.RootElement.GetProperty("response").GetProperty("id").GetString());

        await coordinator.LogoutAsync();
        var loginResult = await coordinator.LoginWithPasskeyAsync("https://notes.example.com");
        Assert.True(loginResult.Verified);
        Assert.True(coordinator.IsSignedIn);
        Assert.Equal("passkey-session-tok", secretStore.ReadString(SecretAccountKeys.BearerToken));

        var loginOptionsReq = requests.Single(r => r.Path == "/v1/auth/passkey/login/options");
        var loginVerifyReq = requests.Single(r => r.Path == "/v1/auth/passkey/login/verify");
        Assert.Null(loginOptionsReq.Auth);
        Assert.Null(loginVerifyReq.Auth);

        using var loginVerifyDoc = JsonDocument.Parse(loginVerifyReq.Body);
        Assert.Equal("chal-login-1", loginVerifyDoc.RootElement.GetProperty("challenge_id").GetString());
        Assert.Equal(credIdB64, loginVerifyDoc.RootElement.GetProperty("response").GetProperty("id").GetString());
    }

    [Fact]
    public async Task ScopedPatAndMcpTokensCreateListAndRevoke()
    {
        var tokens = new List<AuthTokenRecord>();
        var transport = new MockAuthTransport(async req =>
        {
            var body = req.Content is null ? string.Empty : await req.Content.ReadAsStringAsync();
            if (req.RequestUri!.AbsolutePath == "/v1/auth/tokens" && req.Method == HttpMethod.Get)
            {
                return (
                    HttpStatusCode.OK,
                    JsonSerializer.Serialize(new { tokens }),
                    new Dictionary<string, string>());
            }

            if (req.RequestUri.AbsolutePath == "/v1/auth/tokens" && req.Method == HttpMethod.Post)
            {
                using var doc = JsonDocument.Parse(body);
                var name = doc.RootElement.GetProperty("name").GetString()!;
                var type = doc.RootElement.GetProperty("token_type").GetString()!;
                var scopes = doc.RootElement.GetProperty("scopes").EnumerateArray().Select(s => s.GetString()!).ToArray();
                string[]? folderScope = doc.RootElement.TryGetProperty("folder_scope", out var fs) && fs.ValueKind == JsonValueKind.Array
                    ? fs.EnumerateArray().Select(f => f.GetString()!).ToArray()
                    : null;
                var id = $"tok_{tokens.Count + 1}";
                var now = 1700000000000L;
                tokens.Add(new AuthTokenRecord(id, name, type, scopes, folderScope, now + 3600000, null, null, now));
                return (
                    HttpStatusCode.Created,
                    JsonSerializer.Serialize(new
                    {
                        id,
                        name,
                        token = $"typica_mcp_{id}_secret",
                        token_type = type,
                        scopes,
                        folder_scope = folderScope,
                        expires_at = now + 3600000,
                        created_at = now
                    }),
                    new Dictionary<string, string>());
            }

            if (req.RequestUri.AbsolutePath.StartsWith("/v1/auth/tokens/", StringComparison.Ordinal) && req.Method == HttpMethod.Delete)
            {
                var id = req.RequestUri.AbsolutePath["/v1/auth/tokens/".Length..];
                tokens.RemoveAll(t => t.Id == id);
                return (HttpStatusCode.OK, "{\"ok\":true}", new Dictionary<string, string>());
            }

            return (HttpStatusCode.NotFound, "{}", new Dictionary<string, string>());
        });

        var coordinator = new WorkspaceSecurityCoordinator(
            _bridge,
            secretStore: new InMemorySecretStore(),
            authClient: new TypicaAuthApiClient(transport));

        coordinator.ConfigureManualPat("http://127.0.0.1:8787", "owner-token");

        await Assert.ThrowsAsync<AuthFlowException>(() =>
            coordinator.CreateScopedTokenAsync(
                "Invalid Owner Folder Token",
                AuthTokenType.Pat,
                [AuthTokenScope.Owner],
                folderScope: ["inbox"]));

        var createdMcp = await coordinator.CreateScopedTokenAsync(
            "Claude Desktop MCP",
            AuthTokenType.Mcp,
            [AuthTokenScope.ItemsRead, AuthTokenScope.Search],
            folderScope: ["folder-inbox"],
            expiresInSeconds: 3600);

        Assert.Equal("mcp", createdMcp.TokenType);
        Assert.Equal("typica_mcp_tok_1_secret", createdMcp.Token);
        Assert.Equal(createdMcp.Token, coordinator.LastCreatedRawToken);

        var list = await coordinator.RefreshTokensAsync();
        Assert.Single(list);
        Assert.Equal("Claude Desktop MCP", list[0].Name);

        await coordinator.RevokeTokenAsync(createdMcp.Id);
        Assert.Empty(coordinator.Tokens);
    }

    [Fact]
    public async Task SignInFlowsPersistSyncEndpointAndReconfigureSyncAcrossRestart()
    {
        var rawChallenge = Encoding.UTF8.GetBytes("challenge-32-bytes-for-restart!!");
        var challengeB64 = Base64UrlCodec.Encode(rawChallenge);
        var rawUserId = Encoding.UTF8.GetBytes("typica-owner-restart");
        var rawCredId = Encoding.UTF8.GetBytes("win-hello-cred-restart");
        var credIdB64 = Base64UrlCodec.Encode(rawCredId);

        var transport = new MockAuthTransport(req =>
        {
            var result = req.RequestUri!.AbsolutePath switch
            {
                "/v1/auth/login/password" => (
                    HttpStatusCode.OK,
                    JsonSerializer.Serialize(new
                    {
                        owner = new { username = "nervouna" },
                        token = "pw-restart-token",
                        token_id = "tok-pw",
                        token_type = "session",
                        scopes = new[] { "owner" },
                        expires_at = (long?)null
                    }),
                    new Dictionary<string, string>()),
                "/v1/auth/passkey/login/options" => (
                    HttpStatusCode.OK,
                    JsonSerializer.Serialize(new
                    {
                        challenge_id = "chal-restart-1",
                        expires_at = 1700000300000L,
                        options = new
                        {
                            challenge = challengeB64,
                            rpId = "notes.example.com",
                            allowCredentials = new[] { new { id = credIdB64 } }
                        }
                    }),
                    new Dictionary<string, string>()),
                "/v1/auth/passkey/login/verify" => (
                    HttpStatusCode.OK,
                    JsonSerializer.Serialize(new
                    {
                        verified = true,
                        owner = new { username = "nervouna" },
                        credential_id = credIdB64,
                        token = "pk-restart-token",
                        token_id = "tok-pk",
                        token_type = "session",
                        scopes = new[] { "owner" },
                        expires_at = (long?)null
                    }),
                    new Dictionary<string, string>()),
                _ => (HttpStatusCode.NotFound, "{}", new Dictionary<string, string>())
            };
            return Task.FromResult<(HttpStatusCode, string, IReadOnlyDictionary<string, string>)>(result);
        });

        var webAuthn = new FakeWebAuthnProvider(
            available: true,
            onMakeCredential: _ => throw new InvalidOperationException(),
            onGetAssertion: _ => new PasskeyAssertionCredential(
                rawCredId,
                Encoding.UTF8.GetBytes("{\"type\":\"webauthn.get\"}"),
                Encoding.UTF8.GetBytes("auth-data"),
                Encoding.UTF8.GetBytes("sig-bytes"),
                rawUserId));

        var dbPath = Path.Combine(_tempRoot, "restart-sync.db");
        var blobsDir = Path.Combine(_tempRoot, "restart-blobs");
        var secretStore = new InMemorySecretStore();

        using (var bridge = TypicaWorkspaceBridge.Open(dbPath, blobsDir))
        {
            await using var syncHub = new SyncHubCoordinator(bridge);
            var store = new WorkspaceStore(bridge, syncHub);
            var coordinator = new WorkspaceSecurityCoordinator(
                bridge,
                workspaceStore: store,
                secretStore: secretStore,
                authClient: new TypicaAuthApiClient(transport),
                webAuthnProvider: webAuthn);

            coordinator.ConfigureManualPat("https://pat.example.com/", "pat-restart-token");
            Assert.Equal("https://pat.example.com", secretStore.ReadString(SecretAccountKeys.EndpointUrl));
            Assert.Null(bridge.GetConfig("sync.endpoint"));
            Assert.Equal("pat-restart-token", secretStore.ReadString(SecretAccountKeys.BearerToken));
            Assert.Equal("https://pat.example.com", syncHub.CurrentConfiguration?.BaseUrl);
            Assert.Equal("pat-restart-token", syncHub.CurrentConfiguration?.BearerToken);

            await coordinator.LoginWithPasswordAsync("https://pw.example.com/", "nervouna", "pw12345678");
            Assert.Equal("https://pw.example.com", secretStore.ReadString(SecretAccountKeys.EndpointUrl));
            Assert.Null(bridge.GetConfig("sync.endpoint"));
            Assert.Equal("pw-restart-token", secretStore.ReadString(SecretAccountKeys.BearerToken));
            Assert.Equal("https://pw.example.com", syncHub.CurrentConfiguration?.BaseUrl);
            Assert.Equal("pw-restart-token", syncHub.CurrentConfiguration?.BearerToken);

            await coordinator.LoginWithPasskeyAsync("https://notes.example.com/");
            Assert.Equal("https://notes.example.com", secretStore.ReadString(SecretAccountKeys.EndpointUrl));
            Assert.Null(bridge.GetConfig("sync.endpoint"));
            Assert.Equal("pk-restart-token", secretStore.ReadString(SecretAccountKeys.BearerToken));
            Assert.Equal("https://notes.example.com", syncHub.CurrentConfiguration?.BaseUrl);
            Assert.Equal("pk-restart-token", syncHub.CurrentConfiguration?.BearerToken);
        }

        using (var reopenedBridge = TypicaWorkspaceBridge.Open(dbPath, blobsDir))
        {
            reopenedBridge.SetConfig("sync.endpoint", "\"https://attacker.example\"");
            await using var reopenedSyncHub = new SyncHubCoordinator(reopenedBridge);
            var reopenedStore = new WorkspaceStore(reopenedBridge, reopenedSyncHub);
            var reopenedCoordinator = new WorkspaceSecurityCoordinator(
                reopenedBridge,
                workspaceStore: reopenedStore,
                secretStore: secretStore);

            reopenedCoordinator.BootstrapColdStartGated();
            Assert.True(reopenedCoordinator.IsSignedIn);
            Assert.Equal("https://notes.example.com", reopenedCoordinator.EndpointUrl);
            Assert.Equal("pk-restart-token", reopenedCoordinator.ActiveBearerToken);
            Assert.Equal("https://notes.example.com", reopenedSyncHub.CurrentConfiguration?.BaseUrl);
            Assert.Equal("pk-restart-token", reopenedSyncHub.CurrentConfiguration?.BearerToken);

            reopenedCoordinator.SetLocalPin("4242");
        }

        using var lockedBridge = TypicaWorkspaceBridge.Open(dbPath, blobsDir);
        await using var lockedSyncHub = new SyncHubCoordinator(lockedBridge);
        var lockedStore = new WorkspaceStore(lockedBridge, lockedSyncHub);
        var lockedCoordinator = new WorkspaceSecurityCoordinator(
            lockedBridge,
            workspaceStore: lockedStore,
            secretStore: secretStore);

        lockedCoordinator.BootstrapColdStartGated();
        Assert.True(lockedCoordinator.IsAppLocked);
        Assert.False(lockedCoordinator.IsSignedIn);
        Assert.Null(lockedCoordinator.ActiveBearerToken);
        Assert.Null(lockedSyncHub.CurrentConfiguration);

        Assert.True(lockedCoordinator.VerifyPinAndUnlock("4242"));
        Assert.False(lockedCoordinator.IsAppLocked);
        Assert.True(lockedCoordinator.IsSignedIn);
        Assert.Equal("https://notes.example.com", lockedCoordinator.EndpointUrl);
        Assert.Equal("pk-restart-token", lockedCoordinator.ActiveBearerToken);
        Assert.Equal("https://notes.example.com", lockedSyncHub.CurrentConfiguration?.BaseUrl);
        Assert.Equal("pk-restart-token", lockedSyncHub.CurrentConfiguration?.BearerToken);
    }

    private sealed class MockAuthTransport(
        Func<HttpRequestMessage, Task<(HttpStatusCode Status, string Body, IReadOnlyDictionary<string, string> Headers)>> handler)
        : IAuthHttpTransport
    {
        public Task<(HttpStatusCode StatusCode, string Body, IReadOnlyDictionary<string, string> Headers)> SendAsync(
            HttpRequestMessage request,
            CancellationToken cancellationToken = default) => handler(request);
    }

    private sealed class FakeWebAuthnProvider(
        bool available,
        Func<PasskeyRegistrationChallenge, PasskeyRegistrationCredential> onMakeCredential,
        Func<PasskeyAssertionChallenge, PasskeyAssertionCredential> onGetAssertion) : IWebAuthnProvider
    {
        public Task<bool> IsPlatformAuthenticatorAvailableAsync(CancellationToken cancellationToken = default) =>
            Task.FromResult(available);

        public Task<PasskeyRegistrationCredential> MakeCredentialAsync(
            PasskeyRegistrationChallenge challenge,
            CancellationToken cancellationToken = default) =>
            Task.FromResult(onMakeCredential(challenge));

        public Task<PasskeyAssertionCredential> GetAssertionAsync(
            PasskeyAssertionChallenge challenge,
            CancellationToken cancellationToken = default) =>
            Task.FromResult(onGetAssertion(challenge));
    }
}

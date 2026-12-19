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

    [Fact]
    public async Task PasskeyListAndRevokeFlowViaMockServerEncodesIdsAndHandlesErrors()
    {
        using var server = new MockSyncHttpAndWsServer("owner_session_pk");
        server.AddNonSessionOwnerToken("owner_pat_only");
        server.AddNonOwnerToken("scoped_reader_tok");
        server.SeedPasskey(new MockSyncHttpAndWsServer.SeededPasskey(
            "cred+abc/123=xyz",
            "Windows Hello Laptop",
            ["internal", "hybrid"],
            1700000001000L,
            1700000005000L));
        server.SeedPasskey(new MockSyncHttpAndWsServer.SeededPasskey(
            "cred-secondary",
            "YubiKey 5C",
            ["usb"],
            1700000002000L,
            null));

        using var transport = new HttpClientAuthTransport();
        var authClient = new TypicaAuthApiClient(transport);
        var coordinator = new WorkspaceSecurityCoordinator(
            _bridge,
            secretStore: new InMemorySecretStore(),
            authClient: authClient);

        await Assert.ThrowsAsync<AuthFlowException>(() => coordinator.RefreshPasskeysAsync());
        await Assert.ThrowsAsync<AuthFlowException>(() => coordinator.RevokePasskeyAsync("cred-secondary"));

        coordinator.ConfigureManualPat(server.BaseUrl, "scoped_reader_tok");
        var listForbiddenEx = await Assert.ThrowsAsync<AuthFlowException>(() => coordinator.RefreshPasskeysAsync());
        Assert.Equal(AuthErrorKind.Forbidden, listForbiddenEx.Kind);
        Assert.Equal(403, listForbiddenEx.StatusCode);

        coordinator.ConfigureManualPat(server.BaseUrl, "owner_pat_only");
        var patListed = await coordinator.RefreshPasskeysAsync();
        Assert.Equal(2, patListed.Count);
        var revokeForbiddenEx = await Assert.ThrowsAsync<AuthFlowException>(() => coordinator.RevokePasskeyAsync("cred-secondary"));
        Assert.Equal(AuthErrorKind.Forbidden, revokeForbiddenEx.Kind);
        Assert.Equal(403, revokeForbiddenEx.StatusCode);
        Assert.Equal(2, coordinator.Passkeys.Count);

        coordinator.ConfigureManualPat(server.BaseUrl, "owner_session_pk");
        var emptyRevokeEx = await Assert.ThrowsAsync<AuthFlowException>(() => coordinator.RevokePasskeyAsync("   "));
        Assert.Equal(AuthErrorKind.InvalidInput, emptyRevokeEx.Kind);

        var passkeys = await coordinator.RefreshPasskeysAsync();
        Assert.Equal(2, passkeys.Count);
        Assert.Equal("cred-secondary", passkeys[0].CredentialId);
        Assert.Null(passkeys[0].LastUsedAt);
        Assert.Equal("cred+abc/123=xyz", passkeys[1].CredentialId);
        Assert.Equal(1700000005000L, passkeys[1].LastUsedAt);

        var revoked = await coordinator.RevokePasskeyAsync("  cred+abc/123=xyz  ");
        Assert.True(revoked.Ok);
        Assert.True(revoked.Deleted);
        Assert.Equal("cred+abc/123=xyz", revoked.CredentialId);
        Assert.Single(coordinator.Passkeys);
        Assert.Equal("cred-secondary", coordinator.Passkeys[0].CredentialId);
        Assert.Single(server.CurrentPasskeys());

        var deletePaths = server.RecordedHttpRequests()
            .Where(r => r.Method == "DELETE" && r.Path.StartsWith("/v1/auth/passkeys/", StringComparison.Ordinal))
            .Select(r => r.Path)
            .ToArray();
        Assert.Equal(
            ["/v1/auth/passkeys/cred-secondary", "/v1/auth/passkeys/cred%2Babc%2F123%3Dxyz"],
            deletePaths);

        var notFoundEx = await Assert.ThrowsAsync<AuthFlowException>(() => coordinator.RevokePasskeyAsync("missing-cred"));
        Assert.Equal(AuthErrorKind.HttpError, notFoundEx.Kind);
        Assert.Equal(404, notFoundEx.StatusCode);
        Assert.Single(coordinator.Passkeys);
    }

    [Fact]
    public async Task OwnerPasswordRotationValidatesInputsAndHandlesServerResponsesViaMockServer()
    {
        using var server = new MockSyncHttpAndWsServer("owner_session_pw");
        server.AddNonSessionOwnerToken("owner_pat_pw");
        server.SetOwnerPassword("old-secret-1234", otherActiveSessions: 3);

        using var transport = new HttpClientAuthTransport();
        var authClient = new TypicaAuthApiClient(transport);
        var coordinator = new WorkspaceSecurityCoordinator(
            _bridge,
            secretStore: new InMemorySecretStore(),
            authClient: authClient);

        var notSignedInEx = await Assert.ThrowsAsync<AuthFlowException>(() =>
            coordinator.ChangePasswordAsync("old-secret-1234", "new-secret-1234", "new-secret-1234"));
        Assert.Equal(AuthErrorKind.NotSignedIn, notSignedInEx.Kind);

        coordinator.ConfigureManualPat(server.BaseUrl, "owner_pat_pw");
        var patForbiddenEx = await Assert.ThrowsAsync<AuthFlowException>(() =>
            coordinator.ChangePasswordAsync("old-secret-1234", "new-secret-1234", "new-secret-1234"));
        Assert.Equal(AuthErrorKind.Forbidden, patForbiddenEx.Kind);
        Assert.Equal(403, patForbiddenEx.StatusCode);

        coordinator.ConfigureManualPat(server.BaseUrl, "owner_session_pw");

        var emptyCurrentEx = await Assert.ThrowsAsync<AuthFlowException>(() =>
            coordinator.ChangePasswordAsync(string.Empty, "new-secret-1234", "new-secret-1234"));
        Assert.Equal(AuthErrorKind.InvalidInput, emptyCurrentEx.Kind);

        var shortNewEx = await Assert.ThrowsAsync<AuthFlowException>(() =>
            coordinator.ChangePasswordAsync("old-secret-1234", "short", "short"));
        Assert.Equal(AuthErrorKind.InvalidInput, shortNewEx.Kind);

        var tooLongNewEx = await Assert.ThrowsAsync<AuthFlowException>(() =>
            coordinator.ChangePasswordAsync("old-secret-1234", new string('a', 1025), new string('a', 1025)));
        Assert.Equal(AuthErrorKind.InvalidInput, tooLongNewEx.Kind);

        var mismatchEx = await Assert.ThrowsAsync<AuthFlowException>(() =>
            coordinator.ChangePasswordAsync("old-secret-1234", "new-secret-1234", "different-secret"));
        Assert.Equal(AuthErrorKind.InvalidInput, mismatchEx.Kind);

        Assert.DoesNotContain(server.RecordedHttpRequests(), r => r.Method == "PUT" && r.Path == "/v1/auth/password" && r.Body.Contains("different-secret", StringComparison.Ordinal));

        var wrongCurrentEx = await Assert.ThrowsAsync<AuthFlowException>(() =>
            coordinator.ChangePasswordAsync("wrong-current", "new-secret-1234", "new-secret-1234"));
        Assert.Equal(AuthErrorKind.Unauthorized, wrongCurrentEx.Kind);
        Assert.Equal(401, wrongCurrentEx.StatusCode);
        Assert.Null(coordinator.LastPasswordRotation);

        server.QueuePasswordRateLimit(45);
        var rateLimitedEx = await Assert.ThrowsAsync<AuthFlowException>(() =>
            coordinator.ChangePasswordAsync("old-secret-1234", "new-secret-1234", "new-secret-1234"));
        Assert.Equal(AuthErrorKind.RateLimited, rateLimitedEx.Kind);
        Assert.Equal(429, rateLimitedEx.StatusCode);
        Assert.Contains("45", rateLimitedEx.Message, StringComparison.Ordinal);
        Assert.Null(coordinator.LastPasswordRotation);

        var firstRotation = await coordinator.ChangePasswordAsync(
            "old-secret-1234",
            "new-secret-1234",
            "new-secret-1234",
            revokeOtherSessions: false);
        Assert.True(firstRotation.Ok);
        Assert.Equal(0, firstRotation.RevokedSessions);
        Assert.Equal("new-secret-1234", server.CurrentOwnerPassword());
        Assert.Equal(firstRotation, coordinator.LastPasswordRotation);

        var secondRotation = await authClient.ChangePasswordAsync(
            server.BaseUrl,
            "owner_session_pw",
            "new-secret-1234",
            "final-secret-5678",
            revokeOtherSessions: true);
        Assert.True(secondRotation.Ok);
        Assert.Equal(3, secondRotation.RevokedSessions);
        Assert.Equal("final-secret-5678", server.CurrentOwnerPassword());

        var putBodies = server.RecordedHttpRequests()
            .Where(r => r.Method == "PUT" && r.Path == "/v1/auth/password")
            .Select(r => r.Body)
            .ToList();
        Assert.Contains(putBodies, body =>
        {
            using var doc = JsonDocument.Parse(body);
            return doc.RootElement.GetProperty("current_password").GetString() == "old-secret-1234"
                && doc.RootElement.GetProperty("new_password").GetString() == "new-secret-1234"
                && doc.RootElement.GetProperty("revoke_other_sessions").GetBoolean() == false;
        });
    }

    [Fact]
    public async Task PasskeyAndPasswordStateClearsOnLogoutEndpointSwitchLockAndDiscardsStaleResponses()
    {
        using var serverA = new MockSyncHttpAndWsServer("owner_a");
        using var serverB = new MockSyncHttpAndWsServer("owner_b");
        serverA.SetOwnerPassword("pass-a-123456", otherActiveSessions: 2);
        serverA.SeedPasskey(new MockSyncHttpAndWsServer.SeededPasskey(
            "cred-server-a",
            "Surface Laptop",
            ["internal"],
            1700000000000L,
            null));
        serverB.SeedPasskey(new MockSyncHttpAndWsServer.SeededPasskey(
            "cred-server-b",
            "Desktop Key",
            ["usb"],
            1700000010000L,
            null));

        using var transport = new HttpClientAuthTransport();
        var authClient = new TypicaAuthApiClient(transport);
        var coordinator = new WorkspaceSecurityCoordinator(
            _bridge,
            secretStore: new InMemorySecretStore(),
            authClient: authClient);

        coordinator.ConfigureManualPat(serverA.BaseUrl, "owner_a");
        await coordinator.RefreshPasskeysAsync();
        await coordinator.ChangePasswordAsync("pass-a-123456", "pass-a-next-789", "pass-a-next-789");
        Assert.Single(coordinator.Passkeys);
        Assert.NotNull(coordinator.LastPasswordRotation);

        await coordinator.LogoutAsync();
        Assert.Empty(coordinator.Passkeys);
        Assert.Null(coordinator.LastPasswordRotation);

        coordinator.ConfigureManualPat(serverA.BaseUrl, "owner_a");
        await coordinator.RefreshPasskeysAsync();
        await coordinator.ChangePasswordAsync("pass-a-next-789", "pass-a-third-000", "pass-a-third-000");
        Assert.Single(coordinator.Passkeys);
        Assert.NotNull(coordinator.LastPasswordRotation);

        coordinator.ConfigureManualPat(serverB.BaseUrl, "owner_b");
        Assert.Empty(coordinator.Passkeys);
        Assert.Null(coordinator.LastPasswordRotation);

        await coordinator.RefreshPasskeysAsync();
        Assert.Single(coordinator.Passkeys);
        Assert.Equal("cred-server-b", coordinator.Passkeys[0].CredentialId);

        coordinator.SetLocalPin("4242");
        coordinator.LockWorkspace(LockReason.UserInitiated);
        Assert.Empty(coordinator.Passkeys);
        Assert.Null(coordinator.LastPasswordRotation);
        Assert.True(coordinator.VerifyPinAndUnlock("4242"));
        Assert.Empty(coordinator.Passkeys);
        Assert.Null(coordinator.LastPasswordRotation);

        var arrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var release = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        serverB.SetRequestGate("GET /v1/auth/passkeys", arrival, release);

        var inFlightRefresh = coordinator.RefreshPasskeysAsync();
        await arrival.Task.WaitAsync(TimeSpan.FromSeconds(5));

        await coordinator.LogoutAsync();
        release.SetResult();

        var staleResult = await inFlightRefresh;
        Assert.Empty(staleResult);
        Assert.Empty(coordinator.Passkeys);
    }

    [Fact]
    public async Task ReplacingOwnerSessionWithScopedPatAtSameEndpointClearsCachedPasskeys()
    {
        using var server = new MockSyncHttpAndWsServer("owner_session_same_ep");
        server.AddNonOwnerToken("scoped_pat_same_ep");
        server.SetOwnerPassword("owner-pw-123456", otherActiveSessions: 1);
        server.SeedPasskey(new MockSyncHttpAndWsServer.SeededPasskey(
            "cred-owner-1",
            "Owner Hello",
            ["internal"],
            1700000000000L,
            null));

        using var transport = new HttpClientAuthTransport();
        var authClient = new TypicaAuthApiClient(transport);
        var coordinator = new WorkspaceSecurityCoordinator(
            _bridge,
            secretStore: new InMemorySecretStore(),
            authClient: authClient);

        coordinator.ConfigureManualPat(server.BaseUrl, "owner_session_same_ep");
        await coordinator.RefreshPasskeysAsync();
        await coordinator.ChangePasswordAsync("owner-pw-123456", "owner-pw-654321", "owner-pw-654321");
        Assert.Single(coordinator.Passkeys);
        Assert.NotNull(coordinator.LastPasswordRotation);

        coordinator.ConfigureManualPat(server.BaseUrl, "scoped_pat_same_ep");
        Assert.Empty(coordinator.Passkeys);
        Assert.Null(coordinator.LastPasswordRotation);

        var forbiddenEx = await Assert.ThrowsAsync<AuthFlowException>(() => coordinator.RefreshPasskeysAsync());
        Assert.Equal(AuthErrorKind.Forbidden, forbiddenEx.Kind);
        Assert.Empty(coordinator.Passkeys);
    }

    [Fact]
    public async Task LogoutBlocksNewAuthOpsImmediatelyAndDiscardsInFlightRefreshAfterClearance()
    {
        using var server = new MockSyncHttpAndWsServer("owner_logout_race");
        server.SeedPasskey(new MockSyncHttpAndWsServer.SeededPasskey(
            "cred-logout-race",
            "Hello Key",
            ["internal"],
            1700000000000L,
            null));

        using var transport = new HttpClientAuthTransport();
        var authClient = new TypicaAuthApiClient(transport);
        var coordinator = new WorkspaceSecurityCoordinator(
            _bridge,
            secretStore: new InMemorySecretStore(),
            authClient: authClient);

        coordinator.ConfigureManualPat(server.BaseUrl, "owner_logout_race");

        var propertyEvents = new List<(string? PropertyName, bool IsSignedIn, bool IsLoggingOut)>();
        coordinator.PropertyChanged += (_, e) =>
            propertyEvents.Add((e.PropertyName, coordinator.IsSignedIn, coordinator.IsLoggingOut));

        var logoutArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var logoutRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        server.SetRequestGate("POST /v1/auth/logout", logoutArrival, logoutRelease);

        var logoutTask = coordinator.LogoutAsync();
        await logoutArrival.Task.WaitAsync(TimeSpan.FromSeconds(5));

        Assert.True(coordinator.IsLoggingOut);
        Assert.False(coordinator.IsSignedIn);
        Assert.Contains(propertyEvents, e => e.PropertyName == nameof(WorkspaceSecurityCoordinator.IsLoggingOut) && e.IsLoggingOut);
        Assert.DoesNotContain(propertyEvents, e => e.PropertyName == nameof(WorkspaceSecurityCoordinator.IsSignedIn));

        var duringLogoutEx = await Assert.ThrowsAsync<AuthFlowException>(() => coordinator.RefreshPasskeysAsync());
        Assert.Equal(AuthErrorKind.NotSignedIn, duringLogoutEx.Kind);

        logoutRelease.SetResult();
        await logoutTask;
        Assert.Empty(coordinator.Passkeys);
        Assert.False(coordinator.IsLoggingOut);
        Assert.False(coordinator.IsSignedIn);
        Assert.Contains(propertyEvents, e => e.PropertyName == nameof(WorkspaceSecurityCoordinator.IsSignedIn) && !e.IsSignedIn);

        var failLogoutArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var failLogoutRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var failingLogoutTransport = new MockAuthTransport(async req =>
        {
            if (req.RequestUri!.AbsolutePath == "/v1/auth/logout")
            {
                failLogoutArrival.TrySetResult();
                await failLogoutRelease.Task.WaitAsync(TimeSpan.FromSeconds(5));
                return (HttpStatusCode.InternalServerError, "{\"error\":\"logout failed\"}", new Dictionary<string, string>());
            }
            return (HttpStatusCode.NotFound, "{}", new Dictionary<string, string>());
        });

        var failCoordinator = new WorkspaceSecurityCoordinator(
            _bridge,
            secretStore: new InMemorySecretStore(),
            authClient: new TypicaAuthApiClient(failingLogoutTransport));
        failCoordinator.ConfigureManualPat("https://notes.example.com", "owner-fail-logout-tok");

        var failEvents = new List<(string? PropertyName, bool IsSignedIn, bool IsLoggingOut)>();
        failCoordinator.PropertyChanged += (_, e) =>
            failEvents.Add((e.PropertyName, failCoordinator.IsSignedIn, failCoordinator.IsLoggingOut));

        var failingLogoutTask = failCoordinator.LogoutAsync();
        await failLogoutArrival.Task.WaitAsync(TimeSpan.FromSeconds(5));

        Assert.True(failCoordinator.IsLoggingOut);
        Assert.False(failCoordinator.IsSignedIn);
        Assert.Contains(failEvents, e => e.PropertyName == nameof(WorkspaceSecurityCoordinator.IsLoggingOut) && e.IsLoggingOut);
        Assert.DoesNotContain(failEvents, e => e.PropertyName == nameof(WorkspaceSecurityCoordinator.IsSignedIn));

        failLogoutRelease.SetResult();
        var logoutFailEx = await Assert.ThrowsAsync<AuthFlowException>(() => failingLogoutTask);
        Assert.Equal(500, logoutFailEx.StatusCode);
        Assert.False(failCoordinator.IsLoggingOut);
        Assert.True(failCoordinator.IsSignedIn);
        Assert.DoesNotContain(failEvents, e => e.PropertyName == nameof(WorkspaceSecurityCoordinator.IsSignedIn) && !e.IsSignedIn);
        Assert.Contains(failEvents, e => e.PropertyName == nameof(WorkspaceSecurityCoordinator.IsSignedIn) && e.IsSignedIn);

        var refreshArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var refreshRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var raceTransport = new MockAuthTransport(async req =>
        {
            if (req.RequestUri!.AbsolutePath == "/v1/auth/passkeys")
            {
                refreshArrival.TrySetResult();
                await refreshRelease.Task.WaitAsync(TimeSpan.FromSeconds(5));
                return (
                    HttpStatusCode.OK,
                    JsonSerializer.Serialize(new
                    {
                        passkeys = new[]
                        {
                            new
                            {
                                credential_id = "cred-stale-after-logout",
                                device_name = "Stale Key",
                                transports = new[] { "internal" },
                                created_at = 1700000000000L,
                                last_used_at = (long?)null
                            }
                        }
                    }),
                    new Dictionary<string, string>());
            }
            if (req.RequestUri.AbsolutePath == "/v1/auth/logout")
            {
                return (HttpStatusCode.OK, "{}", new Dictionary<string, string>());
            }
            return (HttpStatusCode.NotFound, "{}", new Dictionary<string, string>());
        });

        var raceCoordinator = new WorkspaceSecurityCoordinator(
            _bridge,
            secretStore: new InMemorySecretStore(),
            authClient: new TypicaAuthApiClient(raceTransport));
        raceCoordinator.ConfigureManualPat("https://notes.example.com", "owner-race-tok");

        var staleRefreshTask = raceCoordinator.RefreshPasskeysAsync();
        await refreshArrival.Task.WaitAsync(TimeSpan.FromSeconds(5));

        await raceCoordinator.LogoutAsync();
        refreshRelease.SetResult();

        var staleRefreshResult = await staleRefreshTask;
        Assert.Empty(staleRefreshResult);
        Assert.Empty(raceCoordinator.Passkeys);
        Assert.False(raceCoordinator.IsSignedIn);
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

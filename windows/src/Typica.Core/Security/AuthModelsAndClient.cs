using System.Net;
using System.Net.Http.Headers;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace Typica.Core.Security;

public interface IAuthHttpTransport
{
    Task<(HttpStatusCode StatusCode, string Body, IReadOnlyDictionary<string, string> Headers)> SendAsync(
        HttpRequestMessage request,
        CancellationToken cancellationToken = default);
}

public sealed class HttpClientAuthTransport : IAuthHttpTransport, IDisposable
{
    private readonly HttpClient _httpClient;
    private readonly bool _ownsClient;

    public HttpClientAuthTransport(HttpClient? httpClient = null)
    {
        if (httpClient is null)
        {
            _httpClient = new HttpClient();
            _ownsClient = true;
        }
        else
        {
            _httpClient = httpClient;
            _ownsClient = false;
        }
    }

    public async Task<(HttpStatusCode StatusCode, string Body, IReadOnlyDictionary<string, string> Headers)> SendAsync(
        HttpRequestMessage request,
        CancellationToken cancellationToken = default)
    {
        using var response = await _httpClient.SendAsync(request, cancellationToken).ConfigureAwait(false);
        var body = await response.Content.ReadAsStringAsync(cancellationToken).ConfigureAwait(false);
        var headers = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);

        foreach (var header in response.Headers)
        {
            headers[header.Key] = string.Join(", ", header.Value);
        }
        foreach (var header in response.Content.Headers)
        {
            headers[header.Key] = string.Join(", ", header.Value);
        }

        return (response.StatusCode, body, headers);
    }

    public void Dispose()
    {
        if (_ownsClient)
        {
            _httpClient.Dispose();
        }
    }
}

public enum AuthErrorKind
{
    InvalidEndpoint,
    InvalidInput,
    NotSignedIn,
    Unauthorized,
    Forbidden,
    Conflict,
    RateLimited,
    HttpError,
    DecodingFailed,
    WebAuthnUnavailable,
    WebAuthnFailed
}

public sealed class AuthFlowException : Exception
{
    public AuthFlowException(AuthErrorKind kind, string message, int? statusCode = null)
        : base(message)
    {
        Kind = kind;
        StatusCode = statusCode;
    }

    public AuthErrorKind Kind { get; }
    public int? StatusCode { get; }
}

public enum AuthTokenType
{
    Session,
    Pat,
    Mcp
}

public enum AuthTokenScope
{
    ItemsRead,
    ItemsWrite,
    Search,
    AiRead,
    Owner
}

public static class AuthTokenEnumExtensions
{
    public static string ToWireValue(this AuthTokenType type) =>
        type switch
        {
            AuthTokenType.Session => "session",
            AuthTokenType.Pat => "pat",
            AuthTokenType.Mcp => "mcp",
            _ => throw new ArgumentOutOfRangeException(nameof(type))
        };

    public static string ToWireValue(this AuthTokenScope scope) =>
        scope switch
        {
            AuthTokenScope.ItemsRead => "items:read",
            AuthTokenScope.ItemsWrite => "items:write",
            AuthTokenScope.Search => "search",
            AuthTokenScope.AiRead => "ai:read",
            AuthTokenScope.Owner => "owner",
            _ => throw new ArgumentOutOfRangeException(nameof(scope))
        };
}

public sealed record OwnerSummary(
    [property: JsonPropertyName("username")] string Username);

public sealed record AuthSessionResponse(
    [property: JsonPropertyName("owner")] OwnerSummary Owner,
    [property: JsonPropertyName("token")] string Token,
    [property: JsonPropertyName("token_id")] string TokenId,
    [property: JsonPropertyName("token_type")] string TokenType,
    [property: JsonPropertyName("scopes")] IReadOnlyList<string> Scopes,
    [property: JsonPropertyName("expires_at")] long? ExpiresAt);

public sealed record PasskeyRegistrationVerifyResponse(
    [property: JsonPropertyName("verified")] bool Verified,
    [property: JsonPropertyName("credential_id")] string CredentialId,
    [property: JsonPropertyName("device_name")] string? DeviceName,
    [property: JsonPropertyName("credential_device_type")] string? CredentialDeviceType,
    [property: JsonPropertyName("credential_backed_up")] bool CredentialBackedUp,
    [property: JsonPropertyName("created_at")] long? CreatedAt);

public sealed record PasskeyLoginVerifyResponse(
    [property: JsonPropertyName("verified")] bool Verified,
    [property: JsonPropertyName("owner")] OwnerSummary Owner,
    [property: JsonPropertyName("credential_id")] string CredentialId,
    [property: JsonPropertyName("token")] string Token,
    [property: JsonPropertyName("token_id")] string TokenId,
    [property: JsonPropertyName("token_type")] string TokenType,
    [property: JsonPropertyName("scopes")] IReadOnlyList<string> Scopes,
    [property: JsonPropertyName("expires_at")] long? ExpiresAt);

public sealed record PasskeyRecord(
    [property: JsonPropertyName("credential_id")] string CredentialId,
    [property: JsonPropertyName("device_name")] string DeviceName,
    [property: JsonPropertyName("transports")] IReadOnlyList<string> Transports,
    [property: JsonPropertyName("created_at")] long CreatedAt,
    [property: JsonPropertyName("last_used_at")] long? LastUsedAt);

public sealed record PasskeyListResponse(
    [property: JsonPropertyName("passkeys")] IReadOnlyList<PasskeyRecord> Passkeys);

public sealed record RevokePasskeyResponse(
    [property: JsonPropertyName("ok")] bool Ok,
    [property: JsonPropertyName("credential_id")] string CredentialId,
    [property: JsonPropertyName("deleted")] bool Deleted);

public sealed record ChangePasswordRequest(
    [property: JsonPropertyName("current_password")] string CurrentPassword,
    [property: JsonPropertyName("new_password")] string NewPassword,
    [property: JsonPropertyName("revoke_other_sessions")] bool RevokeOtherSessions = true);

public sealed record ChangePasswordResponse(
    [property: JsonPropertyName("ok")] bool Ok,
    [property: JsonPropertyName("updated_at")] long UpdatedAt,
    [property: JsonPropertyName("revoked_sessions")] int RevokedSessions);

public sealed record AuthTokenRecord(
    [property: JsonPropertyName("id")] string Id,
    [property: JsonPropertyName("name")] string Name,
    [property: JsonPropertyName("token_type")] string TokenType,
    [property: JsonPropertyName("scopes")] IReadOnlyList<string> Scopes,
    [property: JsonPropertyName("folder_scope")] IReadOnlyList<string>? FolderScope,
    [property: JsonPropertyName("expires_at")] long? ExpiresAt,
    [property: JsonPropertyName("last_used_at")] long? LastUsedAt,
    [property: JsonPropertyName("revoked_at")] long? RevokedAt,
    [property: JsonPropertyName("created_at")] long CreatedAt);

public sealed record CreatedAuthTokenResponse(
    [property: JsonPropertyName("id")] string Id,
    [property: JsonPropertyName("name")] string Name,
    [property: JsonPropertyName("token")] string Token,
    [property: JsonPropertyName("token_type")] string TokenType,
    [property: JsonPropertyName("scopes")] IReadOnlyList<string> Scopes,
    [property: JsonPropertyName("folder_scope")] IReadOnlyList<string>? FolderScope,
    [property: JsonPropertyName("expires_at")] long? ExpiresAt,
    [property: JsonPropertyName("created_at")] long CreatedAt);

public sealed record VaultParamsResponse(
    [property: JsonPropertyName("configured")] bool Configured,
    [property: JsonPropertyName("vault_kdf_salt")] string? VaultKdfSalt,
    [property: JsonPropertyName("vault_key_check")] string? VaultKeyCheck);

public sealed record RekeyedRemoteRevision(
    [property: JsonPropertyName("id")] string Id,
    [property: JsonPropertyName("item_id")] string ItemId,
    [property: JsonPropertyName("revision")] long Revision,
    [property: JsonPropertyName("encryption_meta_json")] string EncryptionMetaJson,
    [property: JsonPropertyName("content_inline"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] string? ContentInline = null);

public sealed record VaultSetupResponse(
    [property: JsonPropertyName("configured")] bool Configured,
    [property: JsonPropertyName("vault_kdf_salt")] string VaultKdfSalt,
    [property: JsonPropertyName("vault_key_check")] string VaultKeyCheck,
    [property: JsonPropertyName("updated_at")] long? UpdatedAt = null,
    [property: JsonPropertyName("rekeyed_revisions")] long? RekeyedRevisions = null);

public sealed record PutVaultSetupRequest(
    [property: JsonPropertyName("vault_kdf_salt")] string VaultKdfSalt,
    [property: JsonPropertyName("vault_key_check")] string VaultKeyCheck,
    [property: JsonPropertyName("overwrite")] bool Overwrite,
    [property: JsonPropertyName("rekeyed_revisions"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    IReadOnlyList<RekeyedRemoteRevision>? RekeyedRevisions = null);

internal sealed record TokenListResponseEnvelope(
    [property: JsonPropertyName("tokens")] IReadOnlyList<AuthTokenRecord>? Tokens);

internal sealed record PasskeyOptionsEnvelope(
    [property: JsonPropertyName("challenge_id")] string ChallengeId,
    [property: JsonPropertyName("expires_at")] long? ExpiresAt,
    [property: JsonPropertyName("options")] JsonElement Options);

public sealed class TypicaAuthApiClient
{
    private readonly IAuthHttpTransport _transport;

    public TypicaAuthApiClient(IAuthHttpTransport? transport = null)
    {
        _transport = transport ?? new HttpClientAuthTransport();
    }

    public async Task<AuthSessionResponse> SetupOwnerAsync(
        string endpointUrl,
        string username,
        string password,
        string? bootstrapSecret = null,
        string deviceName = "Windows Desktop",
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        if (string.IsNullOrWhiteSpace(username))
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "Username is required.");
        }
        if (string.IsNullOrEmpty(password) || password.Length < 8)
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "Password must be at least 8 characters.");
        }

        var extraHeaders = string.IsNullOrWhiteSpace(bootstrapSecret)
            ? null
            : new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
            {
                ["X-Bootstrap-Secret"] = bootstrapSecret.Trim()
            };

        return await SendJsonAsync<AuthSessionResponse>(
            HttpMethod.Post,
            $"{baseUrl}/v1/auth/setup",
            bearerToken: null,
            body: new
            {
                username = username.Trim(),
                password,
                device_name = string.IsNullOrWhiteSpace(deviceName) ? "Windows Desktop" : deviceName.Trim(),
                bootstrap_secret = string.IsNullOrWhiteSpace(bootstrapSecret) ? null : bootstrapSecret.Trim()
            },
            extraHeaders,
            cancellationToken).ConfigureAwait(false);
    }

    public async Task<AuthSessionResponse> LoginWithPasswordAsync(
        string endpointUrl,
        string username,
        string password,
        string deviceName = "Windows Desktop",
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        if (string.IsNullOrWhiteSpace(username) || string.IsNullOrEmpty(password))
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "Username and password are required.");
        }

        return await SendJsonAsync<AuthSessionResponse>(
            HttpMethod.Post,
            $"{baseUrl}/v1/auth/login/password",
            bearerToken: null,
            body: new
            {
                username = username.Trim(),
                password,
                device_name = string.IsNullOrWhiteSpace(deviceName) ? "Windows Desktop" : deviceName.Trim()
            },
            extraHeaders: null,
            cancellationToken).ConfigureAwait(false);
    }

    public async Task LogoutAsync(
        string endpointUrl,
        string bearerToken,
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        RequireBearer(bearerToken);

        await SendEmptyAsync(
            HttpMethod.Post,
            $"{baseUrl}/v1/auth/logout",
            bearerToken,
            body: null,
            cancellationToken).ConfigureAwait(false);
    }

    public async Task<PasskeyRegistrationChallenge> GetPasskeyRegistrationOptionsAsync(
        string endpointUrl,
        string bearerToken,
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        RequireBearer(bearerToken);

        var envelope = await SendJsonAsync<PasskeyOptionsEnvelope>(
            HttpMethod.Post,
            $"{baseUrl}/v1/auth/passkey/register/options",
            bearerToken,
            body: new { },
            extraHeaders: BuildOriginHeaders(baseUrl),
            cancellationToken).ConfigureAwait(false);

        return ParseRegistrationChallenge(baseUrl, envelope);
    }

    public async Task<PasskeyRegistrationVerifyResponse> VerifyPasskeyRegistrationAsync(
        string endpointUrl,
        string bearerToken,
        string challengeId,
        string? deviceName,
        PasskeyRegistrationCredential credential,
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        RequireBearer(bearerToken);
        ArgumentException.ThrowIfNullOrWhiteSpace(challengeId);
        ArgumentNullException.ThrowIfNull(credential);

        var credIdB64 = Base64UrlCodec.Encode(credential.CredentialId);
        var responsePayload = new
        {
            id = credIdB64,
            rawId = credIdB64,
            type = "public-key",
            response = new
            {
                clientDataJSON = Base64UrlCodec.Encode(credential.ClientDataJson),
                attestationObject = Base64UrlCodec.Encode(credential.AttestationObject),
                transports = credential.Transports ?? ["internal"]
            },
            clientExtensionResults = new { }
        };

        return await SendJsonAsync<PasskeyRegistrationVerifyResponse>(
            HttpMethod.Post,
            $"{baseUrl}/v1/auth/passkey/register/verify",
            bearerToken,
            body: new
            {
                challenge_id = challengeId,
                device_name = string.IsNullOrWhiteSpace(deviceName) ? "Windows Hello" : deviceName.Trim(),
                response = responsePayload
            },
            extraHeaders: BuildOriginHeaders(baseUrl),
            cancellationToken).ConfigureAwait(false);
    }

    public async Task<PasskeyAssertionChallenge> GetPasskeyLoginOptionsAsync(
        string endpointUrl,
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);

        var envelope = await SendJsonAsync<PasskeyOptionsEnvelope>(
            HttpMethod.Post,
            $"{baseUrl}/v1/auth/passkey/login/options",
            bearerToken: null,
            body: new { },
            extraHeaders: BuildOriginHeaders(baseUrl),
            cancellationToken).ConfigureAwait(false);

        return ParseAssertionChallenge(baseUrl, envelope);
    }

    public async Task<PasskeyLoginVerifyResponse> VerifyPasskeyLoginAsync(
        string endpointUrl,
        string challengeId,
        PasskeyAssertionCredential credential,
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        ArgumentException.ThrowIfNullOrWhiteSpace(challengeId);
        ArgumentNullException.ThrowIfNull(credential);

        var credIdB64 = Base64UrlCodec.Encode(credential.CredentialId);
        var responsePayload = new
        {
            id = credIdB64,
            rawId = credIdB64,
            type = "public-key",
            response = new
            {
                clientDataJSON = Base64UrlCodec.Encode(credential.ClientDataJson),
                authenticatorData = Base64UrlCodec.Encode(credential.AuthenticatorData),
                signature = Base64UrlCodec.Encode(credential.Signature),
                userHandle = credential.UserHandle is { Length: > 0 }
                    ? Base64UrlCodec.Encode(credential.UserHandle)
                    : null
            },
            clientExtensionResults = new { }
        };

        return await SendJsonAsync<PasskeyLoginVerifyResponse>(
            HttpMethod.Post,
            $"{baseUrl}/v1/auth/passkey/login/verify",
            bearerToken: null,
            body: new
            {
                challenge_id = challengeId,
                response = responsePayload
            },
            extraHeaders: BuildOriginHeaders(baseUrl),
            cancellationToken).ConfigureAwait(false);
    }

    public async Task<IReadOnlyList<PasskeyRecord>> ListPasskeysAsync(
        string endpointUrl,
        string bearerToken,
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        RequireBearer(bearerToken);

        var response = await SendJsonAsync<PasskeyListResponse>(
            HttpMethod.Get,
            $"{baseUrl}/v1/auth/passkeys",
            bearerToken,
            body: null,
            extraHeaders: null,
            cancellationToken).ConfigureAwait(false);

        return response.Passkeys ?? [];
    }

    public async Task<RevokePasskeyResponse> RevokePasskeyAsync(
        string endpointUrl,
        string bearerToken,
        string credentialId,
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        RequireBearer(bearerToken);
        if (string.IsNullOrWhiteSpace(credentialId))
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "Passkey credential ID is required.");
        }

        return await SendJsonAsync<RevokePasskeyResponse>(
            HttpMethod.Delete,
            $"{baseUrl}/v1/auth/passkeys/{Uri.EscapeDataString(credentialId.Trim())}",
            bearerToken,
            body: null,
            extraHeaders: null,
            cancellationToken).ConfigureAwait(false);
    }

    public Task<ChangePasswordResponse> ChangePasswordAsync(
        string endpointUrl,
        string bearerToken,
        string currentPassword,
        string newPassword,
        bool revokeOtherSessions = true,
        CancellationToken cancellationToken = default) =>
        ChangePasswordAsync(
            endpointUrl,
            bearerToken,
            new ChangePasswordRequest(currentPassword, newPassword, revokeOtherSessions),
            cancellationToken);

    public async Task<ChangePasswordResponse> ChangePasswordAsync(
        string endpointUrl,
        string bearerToken,
        ChangePasswordRequest request,
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        RequireBearer(bearerToken);
        ArgumentNullException.ThrowIfNull(request);
        if (string.IsNullOrEmpty(request.CurrentPassword))
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "Current password is required.");
        }
        if (request.CurrentPassword.Length > 1024)
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "Current password must be at most 1024 characters.");
        }
        if (string.IsNullOrEmpty(request.NewPassword) || request.NewPassword.Length < 8)
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "New password must be at least 8 characters.");
        }
        if (request.NewPassword.Length > 1024)
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "New password must be at most 1024 characters.");
        }

        return await SendJsonAsync<ChangePasswordResponse>(
            HttpMethod.Put,
            $"{baseUrl}/v1/auth/password",
            bearerToken,
            body: request,
            extraHeaders: null,
            cancellationToken).ConfigureAwait(false);
    }

    public async Task<IReadOnlyList<AuthTokenRecord>> ListTokensAsync(
        string endpointUrl,
        string bearerToken,
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        RequireBearer(bearerToken);

        var envelope = await SendJsonAsync<TokenListResponseEnvelope>(
            HttpMethod.Get,
            $"{baseUrl}/v1/auth/tokens",
            bearerToken,
            body: null,
            extraHeaders: null,
            cancellationToken).ConfigureAwait(false);

        return envelope.Tokens ?? [];
    }

    public async Task<CreatedAuthTokenResponse> CreateScopedTokenAsync(
        string endpointUrl,
        string bearerToken,
        string name,
        AuthTokenType tokenType,
        IReadOnlyList<AuthTokenScope> scopes,
        IReadOnlyList<string>? folderScope = null,
        int? expiresInSeconds = null,
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        RequireBearer(bearerToken);
        if (string.IsNullOrWhiteSpace(name))
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "Token name is required.");
        }
        if (scopes is null || scopes.Count == 0)
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "At least one token scope is required.");
        }
        var normalizedFolderScope = folderScope?
            .Where(id => !string.IsNullOrWhiteSpace(id))
            .Select(id => id.Trim())
            .Distinct(StringComparer.Ordinal)
            .ToArray();
        if (scopes.Contains(AuthTokenScope.Owner) && normalizedFolderScope is { Length: > 0 })
        {
            throw new AuthFlowException(
                AuthErrorKind.InvalidInput,
                "Folder scope cannot be combined with the owner scope.");
        }
        if (tokenType == AuthTokenType.Mcp && scopes.Contains(AuthTokenScope.Owner))
        {
            throw new AuthFlowException(
                AuthErrorKind.InvalidInput,
                "MCP tokens cannot be granted the owner scope.");
        }
        if (expiresInSeconds.HasValue && expiresInSeconds.Value <= 0)
        {
            throw new AuthFlowException(
                AuthErrorKind.InvalidInput,
                "Expiration seconds must be positive.");
        }

        return await SendJsonAsync<CreatedAuthTokenResponse>(
            HttpMethod.Post,
            $"{baseUrl}/v1/auth/tokens",
            bearerToken,
            body: new
            {
                name = name.Trim(),
                token_type = tokenType.ToWireValue(),
                scopes = scopes.Distinct().Select(s => s.ToWireValue()).ToArray(),
                folder_scope = normalizedFolderScope is { Length: > 0 } ? normalizedFolderScope : null,
                expires_in_seconds = expiresInSeconds
            },
            extraHeaders: null,
            cancellationToken).ConfigureAwait(false);
    }

    public async Task RevokeTokenAsync(
        string endpointUrl,
        string bearerToken,
        string tokenId,
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        RequireBearer(bearerToken);
        if (string.IsNullOrWhiteSpace(tokenId))
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "Token ID is required.");
        }

        await SendEmptyAsync(
            HttpMethod.Delete,
            $"{baseUrl}/v1/auth/tokens/{Uri.EscapeDataString(tokenId.Trim())}",
            bearerToken,
            body: null,
            cancellationToken).ConfigureAwait(false);
    }

    public async Task<VaultParamsResponse> GetVaultParamsAsync(
        string endpointUrl,
        string bearerToken,
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        RequireBearer(bearerToken);

        return await SendJsonAsync<VaultParamsResponse>(
            HttpMethod.Get,
            $"{baseUrl}/v1/auth/vault/params",
            bearerToken,
            body: null,
            extraHeaders: null,
            cancellationToken).ConfigureAwait(false);
    }

    public Task<VaultSetupResponse> PutVaultSetupAsync(
        string endpointUrl,
        string bearerToken,
        string vaultKdfSalt,
        string vaultKeyCheck,
        bool overwrite,
        CancellationToken cancellationToken) =>
        PutVaultSetupAsync(
            endpointUrl,
            bearerToken,
            vaultKdfSalt,
            vaultKeyCheck,
            overwrite,
            rekeyedRevisions: null,
            cancellationToken);

    public async Task<VaultSetupResponse> PutVaultSetupAsync(
        string endpointUrl,
        string bearerToken,
        string vaultKdfSalt,
        string vaultKeyCheck,
        bool overwrite = false,
        IReadOnlyList<RekeyedRemoteRevision>? rekeyedRevisions = null,
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        RequireBearer(bearerToken);
        if (string.IsNullOrWhiteSpace(vaultKdfSalt) || string.IsNullOrWhiteSpace(vaultKeyCheck))
        {
            throw new AuthFlowException(AuthErrorKind.InvalidInput, "Vault KDF salt and key check are required.");
        }

        IReadOnlyList<RekeyedRemoteRevision>? validatedRevisions = null;
        if (rekeyedRevisions is { Count: > 0 })
        {
            if (!overwrite)
            {
                throw new ArgumentException("rekeyed_revisions requires overwrite = true.", nameof(overwrite));
            }
            var sanitized = new List<RekeyedRemoteRevision>(rekeyedRevisions.Count);
            foreach (var rev in rekeyedRevisions)
            {
                ArgumentNullException.ThrowIfNull(rev);
                ArgumentException.ThrowIfNullOrWhiteSpace(rev.Id, nameof(rekeyedRevisions));
                ArgumentException.ThrowIfNullOrWhiteSpace(rev.ItemId, nameof(rekeyedRevisions));
                if (rev.Revision < 1)
                {
                    throw new ArgumentOutOfRangeException(nameof(rekeyedRevisions), "Revision number must be >= 1.");
                }
                ArgumentException.ThrowIfNullOrWhiteSpace(rev.EncryptionMetaJson, nameof(rekeyedRevisions));
                sanitized.Add(rev);
            }
            validatedRevisions = sanitized;
        }

        return await SendJsonAsync<VaultSetupResponse>(
            HttpMethod.Put,
            $"{baseUrl}/v1/auth/vault/setup",
            bearerToken,
            body: new PutVaultSetupRequest(
                VaultKdfSalt: vaultKdfSalt,
                VaultKeyCheck: vaultKeyCheck,
                Overwrite: overwrite,
                RekeyedRevisions: validatedRevisions),
            extraHeaders: null,
            cancellationToken).ConfigureAwait(false);
    }

    private async Task<T> SendJsonAsync<T>(
        HttpMethod method,
        string url,
        string? bearerToken,
        object? body,
        IReadOnlyDictionary<string, string>? extraHeaders,
        CancellationToken cancellationToken)
    {
        var (_, responseBody) = await SendCoreAsync(method, url, bearerToken, body, extraHeaders, cancellationToken)
            .ConfigureAwait(false);
        try
        {
            var decoded = JsonSerializer.Deserialize<T>(responseBody);
            if (decoded is null)
            {
                throw new AuthFlowException(AuthErrorKind.DecodingFailed, $"Empty JSON payload from {url}.");
            }
            return decoded;
        }
        catch (JsonException ex)
        {
            throw new AuthFlowException(AuthErrorKind.DecodingFailed, $"Invalid JSON response from {url}: {ex.Message}");
        }
    }

    private async Task SendEmptyAsync(
        HttpMethod method,
        string url,
        string? bearerToken,
        object? body,
        CancellationToken cancellationToken)
    {
        await SendCoreAsync(method, url, bearerToken, body, extraHeaders: null, cancellationToken)
            .ConfigureAwait(false);
    }

    private async Task<(HttpStatusCode Status, string Body)> SendCoreAsync(
        HttpMethod method,
        string url,
        string? bearerToken,
        object? body,
        IReadOnlyDictionary<string, string>? extraHeaders,
        CancellationToken cancellationToken)
    {
        using var req = new HttpRequestMessage(method, url);
        req.Headers.Accept.Add(new MediaTypeWithQualityHeaderValue("application/json"));
        if (!string.IsNullOrWhiteSpace(bearerToken))
        {
            req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", bearerToken.Trim());
        }
        if (extraHeaders is not null)
        {
            foreach (var kv in extraHeaders)
            {
                req.Headers.TryAddWithoutValidation(kv.Key, kv.Value);
            }
        }
        if (body is not null)
        {
            var json = JsonSerializer.Serialize(body);
            req.Content = new StringContent(json, Encoding.UTF8, "application/json");
        }

        var (status, responseBody, headers) = await _transport.SendAsync(req, cancellationToken).ConfigureAwait(false);
        if ((int)status >= 200 && (int)status < 300)
        {
            return (status, responseBody);
        }

        var kind = status switch
        {
            HttpStatusCode.Unauthorized => AuthErrorKind.Unauthorized,
            HttpStatusCode.Forbidden => AuthErrorKind.Forbidden,
            HttpStatusCode.Conflict => AuthErrorKind.Conflict,
            (HttpStatusCode)429 => AuthErrorKind.RateLimited,
            _ => AuthErrorKind.HttpError
        };

        throw new AuthFlowException(
            kind,
            $"HTTP {(int)status} from {url}: {ExtractErrorMessage(responseBody, status, headers)}",
            (int)status);
    }

    private static void RequireBearer(string bearerToken)
    {
        if (string.IsNullOrWhiteSpace(bearerToken))
        {
            throw new AuthFlowException(AuthErrorKind.NotSignedIn, "Signed-in bearer token is required.");
        }
    }

    private static Dictionary<string, string> BuildOriginHeaders(string normalizedBaseUrl)
    {
        var origin = new Uri(normalizedBaseUrl).GetLeftPart(UriPartial.Authority);
        return new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
        {
            ["Origin"] = origin
        };
    }

    private static PasskeyRegistrationChallenge ParseRegistrationChallenge(string baseUrl, PasskeyOptionsEnvelope envelope)
    {
        var origin = new Uri(baseUrl).GetLeftPart(UriPartial.Authority);
        var host = new Uri(baseUrl).Host;
        var opts = envelope.Options;

        if (!opts.TryGetProperty("challenge", out var chEl) || chEl.GetString() is not { } challengeStr)
        {
            throw new AuthFlowException(AuthErrorKind.DecodingFailed, "Passkey registration options missing challenge.");
        }

        var rpId = opts.TryGetProperty("rp", out var rpEl) && rpEl.TryGetProperty("id", out var rpIdEl)
            ? rpIdEl.GetString() ?? host
            : host;

        if (!opts.TryGetProperty("user", out var userEl) ||
            !userEl.TryGetProperty("id", out var userIdEl) ||
            userIdEl.GetString() is not { } userIdStr)
        {
            throw new AuthFlowException(AuthErrorKind.DecodingFailed, "Passkey registration options missing user.id.");
        }

        var userName = userEl.TryGetProperty("name", out var uNameEl) ? uNameEl.GetString() ?? "owner" : "owner";
        var displayName = userEl.TryGetProperty("displayName", out var uDispEl) ? uDispEl.GetString() : userName;

        var excludeIds = new List<byte[]>();
        if (opts.TryGetProperty("excludeCredentials", out var exEl) && exEl.ValueKind == JsonValueKind.Array)
        {
            foreach (var item in exEl.EnumerateArray())
            {
                if (item.TryGetProperty("id", out var idEl) && idEl.GetString() is { } idStr)
                {
                    excludeIds.Add(Base64UrlCodec.DecodeOrThrow(idStr));
                }
            }
        }

        return new PasskeyRegistrationChallenge(
            envelope.ChallengeId,
            rpId,
            origin,
            Base64UrlCodec.DecodeOrThrow(challengeStr),
            Base64UrlCodec.DecodeOrThrow(userIdStr),
            userName,
            displayName,
            excludeIds);
    }

    private static PasskeyAssertionChallenge ParseAssertionChallenge(string baseUrl, PasskeyOptionsEnvelope envelope)
    {
        var origin = new Uri(baseUrl).GetLeftPart(UriPartial.Authority);
        var host = new Uri(baseUrl).Host;
        var opts = envelope.Options;

        if (!opts.TryGetProperty("challenge", out var chEl) || chEl.GetString() is not { } challengeStr)
        {
            throw new AuthFlowException(AuthErrorKind.DecodingFailed, "Passkey login options missing challenge.");
        }

        var rpId = opts.TryGetProperty("rpId", out var rpIdEl) && rpIdEl.GetString() is { } parsedRpId
            ? parsedRpId
            : host;

        var allowIds = new List<byte[]>();
        if (opts.TryGetProperty("allowCredentials", out var allowEl) && allowEl.ValueKind == JsonValueKind.Array)
        {
            foreach (var item in allowEl.EnumerateArray())
            {
                if (item.TryGetProperty("id", out var idEl) && idEl.GetString() is { } idStr)
                {
                    allowIds.Add(Base64UrlCodec.DecodeOrThrow(idStr));
                }
            }
        }

        return new PasskeyAssertionChallenge(
            envelope.ChallengeId,
            rpId,
            origin,
            Base64UrlCodec.DecodeOrThrow(challengeStr),
            allowIds);
    }

    private static string ExtractErrorMessage(
        string body,
        HttpStatusCode status,
        IReadOnlyDictionary<string, string> headers)
    {
        var baseMessage = "Unknown error";
        int? retryAfter = null;
        if (!string.IsNullOrWhiteSpace(body))
        {
            baseMessage = body;
            try
            {
                using var doc = JsonDocument.Parse(body);
                if (doc.RootElement.TryGetProperty("message", out var msg) && msg.ValueKind == JsonValueKind.String)
                {
                    baseMessage = msg.GetString() ?? body;
                }
                else if (doc.RootElement.TryGetProperty("error", out var err) && err.ValueKind == JsonValueKind.String)
                {
                    baseMessage = err.GetString() ?? body;
                }
                if (doc.RootElement.TryGetProperty("retry_after_seconds", out var retryEl)
                    && retryEl.ValueKind == JsonValueKind.Number
                    && retryEl.TryGetInt32(out var parsedRetry))
                {
                    retryAfter = parsedRetry;
                }
            }
            catch (JsonException)
            {
            }
        }

        if (status == (HttpStatusCode)429)
        {
            if (retryAfter is null
                && headers.TryGetValue("Retry-After", out var headerVal)
                && int.TryParse(headerVal.Trim(), out var parsedHeaderRetry))
            {
                retryAfter = parsedHeaderRetry;
            }
            if (retryAfter is > 0 && !baseMessage.Contains(retryAfter.Value.ToString(), StringComparison.Ordinal))
            {
                baseMessage = $"{baseMessage} (retry after {retryAfter.Value}s)";
            }
        }

        return baseMessage;
    }
}

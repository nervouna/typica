using System.Net;
using System.Net.Http.Headers;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using System.Text.RegularExpressions;
using Typica.Core.Ffi;
using Typica.Core.Security;

namespace Typica.Core.Share;

public enum ShareExpiryPreset
{
    Never,
    OneHour,
    TwentyFourHours,
    SevenDays,
    ThirtyDays
}

public static class ShareExpiryPresetExtensions
{
    public static int? GetSeconds(this ShareExpiryPreset preset) =>
        preset switch
        {
            ShareExpiryPreset.Never => null,
            ShareExpiryPreset.OneHour => 3_600,
            ShareExpiryPreset.TwentyFourHours => 86_400,
            ShareExpiryPreset.SevenDays => 604_800,
            ShareExpiryPreset.ThirtyDays => 2_592_000,
            _ => throw new ArgumentOutOfRangeException(nameof(preset))
        };

    public static string GetDisplayTitle(this ShareExpiryPreset preset) =>
        preset switch
        {
            ShareExpiryPreset.Never => "Never",
            ShareExpiryPreset.OneHour => "1 Hour",
            ShareExpiryPreset.TwentyFourHours => "24 Hours",
            ShareExpiryPreset.SevenDays => "7 Days",
            ShareExpiryPreset.ThirtyDays => "30 Days",
            _ => preset.ToString()
        };
}

public enum ShareErrorKind
{
    VaultItemNotShareable,
    InvalidEndpoint,
    NotSignedIn,
    InvalidInput,
    SyncFailed,
    OfflineOrUnreachable,
    Unauthorized,
    Forbidden,
    Conflict,
    NotFound,
    HttpError,
    DecodingFailed
}

public sealed class ShareFlowException : Exception
{
    public ShareFlowException(
        ShareErrorKind kind,
        string message,
        int? statusCode = null,
        Exception? innerException = null)
        : base(message, innerException)
    {
        Kind = kind;
        StatusCode = statusCode;
    }

    public ShareErrorKind Kind { get; }
    public int? StatusCode { get; }
}

public sealed record PublicShareRecord(
    [property: JsonPropertyName("slug")] string Slug,
    [property: JsonPropertyName("item_id")] string ItemId,
    [property: JsonPropertyName("has_password")] bool HasPassword,
    [property: JsonPropertyName("expires_at")] long? ExpiresAt,
    [property: JsonPropertyName("allow_download")] bool AllowDownload,
    [property: JsonPropertyName("created_at")] long CreatedAt,
    [property: JsonPropertyName("revoked_at")] long? RevokedAt,
    [property: JsonPropertyName("share_url")] string ShareUrl)
{
    [JsonIgnore]
    public bool IsRevoked => RevokedAt.HasValue;

    public bool IsExpired(DateTimeOffset? now = null) =>
        ExpiresAt.HasValue && ExpiresAt.Value <= (now ?? DateTimeOffset.UtcNow).ToUnixTimeMilliseconds();

    public bool IsActive(DateTimeOffset? now = null) =>
        !IsRevoked && !IsExpired(now);

    public Uri ResolveUri(string endpointUrl) =>
        PublicShareApiClient.ResolveShareUri(endpointUrl, ShareUrl, Slug);
}

public sealed record CreatePublicShareRequest
{
    public CreatePublicShareRequest(
        string itemId,
        string? slug = null,
        string? password = null,
        int? expiresInSeconds = null,
        long? expiresAt = null,
        bool allowDownload = true)
    {
        ItemId = (itemId ?? string.Empty).Trim();
        var trimmedSlug = slug?.Trim();
        Slug = string.IsNullOrEmpty(trimmedSlug) ? null : trimmedSlug;
        Password = string.IsNullOrEmpty(password) ? null : password;
        ExpiresInSeconds = expiresInSeconds;
        ExpiresAt = expiresAt;
        AllowDownload = allowDownload;
    }

    [JsonPropertyName("item_id")]
    public string ItemId { get; }

    [JsonPropertyName("slug")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? Slug { get; }

    [JsonPropertyName("password")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public string? Password { get; }

    [JsonPropertyName("expires_in_seconds")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public int? ExpiresInSeconds { get; }

    [JsonPropertyName("expires_at")]
    [JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)]
    public long? ExpiresAt { get; }

    [JsonPropertyName("allow_download")]
    public bool AllowDownload { get; }
}

public sealed record PublicShareListResponse(
    [property: JsonPropertyName("shares")] IReadOnlyList<PublicShareRecord> Shares);

public sealed record RevokePublicShareResponse(
    [property: JsonPropertyName("ok")] bool Ok,
    [property: JsonPropertyName("slug")] string Slug,
    [property: JsonPropertyName("revoked_at")] long RevokedAt);

public sealed class PublicShareApiClient
{
    public const int MaxExpirySeconds = 315_360_000;
    private static readonly Regex SlugRegex = new("^[A-Za-z0-9_-]{4,64}$", RegexOptions.Compiled);
    private readonly IAuthHttpTransport _transport;

    public PublicShareApiClient(IAuthHttpTransport? transport = null)
    {
        _transport = transport ?? new HttpClientAuthTransport();
    }

    public static bool IsValidSlug(string? slug) =>
        !string.IsNullOrEmpty(slug) && SlugRegex.IsMatch(slug);

    public static Uri ResolveShareUri(string endpointUrl, string? shareUrl, string slug)
    {
        var normalizedBase = EndpointValidator.NormalizeOrThrow(endpointUrl);
        var baseUri = new Uri($"{normalizedBase}/", UriKind.Absolute);

        var trimmedShareUrl = shareUrl?.Trim();
        if (!string.IsNullOrEmpty(trimmedShareUrl)
            && (trimmedShareUrl.StartsWith("https://", StringComparison.OrdinalIgnoreCase)
                || trimmedShareUrl.StartsWith("http://", StringComparison.OrdinalIgnoreCase))
            && Uri.TryCreate(trimmedShareUrl, UriKind.Absolute, out var absoluteUri))
        {
            return absoluteUri;
        }

        string relativePath;
        if (!string.IsNullOrEmpty(trimmedShareUrl))
        {
            relativePath = trimmedShareUrl.StartsWith("/", StringComparison.Ordinal)
                ? trimmedShareUrl
                : $"/{trimmedShareUrl}";
        }
        else
        {
            relativePath = $"/s/{Uri.EscapeDataString((slug ?? string.Empty).Trim())}";
        }

        if (Uri.TryCreate(baseUri, relativePath, out var resolved)
            && (string.Equals(resolved.Scheme, Uri.UriSchemeHttps, StringComparison.OrdinalIgnoreCase)
                || string.Equals(resolved.Scheme, Uri.UriSchemeHttp, StringComparison.OrdinalIgnoreCase)))
        {
            return resolved;
        }

        var builder = new UriBuilder(baseUri)
        {
            Path = relativePath,
            Query = string.Empty,
            Fragment = string.Empty
        };
        if (baseUri.IsDefaultPort)
        {
            builder.Port = -1;
        }
        return builder.Uri;
    }

    public async Task<IReadOnlyList<PublicShareRecord>> ListSharesAsync(
        string endpointUrl,
        string bearerToken,
        string? itemId = null,
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        var token = RequireBearer(bearerToken);

        var trimmedItemId = itemId?.Trim();
        var url = string.IsNullOrEmpty(trimmedItemId)
            ? $"{baseUrl}/v1/shares"
            : $"{baseUrl}/v1/shares?item_id={Uri.EscapeDataString(trimmedItemId)}";

        var response = await SendJsonAsync<PublicShareListResponse>(
            HttpMethod.Get,
            url,
            token,
            body: null,
            cancellationToken).ConfigureAwait(false);

        return response.Shares ?? [];
    }

    public Task<PublicShareRecord> CreateShareAsync(
        string endpointUrl,
        string bearerToken,
        FfiItem item,
        string? slug = null,
        string? password = null,
        int? expiresInSeconds = null,
        long? expiresAt = null,
        bool allowDownload = true,
        FfiFolder? folder = null,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(item);
        var request = new CreatePublicShareRequest(
            itemId: item.Id,
            slug: slug,
            password: password,
            expiresInSeconds: expiresInSeconds,
            expiresAt: expiresAt,
            allowDownload: allowDownload);

        return CreateShareAsync(
            endpointUrl,
            bearerToken,
            request,
            item.EncryptionMode,
            folder,
            cancellationToken);
    }

    public async Task<PublicShareRecord> CreateShareAsync(
        string endpointUrl,
        string bearerToken,
        CreatePublicShareRequest request,
        FfiEncryptionMode encryptionMode = FfiEncryptionMode.None,
        FfiFolder? folder = null,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(request);

        if (encryptionMode == FfiEncryptionMode.E2eeV1 || folder?.IsVault == true)
        {
            throw new ShareFlowException(
                ShareErrorKind.VaultItemNotShareable,
                "Encrypted Privacy Vault items (e2ee_v1) cannot be publicly shared.");
        }

        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        var token = RequireBearer(bearerToken);

        if (string.IsNullOrWhiteSpace(request.ItemId))
        {
            throw new ShareFlowException(
                ShareErrorKind.InvalidInput,
                "Select an item before creating a share link.");
        }

        if (request.Slug is not null && !IsValidSlug(request.Slug))
        {
            throw new ShareFlowException(
                ShareErrorKind.InvalidInput,
                "Custom slug must be 4-64 characters using letters, numbers, '-' or '_'.");
        }

        if (request.ExpiresInSeconds.HasValue && request.ExpiresAt.HasValue)
        {
            throw new ShareFlowException(
                ShareErrorKind.InvalidInput,
                "Provide either a relative expiry duration or an explicit expiry timestamp.");
        }

        if (request.ExpiresInSeconds.HasValue
            && (request.ExpiresInSeconds.Value < 1 || request.ExpiresInSeconds.Value > MaxExpirySeconds))
        {
            throw new ShareFlowException(
                ShareErrorKind.InvalidInput,
                "Expiry duration must be between 1 second and 10 years.");
        }

        if (request.ExpiresAt.HasValue && request.ExpiresAt.Value <= 0)
        {
            throw new ShareFlowException(
                ShareErrorKind.InvalidInput,
                "Expiry timestamp must be a positive Unix millisecond timestamp.");
        }

        return await SendJsonAsync<PublicShareRecord>(
            HttpMethod.Post,
            $"{baseUrl}/v1/shares",
            token,
            request,
            cancellationToken).ConfigureAwait(false);
    }

    public async Task<RevokePublicShareResponse> RevokeShareAsync(
        string endpointUrl,
        string bearerToken,
        string slug,
        CancellationToken cancellationToken = default)
    {
        var baseUrl = EndpointValidator.NormalizeOrThrow(endpointUrl);
        var token = RequireBearer(bearerToken);

        var trimmedSlug = slug?.Trim();
        if (string.IsNullOrEmpty(trimmedSlug))
        {
            throw new ShareFlowException(
                ShareErrorKind.InvalidInput,
                "Share slug must not be empty.");
        }

        return await SendJsonAsync<RevokePublicShareResponse>(
            HttpMethod.Delete,
            $"{baseUrl}/v1/shares/{Uri.EscapeDataString(trimmedSlug)}",
            token,
            body: null,
            cancellationToken).ConfigureAwait(false);
    }

    private async Task<T> SendJsonAsync<T>(
        HttpMethod method,
        string url,
        string bearerToken,
        object? body,
        CancellationToken cancellationToken)
    {
        using var req = new HttpRequestMessage(method, url);
        req.Headers.Accept.Add(new MediaTypeWithQualityHeaderValue("application/json"));
        req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", bearerToken);
        if (body is not null)
        {
            var json = JsonSerializer.Serialize(body);
            req.Content = new StringContent(json, Encoding.UTF8, "application/json");
        }

        HttpStatusCode status;
        string responseBody;
        try
        {
            (status, responseBody, _) = await _transport.SendAsync(req, cancellationToken).ConfigureAwait(false);
        }
        catch (OperationCanceledException) when (cancellationToken.IsCancellationRequested)
        {
            throw;
        }
        catch (Exception ex) when (ex is HttpRequestException or TaskCanceledException)
        {
            throw new ShareFlowException(
                ShareErrorKind.OfflineOrUnreachable,
                $"Unable to reach server (offline or unreachable): {ex.Message}",
                innerException: ex);
        }

        var code = (int)status;
        if (code < 200 || code >= 300)
        {
            var kind = status switch
            {
                HttpStatusCode.Unauthorized => ShareErrorKind.Unauthorized,
                HttpStatusCode.Forbidden => ShareErrorKind.Forbidden,
                HttpStatusCode.NotFound => ShareErrorKind.NotFound,
                HttpStatusCode.Conflict => ShareErrorKind.Conflict,
                _ => ShareErrorKind.HttpError
            };

            throw new ShareFlowException(
                kind,
                $"Server returned HTTP {code}: {ExtractErrorMessage(responseBody)}",
                code);
        }

        try
        {
            var decoded = JsonSerializer.Deserialize<T>(responseBody);
            if (decoded is null)
            {
                throw new ShareFlowException(
                    ShareErrorKind.DecodingFailed,
                    $"Empty JSON payload from {url}.");
            }
            return decoded;
        }
        catch (JsonException ex)
        {
            throw new ShareFlowException(
                ShareErrorKind.DecodingFailed,
                $"Invalid JSON response from {url}: {ex.Message}",
                innerException: ex);
        }
    }

    private static string RequireBearer(string bearerToken)
    {
        if (string.IsNullOrWhiteSpace(bearerToken))
        {
            throw new ShareFlowException(
                ShareErrorKind.NotSignedIn,
                "Sign in or configure a bearer token to manage public shares.");
        }
        return bearerToken.Trim();
    }

    private static string ExtractErrorMessage(string body)
    {
        if (string.IsNullOrWhiteSpace(body))
        {
            return "Request failed";
        }
        try
        {
            using var doc = JsonDocument.Parse(body);
            if (doc.RootElement.TryGetProperty("message", out var msg) && msg.ValueKind == JsonValueKind.String)
            {
                var value = msg.GetString();
                if (!string.IsNullOrWhiteSpace(value))
                {
                    return value;
                }
            }
            if (doc.RootElement.TryGetProperty("error", out var err) && err.ValueKind == JsonValueKind.String)
            {
                var value = err.GetString();
                if (!string.IsNullOrWhiteSpace(value))
                {
                    return value;
                }
            }
        }
        catch (JsonException)
        {
        }
        return body.Trim();
    }
}

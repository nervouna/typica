using System.Net;
using System.Net.Http.Headers;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using Typica.Core.Security;

namespace Typica.Core.Theme;

public sealed record ConfigEntryDto(
    [property: JsonPropertyName("key")] string Key,
    [property: JsonPropertyName("value")] JsonElement Value,
    [property: JsonPropertyName("revision")] ulong Revision,
    [property: JsonPropertyName("updated_at")] long UpdatedAt);

public sealed class ConfigConflictException : InvalidOperationException
{
    public ConfigConflictException(string key, ulong? currentRevision, ulong? baseRevision, string message)
        : base(message)
    {
        Key = key;
        CurrentRevision = currentRevision;
        BaseRevision = baseRevision;
    }

    public string Key { get; }
    public ulong? CurrentRevision { get; }
    public ulong? BaseRevision { get; }
}

public sealed class ThemeConfigSyncClient
{
    private readonly IAuthHttpTransport _transport;

    public ThemeConfigSyncClient(IAuthHttpTransport? transport = null)
    {
        _transport = transport ?? new HttpClientAuthTransport();
    }

    public async Task<ConfigEntryDto?> GetConfigAsync(
        string endpointUrl,
        string bearerToken,
        string key,
        CancellationToken cancellationToken = default)
    {
        var normalized = EndpointValidator.NormalizeOrThrow(endpointUrl);
        if (string.IsNullOrWhiteSpace(bearerToken))
        {
            throw new AuthFlowException(AuthErrorKind.NotSignedIn, "Bearer token is required for config sync.");
        }
        ArgumentException.ThrowIfNullOrWhiteSpace(key);

        var target = BuildConfigUri(normalized, key.Trim());
        using var req = new HttpRequestMessage(HttpMethod.Get, target);
        req.Headers.Accept.Add(new MediaTypeWithQualityHeaderValue("application/json"));
        req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", bearerToken.Trim());

        var (status, body, _) = await _transport.SendAsync(req, cancellationToken).ConfigureAwait(false);
        if (status == HttpStatusCode.NotFound)
        {
            return null;
        }
        if ((int)status < 200 || (int)status >= 300)
        {
            throw new AuthFlowException(
                AuthErrorKind.HttpError,
                $"GET /v1/config/{key} failed with HTTP {(int)status}: {ExtractErrorMessage(body)}",
                (int)status);
        }

        return JsonSerializer.Deserialize<ConfigEntryDto>(body)
            ?? throw new AuthFlowException(AuthErrorKind.DecodingFailed, "Failed to decode config response.");
    }

    public async Task<ConfigEntryDto> PutConfigAsync(
        string endpointUrl,
        string bearerToken,
        string key,
        object value,
        ulong? baseRevision = null,
        CancellationToken cancellationToken = default)
    {
        var normalized = EndpointValidator.NormalizeOrThrow(endpointUrl);
        if (string.IsNullOrWhiteSpace(bearerToken))
        {
            throw new AuthFlowException(AuthErrorKind.NotSignedIn, "Bearer token is required for config sync.");
        }
        ArgumentException.ThrowIfNullOrWhiteSpace(key);
        ArgumentNullException.ThrowIfNull(value);

        var trimmedKey = key.Trim();
        var target = BuildConfigUri(normalized, trimmedKey);
        using var req = new HttpRequestMessage(HttpMethod.Put, target);
        req.Headers.Accept.Add(new MediaTypeWithQualityHeaderValue("application/json"));
        req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", bearerToken.Trim());

        var payload = baseRevision.HasValue
            ? JsonSerializer.Serialize(new { value, base_revision = baseRevision.Value })
            : JsonSerializer.Serialize(new { value });
        req.Content = new StringContent(payload, Encoding.UTF8, "application/json");

        var (status, body, _) = await _transport.SendAsync(req, cancellationToken).ConfigureAwait(false);
        if (status == HttpStatusCode.Conflict)
        {
            ulong? currentRev = null;
            ulong? conflictBaseRev = null;
            try
            {
                using var errDoc = JsonDocument.Parse(body);
                if (errDoc.RootElement.TryGetProperty("current_revision", out var cr) && cr.ValueKind == JsonValueKind.Number)
                {
                    currentRev = cr.GetUInt64();
                }
                if (errDoc.RootElement.TryGetProperty("base_revision", out var br) && br.ValueKind == JsonValueKind.Number)
                {
                    conflictBaseRev = br.GetUInt64();
                }
            }
            catch (JsonException)
            {
            }
            throw new ConfigConflictException(
                trimmedKey,
                currentRev,
                conflictBaseRev,
                $"Config revision conflict for '{trimmedKey}': {ExtractErrorMessage(body)}");
        }

        if ((int)status < 200 || (int)status >= 300)
        {
            throw new AuthFlowException(
                AuthErrorKind.HttpError,
                $"PUT /v1/config/{trimmedKey} failed with HTTP {(int)status}: {ExtractErrorMessage(body)}",
                (int)status);
        }

        return JsonSerializer.Deserialize<ConfigEntryDto>(body)
            ?? throw new AuthFlowException(AuthErrorKind.DecodingFailed, "Failed to decode config response.");
    }

    private static Uri BuildConfigUri(string normalizedBaseUrl, string key)
    {
        var encodedKey = Uri.EscapeDataString(key);
        return new Uri($"{normalizedBaseUrl}/v1/config/{encodedKey}", UriKind.Absolute);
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
            if (doc.RootElement.TryGetProperty("error", out var err) && err.ValueKind == JsonValueKind.String)
            {
                return err.GetString() ?? body;
            }
            if (doc.RootElement.TryGetProperty("message", out var msg) && msg.ValueKind == JsonValueKind.String)
            {
                return msg.GetString() ?? body;
            }
        }
        catch (JsonException)
        {
        }
        return body.Trim();
    }
}

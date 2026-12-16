using System.Net;

namespace Typica.Core;

public sealed class EndpointValidationException : ArgumentException
{
    public EndpointValidationException(string message, string? paramName = null)
        : base(message, paramName)
    {
    }
}

public static class EndpointValidator
{
    private static readonly HashSet<string> LoopbackHostNames = new(StringComparer.OrdinalIgnoreCase)
    {
        "localhost",
        "127.0.0.1",
        "::1",
        "[::1]"
    };

    public static bool IsLoopbackHost(string? host)
    {
        if (string.IsNullOrWhiteSpace(host))
        {
            return false;
        }

        var trimmed = host.Trim();
        if (LoopbackHostNames.Contains(trimmed))
        {
            return true;
        }

        var bare = trimmed.TrimStart('[').TrimEnd(']');
        if (IPAddress.TryParse(bare, out var ip))
        {
            return IPAddress.IsLoopback(ip);
        }

        return false;
    }

    public static string NormalizeOrThrow(string? endpointUrl)
    {
        if (string.IsNullOrWhiteSpace(endpointUrl))
        {
            throw new EndpointValidationException("Sync endpoint URL must not be empty.", nameof(endpointUrl));
        }

        var candidate = endpointUrl.Trim();
        if (!Uri.TryCreate(candidate, UriKind.Absolute, out var uri))
        {
            throw new EndpointValidationException("Sync endpoint URL must be an absolute URI.", nameof(endpointUrl));
        }

        if (!string.IsNullOrEmpty(uri.UserInfo))
        {
            throw new EndpointValidationException("Sync endpoint URL must not contain embedded credentials.", nameof(endpointUrl));
        }

        if (!string.IsNullOrEmpty(uri.Query) || !string.IsNullOrEmpty(uri.Fragment))
        {
            throw new EndpointValidationException("Sync endpoint URL must not include a query string or fragment.", nameof(endpointUrl));
        }

        if (string.IsNullOrWhiteSpace(uri.Host))
        {
            throw new EndpointValidationException("Sync endpoint URL must include a host.", nameof(endpointUrl));
        }

        var scheme = uri.Scheme.ToLowerInvariant();
        if (scheme == Uri.UriSchemeHttp)
        {
            if (!IsLoopbackHost(uri.Host))
            {
                throw new EndpointValidationException("Non-loopback sync endpoint URL must use HTTPS.", nameof(endpointUrl));
            }
        }
        else if (scheme != Uri.UriSchemeHttps)
        {
            throw new EndpointValidationException("Sync endpoint URL scheme must be HTTPS (or HTTP for loopback hosts).", nameof(endpointUrl));
        }

        var left = uri.GetLeftPart(UriPartial.Path);
        return left.TrimEnd('/');
    }

    public static string? TryNormalize(string? endpointUrl)
    {
        if (string.IsNullOrWhiteSpace(endpointUrl))
        {
            return null;
        }

        try
        {
            return NormalizeOrThrow(endpointUrl);
        }
        catch (EndpointValidationException)
        {
            return null;
        }
    }

    public static Uri BuildWebSocketUri(string? endpointUrl)
    {
        var normalized = NormalizeOrThrow(endpointUrl);
        var baseUri = new Uri(normalized, UriKind.Absolute);
        var wsScheme = string.Equals(baseUri.Scheme, Uri.UriSchemeHttps, StringComparison.OrdinalIgnoreCase)
            ? "wss"
            : "ws";

        var basePath = baseUri.AbsolutePath.TrimEnd('/');
        var wsPath = string.IsNullOrEmpty(basePath) ? "/v1/sync/ws" : $"{basePath}/v1/sync/ws";
        var builder = new UriBuilder(baseUri)
        {
            Scheme = wsScheme,
            Path = wsPath,
            Query = string.Empty,
            Fragment = string.Empty
        };
        if (baseUri.IsDefaultPort)
        {
            builder.Port = -1;
        }
        return builder.Uri;
    }
}

using System.Net;
using System.Net.Http.Headers;
using System.Text;
using System.Text.Json;

namespace Typica.Core.Share;

public interface IShareBlobUploadTransport
{
    Task<(HttpStatusCode StatusCode, string Body)> SendAsync(
        HttpMethod method,
        Uri requestUri,
        string bearerToken,
        byte[]? body,
        string? contentType,
        CancellationToken cancellationToken);
}

public sealed class HttpClientShareBlobUploadTransport : IShareBlobUploadTransport
{
    private readonly HttpClient _httpClient;

    public HttpClientShareBlobUploadTransport(HttpClient? httpClient = null)
    {
        _httpClient = httpClient ?? new HttpClient();
    }

    public async Task<(HttpStatusCode StatusCode, string Body)> SendAsync(
        HttpMethod method,
        Uri requestUri,
        string bearerToken,
        byte[]? body,
        string? contentType,
        CancellationToken cancellationToken)
    {
        using var request = new HttpRequestMessage(method, requestUri);
        request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", bearerToken);
        if (body is not null)
        {
            request.Content = new ByteArrayContent(body);
            if (!string.IsNullOrWhiteSpace(contentType))
            {
                request.Content.Headers.ContentType = new MediaTypeHeaderValue(contentType);
            }
        }

        using var response = await _httpClient.SendAsync(request, cancellationToken).ConfigureAwait(false);
        var responseText = await response.Content.ReadAsStringAsync(cancellationToken).ConfigureAwait(false);
        return (response.StatusCode, responseText);
    }
}

public sealed class ShareBackgroundUploader
{
    private readonly ShareIngestionCoordinator _coordinator;
    private readonly IShareBlobUploadTransport _transport;

    public ShareBackgroundUploader(
        ShareIngestionCoordinator coordinator,
        IShareBlobUploadTransport? transport = null)
    {
        _coordinator = coordinator ?? throw new ArgumentNullException(nameof(coordinator));
        _transport = transport ?? new HttpClientShareBlobUploadTransport();
    }

    public async Task<int> UploadPendingBlobsAsync(
        string endpointUrl,
        string bearerToken,
        CancellationToken cancellationToken = default)
    {
        var normalizedBase = EndpointValidator.NormalizeOrThrow(endpointUrl);
        var baseUri = new Uri($"{normalizedBase}/", UriKind.Absolute);

        var pending = _coordinator.PendingStagedBlobs();
        var uploaded = 0;

        foreach (var descriptor in pending)
        {
            cancellationToken.ThrowIfCancellationRequested();
            var bytes = _coordinator.ReadStagedBlobBytes(descriptor);

            var presignUri = new Uri(baseUri, "v1/blobs/presign");
            var presignBody = Encoding.UTF8.GetBytes(JsonSerializer.Serialize(new
            {
                sha256 = descriptor.Sha256,
                mime_type = descriptor.MimeType,
                byte_size = descriptor.ByteSize,
                is_encrypted = false
            }));
            var (presignStatus, presignText) = await _transport.SendAsync(
                HttpMethod.Post,
                presignUri,
                bearerToken,
                presignBody,
                "application/json",
                cancellationToken).ConfigureAwait(false);
            EnsureSuccess(presignStatus, "Blob presign");

            using var presignDoc = JsonDocument.Parse(presignText);
            var exists = presignDoc.RootElement.TryGetProperty("exists", out var existsEl) && existsEl.GetBoolean();
            var rawUploadUrl = presignDoc.RootElement.TryGetProperty("upload_url", out var urlEl) ? urlEl.GetString() : null;

            if (!exists)
            {
                var uploadUri = ResolveUploadUri(rawUploadUrl, baseUri, descriptor.Sha256);
                var (putStatus, _) = await _transport.SendAsync(
                    HttpMethod.Put,
                    uploadUri,
                    bearerToken,
                    bytes,
                    "application/octet-stream",
                    cancellationToken).ConfigureAwait(false);
                EnsureSuccess(putStatus, "Blob upload");
            }

            var commitUri = new Uri(baseUri, "v1/blobs/commit");
            var commitBody = Encoding.UTF8.GetBytes(JsonSerializer.Serialize(new
            {
                sha256 = descriptor.Sha256,
                mime_type = descriptor.MimeType,
                byte_size = descriptor.ByteSize,
                is_encrypted = false
            }));
            var (commitStatus, _) = await _transport.SendAsync(
                HttpMethod.Post,
                commitUri,
                bearerToken,
                commitBody,
                "application/json",
                cancellationToken).ConfigureAwait(false);
            EnsureSuccess(commitStatus, "Blob commit");

            _coordinator.MarkStagedBlobUploaded(descriptor.Sha256);
            uploaded++;
        }

        return uploaded;
    }

    private static Uri ResolveUploadUri(string? rawUploadUrl, Uri baseUri, string sha256)
    {
        if (!string.IsNullOrWhiteSpace(rawUploadUrl))
        {
            var resolved = new Uri(baseUri, rawUploadUrl.Trim());
            EndpointValidator.NormalizeOrThrow(resolved.GetLeftPart(UriPartial.Authority));
            return resolved;
        }
        return new Uri(baseUri, $"v1/blobs/upload/{sha256}");
    }

    private static void EnsureSuccess(HttpStatusCode statusCode, string stage)
    {
        var code = (int)statusCode;
        if (code < 200 || code >= 300)
        {
            throw new HttpRequestException($"{stage} failed with HTTP {code}.");
        }
    }
}

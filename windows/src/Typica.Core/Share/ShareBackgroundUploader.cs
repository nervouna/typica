using System.Net;
using System.Net.Http.Headers;
using System.Text;
using System.Text.Json;
using Typica.Core.Ffi;
using Typica.Core.Security;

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
        if (!string.IsNullOrWhiteSpace(bearerToken))
        {
            request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", bearerToken);
        }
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
    public const long DefaultMultipartThresholdBytes = 20L * 1024L * 1024L;
    public const int DefaultMultipartPartSizeBytes = 5 * 1024 * 1024;
    public const int MaxMultipartParts = 10_000;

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
            EnsureNonVaultDescriptor(descriptor);

            var bytes = _coordinator.ReadStagedBlobBytes(descriptor);
            var stagedThumb = _coordinator.ReadStagedThumbnail(descriptor);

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
            var root = presignDoc.RootElement;
            var exists = root.TryGetProperty("exists", out var existsEl) && existsEl.GetBoolean();
            var rawUploadUrl = root.TryGetProperty("upload_url", out var urlEl) && urlEl.ValueKind == JsonValueKind.String
                ? urlEl.GetString()
                : null;
            var rawCommitUrl = root.TryGetProperty("commit_url", out var commitEl) && commitEl.ValueKind == JsonValueKind.String
                ? commitEl.GetString()
                : null;
            var rawMethod = root.TryGetProperty("upload_method", out var methodEl) && methodEl.ValueKind == JsonValueKind.String
                ? methodEl.GetString()?.Trim().ToUpperInvariant()
                : null;

            string? createUrl = null;
            var partSizeBytes = DefaultMultipartPartSizeBytes;
            var thresholdBytes = DefaultMultipartThresholdBytes;
            var hasMultipartObj = root.TryGetProperty("multipart", out var mpEl) && mpEl.ValueKind == JsonValueKind.Object;
            if (hasMultipartObj)
            {
                if (mpEl.TryGetProperty("create_url", out var createUrlEl) && createUrlEl.ValueKind == JsonValueKind.String)
                {
                    createUrl = createUrlEl.GetString();
                }
                if (mpEl.TryGetProperty("part_size_bytes", out var psEl) && psEl.TryGetInt32(out var ps) && ps > 0)
                {
                    partSizeBytes = ps;
                }
                if (mpEl.TryGetProperty("threshold_bytes", out var tbEl) && tbEl.TryGetInt64(out var tb) && tb >= 0)
                {
                    thresholdBytes = tb;
                }
            }

            var commitUri = ResolveEndpointUri(rawCommitUrl, baseUri, "v1/blobs/commit");

            if (!exists)
            {
                var useMultipart = rawMethod == "MULTIPART"
                    || (rawMethod is null && (hasMultipartObj || (rawUploadUrl is null && bytes.LongLength > thresholdBytes)));

                if (useMultipart)
                {
                    await UploadMultipartAndCommitAsync(
                        baseUri,
                        commitUri,
                        createUrl,
                        partSizeBytes,
                        bearerToken,
                        descriptor,
                        bytes,
                        cancellationToken).ConfigureAwait(false);
                }
                else
                {
                    var uploadUri = ResolveUploadUri(rawUploadUrl, baseUri, descriptor.Sha256);
                    var uploadToken = IsSameOrigin(uploadUri, baseUri) ? bearerToken : string.Empty;
                    var (putStatus, _) = await _transport.SendAsync(
                        HttpMethod.Put,
                        uploadUri,
                        uploadToken,
                        bytes,
                        "application/octet-stream",
                        cancellationToken).ConfigureAwait(false);
                    EnsureSuccess(putStatus, "Blob upload");

                    await CommitBlobAsync(commitUri, baseUri, bearerToken, descriptor, cancellationToken)
                        .ConfigureAwait(false);
                }
            }
            else
            {
                await CommitBlobAsync(commitUri, baseUri, bearerToken, descriptor, cancellationToken)
                    .ConfigureAwait(false);
            }

            if (stagedThumb is not null)
            {
                var thumbUri = new Uri(baseUri, $"v1/blobs/thumb/{descriptor.Sha256}");
                var (thumbStatus, _) = await _transport.SendAsync(
                    HttpMethod.Put,
                    thumbUri,
                    bearerToken,
                    stagedThumb.Bytes,
                    stagedThumb.MimeType,
                    cancellationToken).ConfigureAwait(false);
                EnsureSuccess(thumbStatus, "Thumbnail upload");
            }

            _coordinator.MarkStagedBlobUploaded(descriptor.Sha256);
            uploaded++;
        }

        return uploaded;
    }

    public async Task<int> FlushStagedBlobsViaFfiAsync(
        string endpointUrl,
        string bearerToken,
        CancellationToken cancellationToken = default)
    {
        var normalizedBase = EndpointValidator.NormalizeOrThrow(endpointUrl);
        var bridge = _coordinator.Bridge;
        bridge.ConfigureSync(new WorkspaceSyncConfiguration(normalizedBase, bearerToken));

        var pending = _coordinator.PendingStagedBlobs();
        var uploaded = 0;

        foreach (var descriptor in pending)
        {
            cancellationToken.ThrowIfCancellationRequested();
            EnsureNonVaultDescriptor(descriptor);

            if (bridge.GetCachedBlob(descriptor.Sha256) is null)
            {
                var bytes = _coordinator.ReadStagedBlobBytes(descriptor);
                bridge.PutCachedBlob(descriptor.Sha256, bytes, pinned: true);
            }

            await bridge.UploadBlobAsync(descriptor.Sha256, cancellationToken).ConfigureAwait(false);

            var stagedThumb = _coordinator.ReadStagedThumbnail(descriptor);
            if (stagedThumb is not null)
            {
                await bridge.UploadBlobThumbnailAsync(
                    descriptor.Sha256,
                    stagedThumb.Bytes,
                    stagedThumb.MimeType,
                    cancellationToken).ConfigureAwait(false);
            }

            _coordinator.MarkStagedBlobUploaded(descriptor.Sha256);
            uploaded++;
        }

        return uploaded;
    }

    private void EnsureNonVaultDescriptor(StagedShareBlobDescriptor descriptor)
    {
        if (descriptor.IsEncrypted)
        {
            throw new VaultIsolationException("Refusing unencrypted blob upload for E2EE Privacy Vault item.");
        }
        var item = _coordinator.Bridge.GetItem(descriptor.ItemId);
        if (item is not null &&
            (item.Item.EncryptionMode == FfiEncryptionMode.E2eeV1 ||
             item.Item.DecryptionLocked ||
             _coordinator.IsVaultFolder(item.Item.FolderId)))
        {
            throw new VaultIsolationException("Refusing unencrypted blob upload for E2EE Privacy Vault item.");
        }
    }

    private async Task UploadMultipartAndCommitAsync(
        Uri baseUri,
        Uri commitUri,
        string? rawCreateUrl,
        int partSizeBytes,
        string bearerToken,
        StagedShareBlobDescriptor descriptor,
        byte[] bytes,
        CancellationToken cancellationToken)
    {
        if (partSizeBytes <= 0)
        {
            throw new InvalidOperationException("Invalid multipart part size.");
        }
        var totalParts = (bytes.LongLength + partSizeBytes - 1) / partSizeBytes;
        if (totalParts > MaxMultipartParts)
        {
            throw new InvalidOperationException($"Multipart upload exceeds max parts ({totalParts} > {MaxMultipartParts}).");
        }

        var createUri = ResolveEndpointUri(rawCreateUrl, baseUri, "v1/blobs/multipart/create");
        var createBody = Encoding.UTF8.GetBytes(JsonSerializer.Serialize(new
        {
            sha256 = descriptor.Sha256,
            mime_type = descriptor.MimeType,
            byte_size = descriptor.ByteSize
        }));
        var (createStatus, createText) = await _transport.SendAsync(
            HttpMethod.Post,
            createUri,
            IsSameOrigin(createUri, baseUri) ? bearerToken : string.Empty,
            createBody,
            "application/json",
            cancellationToken).ConfigureAwait(false);
        EnsureSuccess(createStatus, "Multipart create");

        using var createDoc = JsonDocument.Parse(createText);
        var createRoot = createDoc.RootElement;
        var exists = createRoot.TryGetProperty("exists", out var exEl) && exEl.GetBoolean();
        var deduplicated = createRoot.TryGetProperty("deduplicated", out var dedupEl) && dedupEl.GetBoolean();
        var uploadId = createRoot.TryGetProperty("upload_id", out var uidEl) && uidEl.ValueKind == JsonValueKind.String
            ? uidEl.GetString()
            : null;

        if (!exists && !deduplicated)
        {
            if (string.IsNullOrWhiteSpace(uploadId))
            {
                throw new InvalidOperationException("Multipart create response missing upload_id.");
            }

            try
            {
                var completedParts = new List<object>();
                var offset = 0;
                var partNumber = 1;
                while (offset < bytes.Length)
                {
                    cancellationToken.ThrowIfCancellationRequested();
                    var count = Math.Min(partSizeBytes, bytes.Length - offset);
                    var chunk = new byte[count];
                    Buffer.BlockCopy(bytes, offset, chunk, 0, count);

                    var partUri = BuildMultipartUri(baseUri, uploadId, $"part/{partNumber}", descriptor.Sha256);
                    var (partStatus, partText) = await _transport.SendAsync(
                        HttpMethod.Put,
                        partUri,
                        bearerToken,
                        chunk,
                        "application/octet-stream",
                        cancellationToken).ConfigureAwait(false);
                    EnsureSuccess(partStatus, $"Multipart part {partNumber}");

                    using var partDoc = JsonDocument.Parse(partText);
                    var partRoot = partDoc.RootElement;
                    var returnedPart = partRoot.TryGetProperty("part_number", out var pnEl) && pnEl.TryGetInt32(out var pn)
                        ? pn
                        : 0;
                    var etag = partRoot.TryGetProperty("etag", out var etagEl) && etagEl.ValueKind == JsonValueKind.String
                        ? etagEl.GetString()?.Trim()
                        : null;
                    if (returnedPart != partNumber || string.IsNullOrWhiteSpace(etag))
                    {
                        throw new InvalidOperationException($"Multipart part {partNumber} response invalid.");
                    }

                    completedParts.Add(new
                    {
                        part_number = returnedPart,
                        etag
                    });
                    offset += count;
                    partNumber++;
                }

                var completeUri = BuildMultipartUri(baseUri, uploadId, "complete", null);
                var completeBody = Encoding.UTF8.GetBytes(JsonSerializer.Serialize(new
                {
                    sha256 = descriptor.Sha256,
                    parts = completedParts,
                    mime_type = descriptor.MimeType,
                    byte_size = descriptor.ByteSize
                }));
                var (completeStatus, completeText) = await _transport.SendAsync(
                    HttpMethod.Post,
                    completeUri,
                    bearerToken,
                    completeBody,
                    "application/json",
                    cancellationToken).ConfigureAwait(false);
                EnsureSuccess(completeStatus, "Multipart complete");

                using var completeDoc = JsonDocument.Parse(completeText);
                var completeRoot = completeDoc.RootElement;
                var respSha = completeRoot.TryGetProperty("sha256", out var rSha) ? rSha.GetString() : null;
                var respSize = completeRoot.TryGetProperty("byte_size", out var rSize) && rSize.TryGetInt32(out var sz) ? sz : -1;
                if (!string.Equals(respSha, descriptor.Sha256, StringComparison.Ordinal) || respSize != descriptor.ByteSize)
                {
                    throw new InvalidOperationException("Multipart complete metadata mismatch.");
                }
            }
            catch
            {
                await BestEffortAbortMultipartAsync(baseUri, uploadId, descriptor.Sha256, bearerToken)
                    .ConfigureAwait(false);
                throw;
            }
        }

        await CommitBlobAsync(commitUri, baseUri, bearerToken, descriptor, cancellationToken)
            .ConfigureAwait(false);
    }

    private async Task BestEffortAbortMultipartAsync(
        Uri baseUri,
        string uploadId,
        string sha256,
        string bearerToken)
    {
        try
        {
            var abortUri = BuildMultipartUri(baseUri, uploadId, null, sha256);
            await _transport.SendAsync(
                HttpMethod.Delete,
                abortUri,
                bearerToken,
                null,
                null,
                CancellationToken.None).ConfigureAwait(false);
        }
        catch
        {
        }
    }

    private async Task CommitBlobAsync(
        Uri commitUri,
        Uri baseUri,
        string bearerToken,
        StagedShareBlobDescriptor descriptor,
        CancellationToken cancellationToken)
    {
        var commitBody = Encoding.UTF8.GetBytes(JsonSerializer.Serialize(new
        {
            sha256 = descriptor.Sha256,
            mime_type = descriptor.MimeType,
            byte_size = descriptor.ByteSize,
            is_encrypted = false
        }));
        var commitToken = IsSameOrigin(commitUri, baseUri) ? bearerToken : string.Empty;
        var (commitStatus, _) = await _transport.SendAsync(
            HttpMethod.Post,
            commitUri,
            commitToken,
            commitBody,
            "application/json",
            cancellationToken).ConfigureAwait(false);
        EnsureSuccess(commitStatus, "Blob commit");
    }

    private static Uri BuildMultipartUri(Uri baseUri, string uploadId, string? suffix, string? sha256Query)
    {
        var escapedId = Uri.EscapeDataString(uploadId);
        var rel = string.IsNullOrEmpty(suffix)
            ? $"v1/blobs/multipart/{escapedId}"
            : $"v1/blobs/multipart/{escapedId}/{suffix}";
        if (!string.IsNullOrEmpty(sha256Query))
        {
            rel = $"{rel}?sha256={Uri.EscapeDataString(sha256Query)}";
        }
        return new Uri(baseUri, rel);
    }

    private static Uri ResolveUploadUri(string? rawUploadUrl, Uri baseUri, string sha256) =>
        ResolveEndpointUri(rawUploadUrl, baseUri, $"v1/blobs/upload/{sha256}");

    private static Uri ResolveEndpointUri(string? rawUrl, Uri baseUri, string defaultRelativePath)
    {
        if (!string.IsNullOrWhiteSpace(rawUrl))
        {
            var resolved = new Uri(baseUri, rawUrl.Trim());
            EndpointValidator.NormalizeOrThrow(resolved.GetLeftPart(UriPartial.Authority));
            return resolved;
        }
        return new Uri(baseUri, defaultRelativePath);
    }

    private static bool IsSameOrigin(Uri target, Uri reference) =>
        string.Equals(target.Scheme, reference.Scheme, StringComparison.OrdinalIgnoreCase)
        && string.Equals(target.Host, reference.Host, StringComparison.OrdinalIgnoreCase)
        && target.Port == reference.Port;

    private static void EnsureSuccess(HttpStatusCode statusCode, string stage)
    {
        var code = (int)statusCode;
        if (code < 200 || code >= 300)
        {
            throw new HttpRequestException($"{stage} failed with HTTP {code}.");
        }
    }
}

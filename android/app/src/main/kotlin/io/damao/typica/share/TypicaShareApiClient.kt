package io.damao.typica.share

import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.typica_ffi.FfiEncryptionMode
import uniffi.typica_ffi.FfiItem
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URI
import java.net.URL
import java.net.URLEncoder

interface HttpTransport {
    suspend fun send(
        method: String,
        url: String,
        headers: Map<String, String>,
        body: ByteArray?,
    ): HttpTransportResponse
}

class HttpUrlConnectionHttpTransport : HttpTransport {
    override suspend fun send(
        method: String,
        url: String,
        headers: Map<String, String>,
        body: ByteArray?,
    ): HttpTransportResponse = withContext(Dispatchers.IO) {
        val uri = runCatching { URI(url) }.getOrNull()
            ?: throw ShareFlowException.InvalidEndpoint()
        if (!EndpointValidator.isAllowed(uri)) {
            throw ShareFlowException.InvalidEndpoint()
        }
        val conn = (URL(url).openConnection() as HttpURLConnection).apply {
            requestMethod = method
            connectTimeout = 15_000
            readTimeout = 30_000
            instanceFollowRedirects = false
            for ((k, v) in headers) {
                setRequestProperty(k, v)
            }
            if (body != null) {
                doOutput = true
                setFixedLengthStreamingMode(body.size)
            }
        }
        try {
            if (body != null) {
                conn.outputStream.use { it.write(body) }
            }
            val code = conn.responseCode
            val stream = if (code in 200..299) conn.inputStream else conn.errorStream
            val bytes = stream?.use { input ->
                val out = ByteArrayOutputStream()
                input.copyTo(out)
                out.toByteArray()
            } ?: ByteArray(0)
            HttpTransportResponse(statusCode = code, body = bytes)
        } finally {
            conn.disconnect()
        }
    }
}

sealed class ShareFlowException(message: String) : Exception(message) {
    class VaultItemNotShareable :
        ShareFlowException("Encrypted Privacy Vault items (e2ee_v1) cannot be publicly shared.")

    class InvalidEndpoint :
        ShareFlowException("Enter a valid HTTPS server endpoint URL (or HTTP for localhost).")

    class NotSignedIn :
        ShareFlowException("Sign in or configure a bearer token to manage public shares.")

    class InvalidInput(message: String) : ShareFlowException(message)

    class SyncFailed(message: String) :
        ShareFlowException("Failed to save and sync item before sharing: $message")

    class OfflineOrUnreachable(message: String) :
        ShareFlowException("Unable to reach server (offline or unreachable): $message")

    class HttpError(val status: Int, message: String) :
        ShareFlowException("Server returned HTTP $status: $message")

    class DecodingFailed :
        ShareFlowException("Unable to decode public share response.")
}

enum class ShareExpiryPreset(
    val displayTitle: String,
    val seconds: Int?,
) {
    NEVER("Never", null),
    ONE_HOUR("1 Hour", 3_600),
    TWENTY_FOUR_HOURS("24 Hours", 86_400),
    SEVEN_DAYS("7 Days", 604_800),
    THIRTY_DAYS("30 Days", 2_592_000),
}

data class PublicShareRecord(
    val slug: String,
    val itemId: String,
    val hasPassword: Boolean,
    val expiresAt: Long?,
    val allowDownload: Boolean,
    val createdAt: Long,
    val revokedAt: Long?,
    val shareUrl: String,
) {
    val isRevoked: Boolean
        get() = revokedAt != null

    fun isExpired(nowMs: Long = System.currentTimeMillis()): Boolean {
        return expiresAt?.let { it <= nowMs } ?: false
    }

    fun isActive(nowMs: Long = System.currentTimeMillis()): Boolean {
        return !isRevoked && !isExpired(nowMs)
    }

    fun resolvedUrl(endpoint: URI): String {
        return TypicaShareApiClient.resolveShareUrl(
            endpoint = endpoint,
            shareUrl = shareUrl,
            slug = slug,
        )
    }
}

data class CreatePublicShareRequest(
    val itemId: String,
    val slug: String? = null,
    val password: String? = null,
    val expiresInSeconds: Int? = null,
    val expiresAt: Long? = null,
    val allowDownload: Boolean = true,
) {
    fun normalized(): CreatePublicShareRequest {
        val cleanItemId = itemId.trim()
        if (cleanItemId.isEmpty()) {
            throw ShareFlowException.InvalidInput("Select an item before creating a share link.")
        }
        val cleanSlug = slug?.trim()?.takeIf { it.isNotEmpty() }
        if (cleanSlug != null && !TypicaShareApiClient.isValidSlug(cleanSlug)) {
            throw ShareFlowException.InvalidInput(
                "Custom slug must be 4-64 characters using letters, numbers, '-' or '_'."
            )
        }
        if (expiresInSeconds != null && expiresAt != null) {
            throw ShareFlowException.InvalidInput(
                "Provide either a relative expiry duration or an explicit expiry timestamp."
            )
        }
        if (expiresInSeconds != null && expiresInSeconds !in 1..TypicaShareApiClient.MAX_EXPIRY_SECONDS) {
            throw ShareFlowException.InvalidInput(
                "Expiry duration must be between 1 second and 10 years."
            )
        }
        val cleanPassword = password?.takeIf { it.isNotEmpty() }
        return CreatePublicShareRequest(
            itemId = cleanItemId,
            slug = cleanSlug,
            password = cleanPassword,
            expiresInSeconds = expiresInSeconds,
            expiresAt = expiresAt,
            allowDownload = allowDownload,
        )
    }
}

data class RevokePublicShareResponse(
    val ok: Boolean,
    val slug: String,
    val revokedAt: Long,
)

class TypicaShareApiClient(
    private val transport: HttpTransport = HttpUrlConnectionHttpTransport(),
) {
    companion object {
        const val MAX_EXPIRY_SECONDS = 315_360_000
        private val SLUG_REGEX = Regex("^[A-Za-z0-9_-]{4,64}$")

        fun isValidSlug(slug: String): Boolean = SLUG_REGEX.matches(slug)

        fun normalizeEndpoint(raw: String): URI {
            return EndpointValidator.normalizedEndpointUrl(raw)
                ?: throw ShareFlowException.InvalidEndpoint()
        }

        fun resolveShareUrl(endpoint: URI, shareUrl: String, slug: String): String {
            if (!EndpointValidator.isAllowed(endpoint)) {
                throw ShareFlowException.InvalidEndpoint()
            }
            val trimmedShareUrl = shareUrl.trim()
            if (trimmedShareUrl.startsWith("https://", ignoreCase = true) ||
                trimmedShareUrl.startsWith("http://", ignoreCase = true)
            ) {
                val parsed = runCatching { URI(trimmedShareUrl) }.getOrNull()
                    ?: throw ShareFlowException.InvalidEndpoint()
                if (!EndpointValidator.isAllowed(parsed)) {
                    throw ShareFlowException.InvalidEndpoint()
                }
                return parsed.toString()
            }
            val base = endpoint.toString().trimEnd('/')
            val relativePath = if (trimmedShareUrl.isNotEmpty()) {
                if (trimmedShareUrl.startsWith("/")) trimmedShareUrl else "/$trimmedShareUrl"
            } else {
                val cleanSlug = slug.trim()
                if (cleanSlug.isEmpty()) {
                    throw ShareFlowException.InvalidInput("Share slug must not be empty.")
                }
                "/s/${urlEncodeSegment(cleanSlug)}"
            }
            return "$base$relativePath"
        }

        private fun urlEncodeSegment(raw: String): String {
            return URLEncoder.encode(raw, Charsets.UTF_8.name()).replace("+", "%20")
        }
    }

    suspend fun listShares(
        endpoint: URI,
        token: String,
        itemId: String? = null,
    ): List<PublicShareRecord> {
        validateEndpointAndToken(endpoint, token)
        val base = endpoint.toString().trimEnd('/')
        val trimmedItemId = itemId?.trim()?.takeIf { it.isNotEmpty() }
        val url = if (trimmedItemId != null) {
            val encodedItemId = URLEncoder.encode(trimmedItemId, Charsets.UTF_8.name()).replace("+", "%20")
            "$base/v1/shares?item_id=$encodedItemId"
        } else {
            "$base/v1/shares"
        }
        val obj = sendJsonObject(
            url = url,
            method = "GET",
            token = token,
            bodyJson = null,
        )
        val items = (obj["shares"] as? JsonValue.Array)?.elements
            ?: throw ShareFlowException.DecodingFailed()
        return items.map { elem ->
            val map = (elem as? JsonValue.Object)?.entries
                ?: throw ShareFlowException.DecodingFailed()
            decodeShareRecord(map)
        }
    }

    suspend fun createShare(
        endpoint: URI,
        token: String,
        item: FfiItem,
        slug: String? = null,
        password: String? = null,
        expiresInSeconds: Int? = null,
        expiresAt: Long? = null,
        allowDownload: Boolean = true,
    ): PublicShareRecord {
        val request = CreatePublicShareRequest(
            itemId = item.id,
            slug = slug,
            password = password,
            expiresInSeconds = expiresInSeconds,
            expiresAt = expiresAt,
            allowDownload = allowDownload,
        )
        return createShare(
            endpoint = endpoint,
            token = token,
            request = request,
            encryptionMode = item.encryptionMode,
        )
    }

    suspend fun createShare(
        endpoint: URI,
        token: String,
        request: CreatePublicShareRequest,
        encryptionMode: FfiEncryptionMode = FfiEncryptionMode.NONE,
    ): PublicShareRecord {
        if (encryptionMode == FfiEncryptionMode.E2EE_V1) {
            throw ShareFlowException.VaultItemNotShareable()
        }
        validateEndpointAndToken(endpoint, token)
        val normalized = request.normalized()
        val bodyMap = linkedMapOf<String, Any?>(
            "item_id" to normalized.itemId,
            "allow_download" to normalized.allowDownload,
        )
        if (normalized.slug != null) {
            bodyMap["slug"] = normalized.slug
        }
        if (normalized.password != null) {
            bodyMap["password"] = normalized.password
        }
        if (normalized.expiresInSeconds != null) {
            bodyMap["expires_in_seconds"] = normalized.expiresInSeconds
        }
        if (normalized.expiresAt != null) {
            bodyMap["expires_at"] = normalized.expiresAt
        }
        val bodyJson = TypicaJsonCodec.encodeObject(bodyMap, pretty = false)
        val base = endpoint.toString().trimEnd('/')
        val obj = sendJsonObject(
            url = "$base/v1/shares",
            method = "POST",
            token = token,
            bodyJson = bodyJson,
        )
        return decodeShareRecord(obj)
    }

    suspend fun revokeShare(
        endpoint: URI,
        token: String,
        slug: String,
    ): RevokePublicShareResponse {
        validateEndpointAndToken(endpoint, token)
        val trimmed = slug.trim()
        if (trimmed.isEmpty()) {
            throw ShareFlowException.InvalidInput("Share slug must not be empty.")
        }
        val encodedSlug = URLEncoder.encode(trimmed, Charsets.UTF_8.name()).replace("+", "%20")
        val base = endpoint.toString().trimEnd('/')
        val obj = sendJsonObject(
            url = "$base/v1/shares/$encodedSlug",
            method = "DELETE",
            token = token,
            bodyJson = null,
        )
        val ok = TypicaJsonCodec.asBoolean(obj["ok"]) ?: throw ShareFlowException.DecodingFailed()
        val returnedSlug = TypicaJsonCodec.asString(obj["slug"]) ?: trimmed
        val revokedAt = TypicaJsonCodec.asLong(obj["revoked_at"]) ?: 0L
        return RevokePublicShareResponse(
            ok = ok,
            slug = returnedSlug,
            revokedAt = revokedAt,
        )
    }

    private fun validateEndpointAndToken(endpoint: URI, token: String) {
        if (!EndpointValidator.isAllowed(endpoint)) {
            throw ShareFlowException.InvalidEndpoint()
        }
        if (token.isBlank()) {
            throw ShareFlowException.NotSignedIn()
        }
    }

    private suspend fun sendJsonObject(
        url: String,
        method: String,
        token: String,
        bodyJson: String?,
    ): Map<String, JsonValue> {
        val headers = linkedMapOf(
            "Accept" to "application/json",
            "Authorization" to "Bearer ${token.trim()}",
        )
        val bodyBytes = if (bodyJson != null) {
            headers["Content-Type"] = "application/json"
            bodyJson.toByteArray(Charsets.UTF_8)
        } else {
            null
        }
        val response = try {
            transport.send(
                method = method,
                url = url,
                headers = headers,
                body = bodyBytes,
            )
        } catch (err: CancellationException) {
            throw err
        } catch (err: ShareFlowException) {
            throw err
        } catch (err: IOException) {
            throw ShareFlowException.OfflineOrUnreachable(err.message ?: "Network error")
        }
        if (response.statusCode !in 200..299) {
            throw decodeHttpError(response.statusCode, response.body)
        }
        val text = response.body.toString(Charsets.UTF_8)
        return TypicaJsonCodec.parseObjectOrNull(text) ?: throw ShareFlowException.DecodingFailed()
    }

    private fun decodeShareRecord(obj: Map<String, JsonValue>): PublicShareRecord {
        val slug = TypicaJsonCodec.asString(obj["slug"]) ?: throw ShareFlowException.DecodingFailed()
        val itemId = TypicaJsonCodec.asString(obj["item_id"]) ?: throw ShareFlowException.DecodingFailed()
        val hasPassword = TypicaJsonCodec.asBoolean(obj["has_password"]) ?: false
        val expiresAt = TypicaJsonCodec.asLong(obj["expires_at"])
        val allowDownload = TypicaJsonCodec.asBoolean(obj["allow_download"]) ?: true
        val createdAt = TypicaJsonCodec.asLong(obj["created_at"]) ?: 0L
        val revokedAt = TypicaJsonCodec.asLong(obj["revoked_at"])
        val shareUrl = TypicaJsonCodec.asString(obj["share_url"]) ?: "/s/$slug"
        return PublicShareRecord(
            slug = slug,
            itemId = itemId,
            hasPassword = hasPassword,
            expiresAt = expiresAt,
            allowDownload = allowDownload,
            createdAt = createdAt,
            revokedAt = revokedAt,
            shareUrl = shareUrl,
        )
    }

    private fun decodeHttpError(status: Int, body: ByteArray): ShareFlowException.HttpError {
        val text = body.toString(Charsets.UTF_8).trim()
        val obj = TypicaJsonCodec.parseObjectOrNull(text)
        val msg = obj?.let {
            TypicaJsonCodec.asString(it["message"])?.takeIf { m -> m.isNotBlank() }
                ?: TypicaJsonCodec.asString(it["error"])?.takeIf { e -> e.isNotBlank() }
        }
        return ShareFlowException.HttpError(
            status = status,
            message = msg ?: text.ifBlank { "Request failed" },
        )
    }
}

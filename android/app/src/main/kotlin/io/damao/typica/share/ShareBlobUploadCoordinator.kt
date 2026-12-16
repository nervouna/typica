package io.damao.typica.share

import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.ByteArrayOutputStream
import java.net.HttpURLConnection
import java.net.URI
import java.net.URL

data class HttpTransportResponse(
    val statusCode: Int,
    val body: ByteArray,
)

interface ShareBlobUploadTransport {
    suspend fun send(
        method: String,
        url: String,
        headers: Map<String, String>,
        body: ByteArray?,
    ): HttpTransportResponse
}

class HttpUrlConnectionShareTransport : ShareBlobUploadTransport {
    override suspend fun send(
        method: String,
        url: String,
        headers: Map<String, String>,
        body: ByteArray?,
    ): HttpTransportResponse = withContext(Dispatchers.IO) {
        val uri = URI(url)
        if (!EndpointValidator.isAllowed(uri)) {
            throw IllegalArgumentException("Blocked remote cleartext http:// URL: $url")
        }
        val conn = (URL(url).openConnection() as HttpURLConnection).apply {
            requestMethod = method
            connectTimeout = 15_000
            readTimeout = 60_000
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

data class BlobSyncFlushResult(
    val uploadedBlobs: Int,
    val syncInvoked: Boolean,
)

class ShareBlobUploadCoordinator(
    private val ingestionCoordinator: ShareIngestionCoordinator,
    private val transport: ShareBlobUploadTransport = HttpUrlConnectionShareTransport(),
) {
    suspend fun uploadPendingBlobs(
        endpointUrl: String,
        bearerToken: String,
    ): Int {
        val baseUri = EndpointValidator.normalizedEndpointUrl(endpointUrl)
            ?: throw IllegalArgumentException("Remote cleartext http:// endpoints are rejected")
        val pending = ingestionCoordinator.pendingStagedBlobs()
        var uploaded = 0

        for (descriptor in pending) {
            val bytes = ingestionCoordinator.stagedBlobBytes(descriptor)
            val presign = requestPresign(baseUri, bearerToken, descriptor)
            if (!presign.exists) {
                val uploadUri = EndpointValidator.resolveUploadUrl(
                    rawUploadUrl = presign.uploadUrl,
                    baseUri = baseUri,
                    sha256 = descriptor.sha256,
                )
                uploadBytes(uploadUri, bearerToken, bytes)
            }
            commitBlob(baseUri, bearerToken, descriptor)
            ingestionCoordinator.markStagedBlobUploaded(descriptor.sha256)
            uploaded += 1
        }
        return uploaded
    }

    suspend fun flushBlobsAndSync(
        endpointUrl: String,
        bearerToken: String,
        onSync: suspend () -> Unit,
    ): BlobSyncFlushResult {
        val uploaded = uploadPendingBlobs(endpointUrl = endpointUrl, bearerToken = bearerToken)
        if (ingestionCoordinator.pendingStagedBlobs().isNotEmpty()) {
            throw IllegalStateException("Pending staged blobs remain; aborting sync to preserve blob-before-sync ordering")
        }
        onSync()
        return BlobSyncFlushResult(uploadedBlobs = uploaded, syncInvoked = true)
    }

    suspend fun flushBlobsAndSyncRepository(
        repository: TypicaRepository,
        endpointUrl: String,
        bearerToken: String,
    ): BlobSyncFlushResult {
        return flushBlobsAndSync(
            endpointUrl = endpointUrl,
            bearerToken = bearerToken,
            onSync = {
                repository.configureSync(endpointUrl, bearerToken)
                repository.syncNow()
            },
        )
    }

    private data class PresignResult(
        val exists: Boolean,
        val uploadUrl: String?,
    )

    private suspend fun requestPresign(
        baseUri: URI,
        token: String,
        descriptor: StagedShareBlobDescriptor,
    ): PresignResult {
        val url = "${baseUri.toString().trimEnd('/')}/v1/blobs/presign"
        val body = TypicaJsonCodec.encodeObject(
            mapOf(
                "sha256" to descriptor.sha256,
                "mime_type" to descriptor.mimeType,
                "byte_size" to descriptor.byteSize,
                "is_encrypted" to false,
            ),
            pretty = false,
        ).toByteArray()
        val resp = transport.send(
            method = "POST",
            url = url,
            headers = mapOf(
                "Authorization" to "Bearer $token",
                "Content-Type" to "application/json",
            ),
            body = body,
        )
        if (resp.statusCode !in 200..299) {
            throw IllegalStateException("Blob presign failed with HTTP ${resp.statusCode}")
        }
        val parsed = TypicaJsonCodec.parseObjectOrNull(resp.body.toString(Charsets.UTF_8))
        val exists = TypicaJsonCodec.asBoolean(parsed?.get("exists")) ?: false
        val uploadUrl = TypicaJsonCodec.asString(parsed?.get("upload_url"))
        return PresignResult(exists = exists, uploadUrl = uploadUrl)
    }

    private suspend fun uploadBytes(
        uploadUri: URI,
        token: String,
        bytes: ByteArray,
    ) {
        if (!EndpointValidator.isAllowed(uploadUri)) {
            throw IllegalArgumentException("Blocked remote cleartext http:// upload URL")
        }
        val resp = transport.send(
            method = "PUT",
            url = uploadUri.toString(),
            headers = mapOf(
                "Authorization" to "Bearer $token",
                "Content-Type" to "application/octet-stream",
            ),
            body = bytes,
        )
        if (resp.statusCode !in 200..299) {
            throw IllegalStateException("Blob upload failed with HTTP ${resp.statusCode}")
        }
    }

    private suspend fun commitBlob(
        baseUri: URI,
        token: String,
        descriptor: StagedShareBlobDescriptor,
    ) {
        val url = "${baseUri.toString().trimEnd('/')}/v1/blobs/commit"
        val body = TypicaJsonCodec.encodeObject(
            mapOf(
                "sha256" to descriptor.sha256,
                "mime_type" to descriptor.mimeType,
                "byte_size" to descriptor.byteSize,
                "is_encrypted" to false,
            ),
            pretty = false,
        ).toByteArray()
        val resp = transport.send(
            method = "POST",
            url = url,
            headers = mapOf(
                "Authorization" to "Bearer $token",
                "Content-Type" to "application/json",
            ),
            body = body,
        )
        if (resp.statusCode !in 200..299) {
            throw IllegalStateException("Blob commit failed with HTTP ${resp.statusCode}")
        }
    }
}

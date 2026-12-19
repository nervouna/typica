package io.damao.typica.share

import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.typica_ffi.FfiEncryptionMode
import java.io.ByteArrayOutputStream
import java.net.HttpURLConnection
import java.net.URI
import java.net.URL

data class HttpTransportResponse(
    val statusCode: Int,
    val body: ByteArray,
    val headers: Map<String, String> = emptyMap(),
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
    private val transport: ShareBlobUploadTransport? = null,
) {
    private data class DeferredCachedBlobUpload(
        val descriptor: StagedShareBlobDescriptor,
        val stagedThumb: Pair<ByteArray, String>?,
    )

    private data class PendingUploadBatch(
        val uploadedBlobs: Int,
        val deferredCachedUploads: List<DeferredCachedBlobUpload>,
    )

    suspend fun uploadPendingBlobs(
        endpointUrl: String,
        bearerToken: String,
    ): Int {
        return uploadPendingBlobsInternal(
            endpointUrl = endpointUrl,
            bearerToken = bearerToken,
            deferCachedFfiBlobUploadToSync = false,
        ).uploadedBlobs
    }

    private suspend fun uploadPendingBlobsInternal(
        endpointUrl: String,
        bearerToken: String,
        deferCachedFfiBlobUploadToSync: Boolean,
    ): PendingUploadBatch {
        val baseUri = EndpointValidator.normalizedEndpointUrl(endpointUrl)
            ?: throw IllegalArgumentException("Remote cleartext http:// endpoints are rejected")
        val pending = ingestionCoordinator.pendingStagedBlobs()
        var uploaded = 0
        val deferredCachedUploads = mutableListOf<DeferredCachedBlobUpload>()

        for (descriptor in pending) {
            val itemEncMode = runCatching {
                ingestionCoordinator.repository.getItem(descriptor.itemId)?.item?.encryptionMode
            }.getOrNull()
            val isEncryptedItem = descriptor.isEncrypted || itemEncMode == FfiEncryptionMode.E2EE_V1
            if (isEncryptedItem) {
                throw IllegalStateException("Refusing unencrypted blob upload for E2EE Privacy Vault item")
            }

            val bytes = ingestionCoordinator.stagedBlobBytes(descriptor)
            val stagedThumb = ingestionCoordinator.stagedThumbnail(descriptor)

            if (transport == null) {
                val repo = ingestionCoordinator.repository
                repo.configureSync(baseUri.toString(), bearerToken)
                if (repo.getCachedBlob(descriptor.sha256) == null) {
                    runCatching { repo.putCachedBlob(descriptor.sha256, bytes, pinned = true) }
                }
                if (repo.getCachedBlob(descriptor.sha256) != null) {
                    if (deferCachedFfiBlobUploadToSync && repo.outboxPendingCount() > 0uL) {
                        deferredCachedUploads.add(
                            DeferredCachedBlobUpload(
                                descriptor = descriptor,
                                stagedThumb = stagedThumb,
                            )
                        )
                        uploaded += 1
                        continue
                    }
                    withContext(Dispatchers.IO) {
                        repo.uploadBlob(descriptor.sha256)
                        if (stagedThumb != null) {
                            repo.uploadBlobThumbnail(
                                sha256 = descriptor.sha256,
                                bytes = stagedThumb.first,
                                mimeType = stagedThumb.second,
                            )
                        }
                    }
                } else {
                    uploadViaTransport(
                        activeTransport = HttpUrlConnectionShareTransport(),
                        baseUri = baseUri,
                        bearerToken = bearerToken,
                        descriptor = descriptor,
                        bytes = bytes,
                        stagedThumb = stagedThumb,
                    )
                }
            } else {
                uploadViaTransport(
                    activeTransport = transport,
                    baseUri = baseUri,
                    bearerToken = bearerToken,
                    descriptor = descriptor,
                    bytes = bytes,
                    stagedThumb = stagedThumb,
                )
            }

            ingestionCoordinator.markStagedBlobUploaded(descriptor.sha256)
            uploaded += 1
        }
        return PendingUploadBatch(
            uploadedBlobs = uploaded,
            deferredCachedUploads = deferredCachedUploads,
        )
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
        val batch = uploadPendingBlobsInternal(
            endpointUrl = endpointUrl,
            bearerToken = bearerToken,
            deferCachedFfiBlobUploadToSync = transport == null,
        )
        val deferredShas = batch.deferredCachedUploads.mapTo(HashSet()) { it.descriptor.sha256 }
        if (ingestionCoordinator.pendingStagedBlobs().any { it.sha256 !in deferredShas }) {
            throw IllegalStateException("Pending staged blobs remain; aborting sync to preserve blob-before-sync ordering")
        }
        repository.configureSync(endpointUrl, bearerToken)
        withContext(Dispatchers.IO) {
            repository.syncNow()
            for (deferred in batch.deferredCachedUploads) {
                if (deferred.stagedThumb != null) {
                    repository.uploadBlobThumbnail(
                        sha256 = deferred.descriptor.sha256,
                        bytes = deferred.stagedThumb.first,
                        mimeType = deferred.stagedThumb.second,
                    )
                }
                ingestionCoordinator.markStagedBlobUploaded(deferred.descriptor.sha256)
            }
        }
        return BlobSyncFlushResult(uploadedBlobs = batch.uploadedBlobs, syncInvoked = true)
    }

    private data class MultipartPresignInfo(
        val createUrl: String?,
        val partSizeBytes: Int?,
        val thresholdBytes: Int?,
    )

    private data class PresignResult(
        val exists: Boolean,
        val uploadMethod: String?,
        val uploadUrl: String?,
        val commitUrl: String?,
        val multipart: MultipartPresignInfo?,
    )

    private data class MultipartCreateResult(
        val deduplicated: Boolean,
        val exists: Boolean,
        val uploadId: String?,
    )

    private suspend fun uploadViaTransport(
        activeTransport: ShareBlobUploadTransport,
        baseUri: URI,
        bearerToken: String,
        descriptor: StagedShareBlobDescriptor,
        bytes: ByteArray,
        stagedThumb: Pair<ByteArray, String>?,
    ) {
        val presign = requestPresign(activeTransport, baseUri, bearerToken, descriptor)
        val commitUri = resolveEndpointUri(presign.commitUrl, baseUri, "/v1/blobs/commit")
        if (!presign.exists) {
            val thresholdBytes = presign.multipart?.thresholdBytes ?: DEFAULT_MULTIPART_THRESHOLD_BYTES
            val normalizedMethod = presign.uploadMethod?.trim()?.uppercase()
            val useMultipart = normalizedMethod == "MULTIPART" ||
                (normalizedMethod == null && (presign.multipart != null || (presign.uploadUrl == null && bytes.size > thresholdBytes)))

            if (useMultipart) {
                uploadMultipartAndCommit(
                    activeTransport = activeTransport,
                    baseUri = baseUri,
                    bearerToken = bearerToken,
                    descriptor = descriptor,
                    bytes = bytes,
                    presign = presign,
                    commitUri = commitUri,
                )
            } else {
                val uploadUri = EndpointValidator.resolveUploadUrl(
                    rawUploadUrl = presign.uploadUrl,
                    baseUri = baseUri,
                    sha256 = descriptor.sha256,
                )
                uploadBytes(activeTransport, uploadUri, baseUri, bearerToken, bytes)
                commitBlob(activeTransport, commitUri, baseUri, bearerToken, descriptor)
            }
        } else {
            commitBlob(activeTransport, commitUri, baseUri, bearerToken, descriptor)
        }
        if (stagedThumb != null) {
            uploadThumbnail(
                activeTransport = activeTransport,
                baseUri = baseUri,
                token = bearerToken,
                sha256 = descriptor.sha256,
                bytes = stagedThumb.first,
                mimeType = stagedThumb.second,
            )
        }
    }

    private suspend fun requestPresign(
        activeTransport: ShareBlobUploadTransport,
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
        val resp = activeTransport.send(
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
        val uploadMethod = TypicaJsonCodec.asString(parsed?.get("upload_method"))
        val uploadUrl = TypicaJsonCodec.asString(parsed?.get("upload_url"))
        val commitUrl = TypicaJsonCodec.asString(parsed?.get("commit_url"))
        val mpObj = (parsed?.get("multipart") as? JsonValue.Object)?.entries
        val multipart = mpObj?.let {
            MultipartPresignInfo(
                createUrl = TypicaJsonCodec.asString(it["create_url"]),
                partSizeBytes = TypicaJsonCodec.asLong(it["part_size_bytes"])?.toInt(),
                thresholdBytes = TypicaJsonCodec.asLong(it["threshold_bytes"])?.toInt(),
            )
        }
        return PresignResult(
            exists = exists,
            uploadMethod = uploadMethod,
            uploadUrl = uploadUrl,
            commitUrl = commitUrl,
            multipart = multipart,
        )
    }

    private suspend fun uploadMultipartAndCommit(
        activeTransport: ShareBlobUploadTransport,
        baseUri: URI,
        bearerToken: String,
        descriptor: StagedShareBlobDescriptor,
        bytes: ByteArray,
        presign: PresignResult,
        commitUri: URI,
    ) {
        val createUri = resolveEndpointUri(
            rawUrl = presign.multipart?.createUrl,
            baseUri = baseUri,
            defaultPath = "/v1/blobs/multipart/create",
        )
        val created = createMultipartUpload(activeTransport, createUri, baseUri, bearerToken, descriptor)
        if (created.deduplicated || created.exists) {
            commitBlob(activeTransport, commitUri, baseUri, bearerToken, descriptor)
            return
        }
        val uploadId = created.uploadId?.trim()?.takeIf { it.isNotEmpty() }
            ?: throw IllegalStateException("Multipart create response missing upload_id")

        val partSize = presign.multipart?.partSizeBytes ?: DEFAULT_MULTIPART_PART_SIZE_BYTES
        if (partSize <= 0) {
            bestEffortAbortMultipartUpload(activeTransport, baseUri, uploadId, descriptor.sha256, bearerToken)
            throw IllegalStateException("Multipart part_size_bytes must be positive")
        }

        try {
            val parts = uploadMultipartParts(
                activeTransport = activeTransport,
                baseUri = baseUri,
                uploadId = uploadId,
                partSize = partSize,
                sha256 = descriptor.sha256,
                token = bearerToken,
                bytes = bytes,
            )
            completeMultipartUpload(
                activeTransport = activeTransport,
                baseUri = baseUri,
                uploadId = uploadId,
                token = bearerToken,
                descriptor = descriptor,
                parts = parts,
            )
            commitBlob(activeTransport, commitUri, baseUri, bearerToken, descriptor)
        } catch (err: Throwable) {
            bestEffortAbortMultipartUpload(activeTransport, baseUri, uploadId, descriptor.sha256, bearerToken)
            throw err
        }
    }

    private suspend fun createMultipartUpload(
        activeTransport: ShareBlobUploadTransport,
        createUri: URI,
        baseUri: URI,
        token: String,
        descriptor: StagedShareBlobDescriptor,
    ): MultipartCreateResult {
        val headers = linkedMapOf("Content-Type" to "application/json")
        if (isSameOrigin(createUri, baseUri)) {
            headers["Authorization"] = "Bearer $token"
        }
        val body = TypicaJsonCodec.encodeObject(
            mapOf(
                "sha256" to descriptor.sha256,
                "mime_type" to descriptor.mimeType,
                "byte_size" to descriptor.byteSize,
            ),
            pretty = false,
        ).toByteArray()
        val resp = activeTransport.send(
            method = "POST",
            url = createUri.toString(),
            headers = headers,
            body = body,
        )
        if (resp.statusCode !in 200..299) {
            throw IllegalStateException("Multipart create failed with HTTP ${resp.statusCode}")
        }
        val parsed = TypicaJsonCodec.parseObjectOrNull(resp.body.toString(Charsets.UTF_8))
        return MultipartCreateResult(
            deduplicated = TypicaJsonCodec.asBoolean(parsed?.get("deduplicated")) ?: false,
            exists = TypicaJsonCodec.asBoolean(parsed?.get("exists")) ?: false,
            uploadId = TypicaJsonCodec.asString(parsed?.get("upload_id")),
        )
    }

    private suspend fun uploadMultipartParts(
        activeTransport: ShareBlobUploadTransport,
        baseUri: URI,
        uploadId: String,
        partSize: Int,
        sha256: String,
        token: String,
        bytes: ByteArray,
    ): List<Map<String, Any>> {
        val partCount = if (bytes.isEmpty()) 1 else (bytes.size + partSize - 1) / partSize
        if (partCount > MAX_MULTIPART_PARTS) {
            throw IllegalStateException("Multipart upload requires $partCount parts, exceeding $MAX_MULTIPART_PARTS")
        }
        val completedParts = mutableListOf<Map<String, Any>>()
        for (index in 0 until partCount) {
            val partNumber = index + 1
            val chunk = if (bytes.isEmpty()) {
                ByteArray(0)
            } else {
                val offset = index * partSize
                val end = minOf(bytes.size, offset + partSize)
                bytes.copyOfRange(offset, end)
            }
            val partUri = multipartUri(
                baseUri = baseUri,
                uploadId = uploadId,
                suffixSegments = listOf("part", partNumber.toString()),
                sha256Query = sha256,
            )
            val resp = activeTransport.send(
                method = "PUT",
                url = partUri.toString(),
                headers = mapOf(
                    "Authorization" to "Bearer $token",
                    "Content-Type" to "application/octet-stream",
                ),
                body = chunk,
            )
            if (resp.statusCode !in 200..299) {
                throw IllegalStateException("Multipart part $partNumber upload failed with HTTP ${resp.statusCode}")
            }
            val parsed = TypicaJsonCodec.parseObjectOrNull(resp.body.toString(Charsets.UTF_8))
            val returnedPart = TypicaJsonCodec.asLong(parsed?.get("part_number"))?.toInt()
            val etag = TypicaJsonCodec.asString(parsed?.get("etag"))?.trim().orEmpty()
            if (returnedPart != partNumber || etag.isEmpty()) {
                throw IllegalStateException("Multipart part $partNumber response invalid")
            }
            completedParts.add(
                mapOf(
                    "part_number" to returnedPart,
                    "etag" to etag,
                )
            )
        }
        return completedParts
    }

    private suspend fun completeMultipartUpload(
        activeTransport: ShareBlobUploadTransport,
        baseUri: URI,
        uploadId: String,
        token: String,
        descriptor: StagedShareBlobDescriptor,
        parts: List<Map<String, Any>>,
    ) {
        val completeUri = multipartUri(
            baseUri = baseUri,
            uploadId = uploadId,
            suffixSegments = listOf("complete"),
            sha256Query = null,
        )
        val body = TypicaJsonCodec.encodeObject(
            mapOf(
                "sha256" to descriptor.sha256,
                "parts" to parts,
                "mime_type" to descriptor.mimeType,
                "byte_size" to descriptor.byteSize,
            ),
            pretty = false,
        ).toByteArray()
        val resp = activeTransport.send(
            method = "POST",
            url = completeUri.toString(),
            headers = mapOf(
                "Authorization" to "Bearer $token",
                "Content-Type" to "application/json",
            ),
            body = body,
        )
        if (resp.statusCode !in 200..299) {
            throw IllegalStateException("Multipart complete failed with HTTP ${resp.statusCode}")
        }
        val parsed = TypicaJsonCodec.parseObjectOrNull(resp.body.toString(Charsets.UTF_8))
        val returnedSha = TypicaJsonCodec.asString(parsed?.get("sha256"))
        val returnedSize = TypicaJsonCodec.asLong(parsed?.get("byte_size"))
        if (returnedSha != descriptor.sha256 || returnedSize != descriptor.byteSize.toLong()) {
            throw IllegalStateException("Multipart complete metadata mismatch")
        }
    }

    private suspend fun bestEffortAbortMultipartUpload(
        activeTransport: ShareBlobUploadTransport,
        baseUri: URI,
        uploadId: String,
        sha256: String,
        token: String,
    ) {
        val abortUri = runCatching {
            multipartUri(
                baseUri = baseUri,
                uploadId = uploadId,
                suffixSegments = emptyList(),
                sha256Query = sha256,
            )
        }.getOrNull() ?: return
        runCatching {
            activeTransport.send(
                method = "DELETE",
                url = abortUri.toString(),
                headers = mapOf("Authorization" to "Bearer $token"),
                body = null,
            )
        }
    }

    private suspend fun uploadBytes(
        activeTransport: ShareBlobUploadTransport,
        uploadUri: URI,
        baseUri: URI,
        token: String,
        bytes: ByteArray,
    ) {
        if (!EndpointValidator.isAllowed(uploadUri)) {
            throw IllegalArgumentException("Blocked remote cleartext http:// upload URL")
        }
        val headers = linkedMapOf("Content-Type" to "application/octet-stream")
        if (isSameOrigin(uploadUri, baseUri)) {
            headers["Authorization"] = "Bearer $token"
        }
        val resp = activeTransport.send(
            method = "PUT",
            url = uploadUri.toString(),
            headers = headers,
            body = bytes,
        )
        if (resp.statusCode !in 200..299) {
            throw IllegalStateException("Blob upload failed with HTTP ${resp.statusCode}")
        }
    }

    private suspend fun commitBlob(
        activeTransport: ShareBlobUploadTransport,
        commitUri: URI,
        baseUri: URI,
        token: String,
        descriptor: StagedShareBlobDescriptor,
    ) {
        val headers = linkedMapOf("Content-Type" to "application/json")
        if (isSameOrigin(commitUri, baseUri)) {
            headers["Authorization"] = "Bearer $token"
        }
        val body = TypicaJsonCodec.encodeObject(
            mapOf(
                "sha256" to descriptor.sha256,
                "mime_type" to descriptor.mimeType,
                "byte_size" to descriptor.byteSize,
                "is_encrypted" to false,
            ),
            pretty = false,
        ).toByteArray()
        val resp = activeTransport.send(
            method = "POST",
            url = commitUri.toString(),
            headers = headers,
            body = body,
        )
        if (resp.statusCode !in 200..299) {
            throw IllegalStateException("Blob commit failed with HTTP ${resp.statusCode}")
        }
    }

    private suspend fun uploadThumbnail(
        activeTransport: ShareBlobUploadTransport,
        baseUri: URI,
        token: String,
        sha256: String,
        bytes: ByteArray,
        mimeType: String,
    ) {
        val url = "${baseUri.toString().trimEnd('/')}/v1/blobs/thumb/$sha256"
        val resp = activeTransport.send(
            method = "PUT",
            url = url,
            headers = mapOf(
                "Authorization" to "Bearer $token",
                "Content-Type" to mimeType,
            ),
            body = bytes,
        )
        if (resp.statusCode !in 200..299) {
            throw IllegalStateException("Blob thumbnail upload failed with HTTP ${resp.statusCode}")
        }
    }

    private fun resolveEndpointUri(rawUrl: String?, baseUri: URI, defaultPath: String): URI {
        val trimmed = rawUrl?.trim().orEmpty()
        if (trimmed.isNotEmpty()) {
            val resolved = runCatching { baseUri.resolve(trimmed) }.getOrNull()
                ?: throw IllegalArgumentException("Invalid blob endpoint URL")
            if (!EndpointValidator.isAllowed(resolved)) {
                throw IllegalArgumentException("Rejected remote cleartext http:// blob endpoint URL")
            }
            return resolved
        }
        return URI("${baseUri.toString().trimEnd('/')}/${defaultPath.trimStart('/')}")
    }

    private fun multipartUri(
        baseUri: URI,
        uploadId: String,
        suffixSegments: List<String>,
        sha256Query: String?,
    ): URI {
        val encodedUploadId = encodePathSegment(uploadId)
        require(encodedUploadId.isNotEmpty()) { "Invalid multipart upload_id" }
        val basePath = baseUri.rawPath?.trimEnd('/').orEmpty()
        val suffix = if (suffixSegments.isEmpty()) "" else "/" + suffixSegments.joinToString("/")
        val fullPath = "$basePath/v1/blobs/multipart/$encodedUploadId$suffix"
        val query = sha256Query?.let { "?sha256=$it" }.orEmpty()
        val authority = baseUri.rawAuthority
            ?: throw IllegalArgumentException("Invalid sync endpoint URL")
        val uri = URI("${baseUri.scheme}://$authority$fullPath$query")
        if (!EndpointValidator.isAllowed(uri)) {
            throw IllegalArgumentException("Rejected remote cleartext http:// multipart endpoint URL")
        }
        return uri
    }

    private fun encodePathSegment(raw: String): String {
        val sb = StringBuilder()
        for (byte in raw.toByteArray(Charsets.UTF_8)) {
            val b = byte.toInt() and 0xFF
            val ch = b.toChar()
            if ((ch in 'A'..'Z') || (ch in 'a'..'z') || (ch in '0'..'9') || ch == '-' || ch == '.' || ch == '_' || ch == '~') {
                sb.append(ch)
            } else {
                sb.append('%')
                sb.append(HEX_DIGITS[b ushr 4])
                sb.append(HEX_DIGITS[b and 0x0F])
            }
        }
        return sb.toString()
    }

    private fun isSameOrigin(target: URI, baseUri: URI): Boolean {
        return target.scheme?.lowercase() == baseUri.scheme?.lowercase() &&
            target.host?.lowercase() == baseUri.host?.lowercase() &&
            effectivePort(target) == effectivePort(baseUri)
    }

    private fun effectivePort(uri: URI): Int {
        if (uri.port != -1) {
            return uri.port
        }
        return when (uri.scheme?.lowercase()) {
            "https" -> 443
            "http" -> 80
            else -> -1
        }
    }

    companion object {
        private const val DEFAULT_MULTIPART_THRESHOLD_BYTES = 20 * 1024 * 1024
        private const val DEFAULT_MULTIPART_PART_SIZE_BYTES = 5 * 1024 * 1024
        private const val MAX_MULTIPART_PARTS = 10_000
        private const val HEX_DIGITS = "0123456789ABCDEF"
    }
}

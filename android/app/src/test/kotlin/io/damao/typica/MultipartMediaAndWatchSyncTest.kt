package io.damao.typica

import androidx.work.ListenableWorker
import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import io.damao.typica.share.GeneratedThumbnail
import io.damao.typica.share.HttpTransportResponse
import io.damao.typica.share.MediaThumbnailGenerator
import io.damao.typica.share.ShareBlobUploadCoordinator
import io.damao.typica.share.ShareBlobUploadTransport
import io.damao.typica.share.ShareIngestionCoordinator
import io.damao.typica.share.ShareIngestionPayload
import io.damao.typica.share.ShareUploadRunner
import io.damao.typica.share.SyncCredentialSource
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.viewers.FilePreviewKind
import io.damao.typica.viewers.FileViewerModel
import io.damao.typica.viewers.ImageViewerModel
import io.damao.typica.viewers.MediaViewerModel
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.typica_ffi.FfiEncryptionMode
import uniffi.typica_ffi.FfiItem
import uniffi.typica_ffi.FfiItemKind
import uniffi.typica_ffi.FfiWatchReport
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.nio.charset.StandardCharsets
import java.security.MessageDigest
import java.util.Base64
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

private class LoopbackTestServer(
    private val requireBlobGrantForThumbnail: Boolean = false,
) : AutoCloseable {
    private val serverSocket = ServerSocket(0, 16, InetAddress.getLoopbackAddress())
    private val running = AtomicBoolean(true)
    private val blobs = ConcurrentHashMap<String, ByteArray>()
    private val blobMimes = ConcurrentHashMap<String, String>()
    private val grantedBlobs = ConcurrentHashMap.newKeySet<String>()
    private val thumbnails = ConcurrentHashMap<String, ByteArray>()
    private val thumbnailMimes = ConcurrentHashMap<String, String>()
    private val multipartSessions = ConcurrentHashMap<String, MultipartSession>()
    private val multipartSeq = AtomicInteger(0)
    private val syncSeq = AtomicInteger(0)
    private val failNextThumbPuts = AtomicInteger(0)
    private val seededItems = CopyOnWriteArrayList<Map<String, Any?>>()
    private val wsClients = CopyOnWriteArrayList<OutputStream>()
    val recordedRequests = CopyOnWriteArrayList<String>()

    private data class MultipartSession(
        val sha256: String,
        val mimeType: String,
        val parts: ConcurrentHashMap<Int, ByteArray> = ConcurrentHashMap(),
    )

    val port: Int
        get() = serverSocket.localPort

    val baseUrl: String
        get() = "http://127.0.0.1:$port"

    private val acceptThread = Thread {
        while (running.get() && !serverSocket.isClosed) {
            val socket = runCatching { serverSocket.accept() }.getOrNull() ?: break
            val worker = Thread { handleConnection(socket) }
            worker.isDaemon = true
            worker.start()
        }
    }.apply {
        isDaemon = true
        start()
    }

    fun putBlob(sha256: String, bytes: ByteArray, mimeType: String) {
        blobs[sha256] = bytes
        blobMimes[sha256] = mimeType
    }

    fun storedBlob(sha256: String): ByteArray? = blobs[sha256]

    fun putThumbnail(sha256: String, bytes: ByteArray, mimeType: String) {
        thumbnails[sha256] = bytes
        thumbnailMimes[sha256] = mimeType
    }

    fun storedThumbnail(sha256: String): ByteArray? = thumbnails[sha256]

    fun failNextThumbnailPuts(count: Int) {
        failNextThumbPuts.set(count)
    }

    fun requestCount(method: String, path: String): Int {
        val target = "$method $path"
        return recordedRequests.count { it == target }
    }

    fun waitForWsClient(timeoutMs: Long = 5_000L): Boolean {
        val deadline = System.currentTimeMillis() + timeoutMs
        while (System.currentTimeMillis() < deadline) {
            if (wsClients.isNotEmpty()) {
                return true
            }
            Thread.sleep(20)
        }
        return wsClients.isNotEmpty()
    }

    fun seedItem(
        id: String,
        kind: String,
        mimeType: String,
        title: String,
        contentInline: String?,
        blobSha256: String? = null,
    ): Int {
        val seq = syncSeq.incrementAndGet()
        val now = System.currentTimeMillis()
        seededItems.add(
            linkedMapOf(
                "id" to id,
                "folder_id" to null,
                "kind" to kind,
                "mime_type" to mimeType,
                "title" to title,
                "content_inline" to contentInline,
                "blob_sha256" to blobSha256,
                "byte_size" to (contentInline?.toByteArray(StandardCharsets.UTF_8)?.size ?: 0),
                "metadata" to emptyMap<String, Any>(),
                "extracted_text" to null,
                "encryption_mode" to "none",
                "encryption_meta" to null,
                "ai_index_status" to "pending",
                "revision" to 1,
                "pinned" to false,
                "created_at" to now,
                "updated_at" to now,
                "deleted_at" to null,
                "seq" to seq,
            )
        )
        return seq
    }

    fun broadcastWsItemUpsert(seq: Int, itemId: String) {
        val payload = "{\"seq\":$seq,\"entity_type\":\"item\",\"entity_id\":\"$itemId\",\"op\":\"upsert\"}"
        val frame = buildWsTextFrame(payload)
        for (out in wsClients) {
            runCatching {
                synchronized(out) {
                    out.write(frame)
                    out.flush()
                }
            }
        }
    }

    private fun handleConnection(socket: Socket) {
        socket.use { sock ->
            val input = sock.getInputStream()
            val output = sock.getOutputStream()
            val parsed = readHttpRequest(input) ?: return
            val pathOnly = parsed.target.substringBefore('?')
            recordedRequests.add("${parsed.method} $pathOnly")

            if (parsed.method == "GET" && pathOnly == "/v1/sync/ws") {
                val wsKey = parsed.headers["sec-websocket-key"] ?: return
                val accept = computeWsAccept(wsKey)
                val handshake = "HTTP/1.1 101 Switching Protocols\r\n" +
                    "Upgrade: websocket\r\n" +
                    "Connection: Upgrade\r\n" +
                    "Sec-WebSocket-Accept: $accept\r\n\r\n"
                output.write(handshake.toByteArray(StandardCharsets.US_ASCII))
                output.flush()
                wsClients.add(output)
                try {
                    while (running.get() && !sock.isClosed) {
                        val b = input.read()
                        if (b == -1) {
                            break
                        }
                    }
                } catch (_: IOException) {
                } finally {
                    wsClients.remove(output)
                }
                return
            }

            when {
                parsed.method == "POST" && pathOnly == "/v1/blobs/presign" -> {
                    val obj = TypicaJsonCodec.parseObjectOrNull(parsed.body.toString(StandardCharsets.UTF_8)) ?: emptyMap()
                    val sha = TypicaJsonCodec.asString(obj["sha256"]).orEmpty()
                    val byteSize = TypicaJsonCodec.asLong(obj["byte_size"]) ?: 0L
                    val mime = TypicaJsonCodec.asString(obj["mime_type"]) ?: "application/octet-stream"
                    val existing = blobs[sha]
                    val hasAccess = !requireBlobGrantForThumbnail || grantedBlobs.contains(sha)
                    val json = if (existing != null && hasAccess) {
                        TypicaJsonCodec.encodeObject(
                            mapOf(
                                "exists" to true,
                                "deduplicated" to true,
                                "sha256" to sha,
                                "r2_key" to "blobs/${sha.take(2)}/${sha.drop(2).take(2)}/$sha",
                                "upload_method" to null,
                                "upload_url" to null,
                                "commit_url" to "/v1/blobs/commit",
                                "blob" to mapOf(
                                    "sha256" to sha,
                                    "r2_key" to "blobs/${sha.take(2)}/${sha.drop(2).take(2)}/$sha",
                                    "mime_type" to (blobMimes[sha] ?: mime),
                                    "byte_size" to existing.size,
                                    "is_encrypted" to false,
                                    "thumb_r2_key" to if (thumbnails.containsKey(sha)) "thumbs/${sha.take(2)}/${sha.drop(2).take(2)}/$sha.webp" else null,
                                    "created_at" to System.currentTimeMillis(),
                                ),
                            ),
                            pretty = false,
                        )
                    } else if (byteSize > 20L * 1024L * 1024L) {
                        TypicaJsonCodec.encodeObject(
                            mapOf(
                                "exists" to false,
                                "deduplicated" to false,
                                "sha256" to sha,
                                "r2_key" to "blobs/${sha.take(2)}/${sha.drop(2).take(2)}/$sha",
                                "mime_type" to mime,
                                "byte_size" to byteSize,
                                "upload_method" to "MULTIPART",
                                "commit_url" to "/v1/blobs/commit",
                                "multipart" to mapOf(
                                    "create_url" to "/v1/blobs/multipart/create",
                                    "part_size_bytes" to 5 * 1024 * 1024,
                                    "threshold_bytes" to 20 * 1024 * 1024,
                                ),
                            ),
                            pretty = false,
                        )
                    } else {
                        TypicaJsonCodec.encodeObject(
                            mapOf(
                                "exists" to false,
                                "deduplicated" to false,
                                "sha256" to sha,
                                "r2_key" to "blobs/${sha.take(2)}/${sha.drop(2).take(2)}/$sha",
                                "mime_type" to mime,
                                "byte_size" to byteSize,
                                "upload_method" to "PUT",
                                "upload_url" to "/v1/blobs/upload/$sha",
                                "commit_url" to "/v1/blobs/commit",
                            ),
                            pretty = false,
                        )
                    }
                    writeJsonResponse(output, 200, json)
                }

                parsed.method == "POST" && pathOnly == "/v1/blobs/multipart/create" -> {
                    val obj = TypicaJsonCodec.parseObjectOrNull(parsed.body.toString(StandardCharsets.UTF_8)) ?: emptyMap()
                    val sha = TypicaJsonCodec.asString(obj["sha256"]).orEmpty()
                    val mime = TypicaJsonCodec.asString(obj["mime_type"]) ?: "application/octet-stream"
                    val uploadId = "mp_${multipartSeq.incrementAndGet()}"
                    multipartSessions[uploadId] = MultipartSession(sha256 = sha, mimeType = mime)
                    val json = TypicaJsonCodec.encodeObject(
                        mapOf(
                            "deduplicated" to false,
                            "exists" to false,
                            "upload_id" to uploadId,
                            "key" to "blobs/${sha.take(2)}/${sha.drop(2).take(2)}/$sha",
                            "r2_key" to "blobs/${sha.take(2)}/${sha.drop(2).take(2)}/$sha",
                            "sha256" to sha,
                        ),
                        pretty = false,
                    )
                    writeJsonResponse(output, 201, json)
                }

                parsed.method == "PUT" && pathOnly.startsWith("/v1/blobs/multipart/") && pathOnly.contains("/part/") -> {
                    val rest = pathOnly.removePrefix("/v1/blobs/multipart/")
                    val uploadId = rest.substringBefore("/part/")
                    val partNum = rest.substringAfter("/part/").toIntOrNull() ?: 0
                    val session = multipartSessions[uploadId]
                    if (session == null || partNum < 1) {
                        writeJsonResponse(output, 404, "{\"error\":\"upload not found\"}")
                    } else {
                        session.parts[partNum] = parsed.body
                        val etag = "etag-$partNum"
                        writeJsonResponse(output, 200, "{\"part_number\":$partNum,\"etag\":\"$etag\"}")
                    }
                }

                parsed.method == "POST" && pathOnly.startsWith("/v1/blobs/multipart/") && pathOnly.endsWith("/complete") -> {
                    val uploadId = pathOnly.removePrefix("/v1/blobs/multipart/").removeSuffix("/complete")
                    val session = multipartSessions.remove(uploadId)
                    if (session == null) {
                        writeJsonResponse(output, 404, "{\"error\":\"upload not found\"}")
                    } else {
                        val assembled = ByteArrayOutputStream()
                        session.parts.keys.sorted().forEach { partNo ->
                            assembled.write(session.parts[partNo]!!)
                        }
                        val bytes = assembled.toByteArray()
                        blobs[session.sha256] = bytes
                        blobMimes[session.sha256] = session.mimeType
                        grantedBlobs.add(session.sha256)
                        val json = TypicaJsonCodec.encodeObject(
                            mapOf(
                                "sha256" to session.sha256,
                                "r2_key" to "blobs/${session.sha256.take(2)}/${session.sha256.drop(2).take(2)}/${session.sha256}",
                                "byte_size" to bytes.size,
                                "mime_type" to session.mimeType,
                            ),
                            pretty = false,
                        )
                        writeJsonResponse(output, 200, json)
                    }
                }

                parsed.method == "DELETE" && pathOnly.startsWith("/v1/blobs/multipart/") -> {
                    val uploadId = pathOnly.removePrefix("/v1/blobs/multipart/")
                    multipartSessions.remove(uploadId)
                    writeJsonResponse(output, 200, "{\"aborted\":true}")
                }

                parsed.method == "PUT" && pathOnly.startsWith("/v1/blobs/upload/") -> {
                    val sha = pathOnly.removePrefix("/v1/blobs/upload/")
                    val mime = parsed.headers["content-type"] ?: "application/octet-stream"
                    blobs[sha] = parsed.body
                    blobMimes[sha] = mime
                    grantedBlobs.add(sha)
                    val json = TypicaJsonCodec.encodeObject(
                        mapOf(
                            "sha256" to sha,
                            "r2_key" to "blobs/${sha.take(2)}/${sha.drop(2).take(2)}/$sha",
                            "byte_size" to parsed.body.size,
                            "mime_type" to mime,
                            "deduplicated" to false,
                        ),
                        pretty = false,
                    )
                    writeJsonResponse(output, 201, json)
                }

                parsed.method == "POST" && pathOnly == "/v1/blobs/commit" -> {
                    val obj = TypicaJsonCodec.parseObjectOrNull(parsed.body.toString(StandardCharsets.UTF_8)) ?: emptyMap()
                    val sha = TypicaJsonCodec.asString(obj["sha256"]).orEmpty()
                    if (requireBlobGrantForThumbnail && !grantedBlobs.contains(sha)) {
                        writeJsonResponse(output, 403, "{\"error\":\"Forbidden\",\"message\":\"Blob access denied\"}")
                        return
                    }
                    val mime = TypicaJsonCodec.asString(obj["mime_type"]) ?: blobMimes[sha] ?: "application/octet-stream"
                    val size = blobs[sha]?.size ?: 0
                    val json = TypicaJsonCodec.encodeObject(
                        mapOf(
                            "sha256" to sha,
                            "r2_key" to "blobs/${sha.take(2)}/${sha.drop(2).take(2)}/$sha",
                            "mime_type" to mime,
                            "byte_size" to size,
                            "is_encrypted" to false,
                            "thumb_r2_key" to if (thumbnails.containsKey(sha)) "thumbs/${sha.take(2)}/${sha.drop(2).take(2)}/$sha.webp" else null,
                            "created_at" to System.currentTimeMillis(),
                            "deduplicated" to false,
                        ),
                        pretty = false,
                    )
                    writeJsonResponse(output, 201, json)
                }

                parsed.method == "PUT" && pathOnly.startsWith("/v1/blobs/thumb/") -> {
                    val sha = pathOnly.removePrefix("/v1/blobs/thumb/")
                    if (requireBlobGrantForThumbnail && !grantedBlobs.contains(sha)) {
                        writeJsonResponse(output, 403, "{\"error\":\"Forbidden\",\"message\":\"Blob access denied\"}")
                        return
                    }
                    if (failNextThumbPuts.getAndUpdate { cur -> if (cur > 0) cur - 1 else 0 } > 0) {
                        writeJsonResponse(output, 503, "{\"error\":\"Transient thumbnail failure\"}")
                        return
                    }
                    val mime = parsed.headers["content-type"] ?: "image/webp"
                    thumbnails[sha] = parsed.body
                    thumbnailMimes[sha] = mime
                    val thumbKey = "thumbs/${sha.take(2)}/${sha.drop(2).take(2)}/$sha.webp"
                    val json = TypicaJsonCodec.encodeObject(
                        mapOf(
                            "sha256" to sha,
                            "thumb_r2_key" to thumbKey,
                            "byte_size" to parsed.body.size,
                            "mime_type" to mime,
                            "etag" to "thumb-etag-1",
                        ),
                        pretty = false,
                    )
                    writeJsonResponse(output, 201, json)
                }

                parsed.method == "GET" && pathOnly.startsWith("/v1/blobs/") && pathOnly.endsWith("/thumb") -> {
                    val sha = pathOnly.removePrefix("/v1/blobs/").removeSuffix("/thumb")
                    val thumb = thumbnails[sha]
                    if (thumb == null) {
                        writeJsonResponse(output, 404, "{\"error\":\"Thumbnail not found\"}")
                    } else {
                        writeBytesResponse(output, 200, thumbnailMimes[sha] ?: "image/webp", thumb)
                    }
                }

                parsed.method == "GET" && pathOnly.startsWith("/v1/blobs/") -> {
                    val sha = pathOnly.removePrefix("/v1/blobs/")
                    val data = blobs[sha]
                    if (data == null) {
                        writeJsonResponse(output, 404, "{\"error\":\"Blob not found\"}")
                    } else {
                        writeBytesResponse(output, 200, blobMimes[sha] ?: "application/octet-stream", data)
                    }
                }

                parsed.method == "GET" && pathOnly == "/v1/sync/delta" -> {
                    val sinceSeq = parsed.target.substringAfter("since_seq=", "0").substringBefore('&').toIntOrNull() ?: 0
                    val deltaItems = seededItems.filter { (it["seq"] as Int) > sinceSeq }
                    val entries = deltaItems.map { item ->
                        mapOf(
                            "seq" to item["seq"],
                            "entity_type" to "item",
                            "entity_id" to item["id"],
                            "op" to "upsert",
                            "created_at" to item["created_at"],
                        )
                    }
                    val entitiesItems = deltaItems.map { item ->
                        val flat = linkedMapOf<String, Any?>()
                        for ((k, v) in item) {
                            if (k != "seq") {
                                flat[k] = v
                            }
                        }
                        flat["tags"] = emptyList<Any>()
                        flat["backlinks"] = emptyList<Any>()
                        flat["outgoing_links"] = emptyList<Any>()
                        flat
                    }
                    val latestSeq = syncSeq.get()
                    val json = TypicaJsonCodec.encodeObject(
                        mapOf(
                            "since_seq" to sinceSeq,
                            "latest_seq" to latestSeq,
                            "has_more" to false,
                            "entries" to entries,
                            "entities" to mapOf(
                                "items" to entitiesItems,
                                "folders" to emptyList<Any>(),
                                "tags" to emptyList<Any>(),
                                "config" to emptyList<Any>(),
                            ),
                        ),
                        pretty = false,
                    )
                    writeJsonResponse(output, 200, json)
                }

                parsed.method == "POST" && pathOnly == "/v1/sync/push" -> {
                    val pushObj = TypicaJsonCodec.parseObjectOrNull(parsed.body.toString(StandardCharsets.UTF_8))
                    val mutations = (pushObj?.get("mutations") as? JsonValue.Array)?.elements.orEmpty()
                    val results = mutations.mapIndexed { idx, entry ->
                        val m = (entry as? JsonValue.Object)?.entries
                        val cid = TypicaJsonCodec.asString(m?.get("client_mutation_id")) ?: "cid_$idx"
                        val entityType = TypicaJsonCodec.asString(m?.get("entity_type")) ?: "item"
                        val entityId = TypicaJsonCodec.asString(m?.get("entity_id")) ?: "id_$idx"
                        val op = TypicaJsonCodec.asString(m?.get("op")) ?: "upsert"
                        val seq = syncSeq.incrementAndGet()
                        mapOf(
                            "client_mutation_id" to cid,
                            "status" to "applied",
                            "replayed" to false,
                            "entity_type" to entityType,
                            "entity_id" to entityId,
                            "op" to op,
                            "revision" to 1,
                            "seq" to seq,
                        )
                    }
                    val json = TypicaJsonCodec.encodeObject(
                        mapOf(
                            "results" to results,
                            "conflicts" to emptyList<Any>(),
                            "latest_seq" to syncSeq.get(),
                        ),
                        pretty = false,
                    )
                    writeJsonResponse(output, 200, json)
                }

                else -> {
                    writeJsonResponse(output, 404, "{\"error\":\"not found\"}")
                }
            }
        }
    }

    private data class ParsedHttpRequest(
        val method: String,
        val target: String,
        val headers: Map<String, String>,
        val body: ByteArray,
    )

    private fun readHttpRequest(input: InputStream): ParsedHttpRequest? {
        val headerBuf = ByteArrayOutputStream()
        var prev3 = 0
        var prev2 = 0
        var prev1 = 0
        while (true) {
            val b = input.read()
            if (b == -1) {
                if (headerBuf.size() == 0) return null
                break
            }
            headerBuf.write(b)
            if (prev3 == '\r'.code && prev2 == '\n'.code && prev1 == '\r'.code && b == '\n'.code) {
                break
            }
            prev3 = prev2
            prev2 = prev1
            prev1 = b
        }
        val headerText = headerBuf.toByteArray().toString(StandardCharsets.ISO_8859_1)
        val lines = headerText.split("\r\n").filter { it.isNotEmpty() }
        if (lines.isEmpty()) return null
        val parts = lines.first().split(' ')
        if (parts.size < 2) return null
        val method = parts[0]
        val target = parts[1]
        val headers = linkedMapOf<String, String>()
        for (line in lines.drop(1)) {
            val colon = line.indexOf(':')
            if (colon > 0) {
                headers[line.substring(0, colon).trim().lowercase()] = line.substring(colon + 1).trim()
            }
        }
        val contentLength = headers["content-length"]?.toIntOrNull() ?: 0
        val body = if (contentLength > 0) {
            val buf = ByteArray(contentLength)
            var read = 0
            while (read < contentLength) {
                val n = input.read(buf, read, contentLength - read)
                if (n <= 0) break
                read += n
            }
            buf
        } else {
            ByteArray(0)
        }
        return ParsedHttpRequest(method = method, target = target, headers = headers, body = body)
    }

    private fun writeJsonResponse(output: OutputStream, status: Int, json: String) {
        writeBytesResponse(output, status, "application/json", json.toByteArray(StandardCharsets.UTF_8))
    }

    private fun writeBytesResponse(output: OutputStream, status: Int, contentType: String, bytes: ByteArray) {
        val reason = when (status) {
            200 -> "OK"
            201 -> "Created"
            403 -> "Forbidden"
            404 -> "Not Found"
            503 -> "Service Unavailable"
            else -> "Error"
        }
        val header = "HTTP/1.1 $status $reason\r\n" +
            "Content-Type: $contentType\r\n" +
            "Content-Length: ${bytes.size}\r\n" +
            "Connection: close\r\n\r\n"
        output.write(header.toByteArray(StandardCharsets.US_ASCII))
        output.write(bytes)
        output.flush()
    }

    private fun computeWsAccept(key: String): String {
        val sha1 = MessageDigest.getInstance("SHA-1")
            .digest((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").toByteArray(StandardCharsets.US_ASCII))
        return Base64.getEncoder().encodeToString(sha1)
    }

    private fun buildWsTextFrame(text: String): ByteArray {
        val payload = text.toByteArray(StandardCharsets.UTF_8)
        val out = ByteArrayOutputStream()
        out.write(0x81)
        when {
            payload.size <= 125 -> out.write(payload.size)
            payload.size <= 65535 -> {
                out.write(126)
                out.write((payload.size ushr 8) and 0xFF)
                out.write(payload.size and 0xFF)
            }
            else -> error("Payload too large for test frame")
        }
        out.write(payload)
        return out.toByteArray()
    }

    override fun close() {
        running.set(false)
        wsClients.forEach { runCatching { it.close() } }
        wsClients.clear()
        runCatching { serverSocket.close() }
        acceptThread.join(1_000)
    }
}

class MultipartMediaAndWatchSyncTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    private fun sha256Hex(bytes: ByteArray): String {
        val digest = MessageDigest.getInstance("SHA-256").digest(bytes)
        return digest.joinToString("") { "%02x".format(it) }
    }

    @Test
    fun largeVideoOver20MbRoutesThroughFfiMultipartUploadAndUploadsPosterThumbnail() = runBlocking {
        val baseDir = tempFolder.newFolder("share-multipart-ffi")
        val dbPath = File(baseDir, "typica.db").absolutePath
        val blobsDir = File(baseDir, "blobs").absolutePath
        val largeVideoBytes = ByteArray(21 * 1024 * 1024 + 321) { idx -> (idx % 251).toByte() }
        val expectedVideoSha = sha256Hex(largeVideoBytes)
        val posterBytes = byteArrayOf(0x52, 0x49, 0x46, 0x46, 0x10, 0x20, 0x30, 0x40)

        val stubGenerator = object : MediaThumbnailGenerator {
            override fun generateImageThumbnail(imageBytes: ByteArray, mimeType: String, maxDimensionPx: Int): GeneratedThumbnail? {
                return null
            }

            override fun generateVideoPoster(videoFile: File, mimeType: String, maxDimensionPx: Int): GeneratedThumbnail {
                assertTrue(videoFile.exists())
                assertEquals(largeVideoBytes.size.toLong(), videoFile.length())
                return GeneratedThumbnail(bytes = posterBytes, mimeType = "image/webp")
            }
        }

        LoopbackTestServer().use { server ->
            lateinit var stagedSha: String
            TypicaRepository.open(dbPath, blobsDir).use { repo ->
                val coordinator = ShareIngestionCoordinator(repo, baseDir, thumbnailGenerator = stubGenerator)
                val ingested = coordinator.ingest(
                    ShareIngestionPayload.Video(
                        bytes = largeVideoBytes,
                        filename = "lecture-4k.mp4",
                        mimeType = "video/mp4",
                        notes = "Large shared clip",
                    )
                )
                val descriptor = requireNotNull(ingested.stagedBlob)
                stagedSha = descriptor.sha256
                assertEquals(expectedVideoSha, stagedSha)
                assertNotNull(descriptor.thumbRelativePath)
                assertEquals("image/webp", descriptor.thumbMimeType)
                assertArrayEquals(posterBytes, repo.getCachedBlobThumbnail(stagedSha))
            }

            val creds = object : SyncCredentialSource {
                override fun getSyncEndpoint(): String = server.baseUrl
                override fun getBearerToken(): String = "pat_share_multipart"
            }

            val result = ShareUploadRunner(
                dbPath = dbPath,
                blobsDir = blobsDir,
                storageBaseDir = baseDir,
                credentialSource = creds,
            ).run()

            assertEquals(ListenableWorker.Result.success(), result)
            assertEquals(1, server.requestCount("POST", "/v1/blobs/presign"))
            assertEquals(1, server.requestCount("POST", "/v1/blobs/multipart/create"))
            assertEquals(5, (1..5).count { part -> server.requestCount("PUT", "/v1/blobs/multipart/mp_1/part/$part") == 1 })
            assertEquals(1, server.requestCount("POST", "/v1/blobs/multipart/mp_1/complete"))
            assertEquals(1, server.requestCount("POST", "/v1/blobs/commit"))
            assertEquals(1, server.requestCount("PUT", "/v1/blobs/thumb/$stagedSha"))
            assertEquals(1, server.requestCount("POST", "/v1/sync/push"))
            assertArrayEquals(largeVideoBytes, server.storedBlob(stagedSha))
            assertArrayEquals(posterBytes, server.storedThumbnail(stagedSha))

            TypicaRepository.open(dbPath, blobsDir).use { repo ->
                val coordinator = ShareIngestionCoordinator(repo, baseDir)
                assertTrue(coordinator.pendingStagedBlobs().isEmpty())
                assertEquals(0uL, repo.outboxPendingCount())
            }
        }
    }

    @Test
    fun shareBlobUploadCoordinatorMultipartTransportEncodesUploadIdUploadsThumbnailAndAbortsOnFailure() = runBlocking {
        val baseDir = tempFolder.newFolder("share-multipart-transport")
        val dbPath = File(baseDir, "typica.db").absolutePath
        val blobsDir = File(baseDir, "blobs").absolutePath
        val imageBytes = ByteArray(21 * 1024 * 1024 + 7) { idx -> (idx % 199).toByte() }
        val thumbBytes = byteArrayOf(0x52, 0x49, 0x46, 0x46, 0x55, 0x66, 0x77)

        val stubGenerator = object : MediaThumbnailGenerator {
            override fun generateImageThumbnail(imageBytes: ByteArray, mimeType: String, maxDimensionPx: Int): GeneratedThumbnail {
                return GeneratedThumbnail(bytes = thumbBytes, mimeType = "image/webp")
            }

            override fun generateVideoPoster(videoFile: File, mimeType: String, maxDimensionPx: Int): GeneratedThumbnail? = null
        }

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            val coordinator = ShareIngestionCoordinator(repo, baseDir, thumbnailGenerator = stubGenerator)
            val ingested = coordinator.ingest(
                ShareIngestionPayload.Image(
                    bytes = imageBytes,
                    filename = "panorama.png",
                    mimeType = "image/png",
                    caption = "High-res image",
                )
            )
            val sha = ingested.stagedBlob!!.sha256

            val abortEvents = mutableListOf<String>()
            val failingTransport = object : ShareBlobUploadTransport {
                override suspend fun send(
                    method: String,
                    url: String,
                    headers: Map<String, String>,
                    body: ByteArray?,
                ): HttpTransportResponse {
                    abortEvents.add("$method $url")
                    return when {
                        url.endsWith("/v1/blobs/presign") -> HttpTransportResponse(
                            200,
                            "{\"exists\":false,\"upload_method\":\"MULTIPART\",\"multipart\":{\"create_url\":\"/v1/blobs/multipart/create\",\"part_size_bytes\":5242880,\"threshold_bytes\":20971520}}".toByteArray(),
                        )
                        url.endsWith("/v1/blobs/multipart/create") -> HttpTransportResponse(
                            201,
                            "{\"exists\":false,\"deduplicated\":false,\"upload_id\":\"stg.0123456789abcdef.r2/id/with/slash\",\"sha256\":\"$sha\"}".toByteArray(),
                        )
                        method == "PUT" && url.contains("/part/2") -> HttpTransportResponse(503, ByteArray(0))
                        method == "PUT" && url.contains("/part/") -> {
                            val partNo = url.substringAfter("/part/").substringBefore("?").toInt()
                            HttpTransportResponse(200, "{\"part_number\":$partNo,\"etag\":\"e-$partNo\"}".toByteArray())
                        }
                        method == "DELETE" && url.contains("/v1/blobs/multipart/") -> HttpTransportResponse(200, "{\"aborted\":true}".toByteArray())
                        else -> HttpTransportResponse(500, ByteArray(0))
                    }
                }
            }

            var syncCalled = false
            var failed = false
            try {
                ShareBlobUploadCoordinator(coordinator, failingTransport).flushBlobsAndSync(
                    endpointUrl = "https://api.typica.dev",
                    bearerToken = "tok_abort",
                    onSync = { syncCalled = true },
                )
            } catch (_: IllegalStateException) {
                failed = true
            }
            assertTrue(failed)
            assertFalse(syncCalled)
            assertTrue(abortEvents.any { it.startsWith("DELETE https://api.typica.dev/v1/blobs/multipart/stg.0123456789abcdef.r2%2Fid%2Fwith%2Fslash?sha256=$sha") })
            assertFalse(abortEvents.any { it.contains("/complete") })
            assertEquals(1, coordinator.pendingStagedBlobs().size)

            val okEvents = mutableListOf<String>()
            val successTransport = object : ShareBlobUploadTransport {
                override suspend fun send(
                    method: String,
                    url: String,
                    headers: Map<String, String>,
                    body: ByteArray?,
                ): HttpTransportResponse {
                    okEvents.add("$method $url")
                    return when {
                        url.endsWith("/v1/blobs/presign") -> HttpTransportResponse(
                            200,
                            "{\"exists\":false,\"upload_method\":\"MULTIPART\",\"multipart\":{\"create_url\":\"/v1/blobs/multipart/create\",\"part_size_bytes\":5242880,\"threshold_bytes\":20971520}}".toByteArray(),
                        )
                        url.endsWith("/v1/blobs/multipart/create") -> HttpTransportResponse(
                            201,
                            "{\"exists\":false,\"deduplicated\":false,\"upload_id\":\"stg.0123456789abcdef.r2/id/with/slash\",\"sha256\":\"$sha\"}".toByteArray(),
                        )
                        method == "PUT" && url.contains("/part/") -> {
                            val partNo = url.substringAfter("/part/").substringBefore("?").toInt()
                            HttpTransportResponse(200, "{\"part_number\":$partNo,\"etag\":\"e-$partNo\"}".toByteArray())
                        }
                        url.endsWith("/complete") -> HttpTransportResponse(
                            200,
                            "{\"sha256\":\"$sha\",\"byte_size\":${imageBytes.size},\"mime_type\":\"image/png\"}".toByteArray(),
                        )
                        url.endsWith("/v1/blobs/commit") -> HttpTransportResponse(201, "{}".toByteArray())
                        url.endsWith("/v1/blobs/thumb/$sha") -> {
                            assertArrayEquals(thumbBytes, body)
                            HttpTransportResponse(201, "{}".toByteArray())
                        }
                        else -> HttpTransportResponse(500, ByteArray(0))
                    }
                }
            }

            val flushResult = ShareBlobUploadCoordinator(coordinator, successTransport).flushBlobsAndSync(
                endpointUrl = "https://api.typica.dev",
                bearerToken = "tok_ok",
                onSync = { okEvents.add("SYNC") },
            )
            assertEquals(1, flushResult.uploadedBlobs)
            assertTrue(flushResult.syncInvoked)
            assertTrue(coordinator.pendingStagedBlobs().isEmpty())
            assertEquals(
                listOf(
                    "POST https://api.typica.dev/v1/blobs/presign",
                    "POST https://api.typica.dev/v1/blobs/multipart/create",
                    "PUT https://api.typica.dev/v1/blobs/multipart/stg.0123456789abcdef.r2%2Fid%2Fwith%2Fslash/part/1?sha256=$sha",
                    "PUT https://api.typica.dev/v1/blobs/multipart/stg.0123456789abcdef.r2%2Fid%2Fwith%2Fslash/part/2?sha256=$sha",
                    "PUT https://api.typica.dev/v1/blobs/multipart/stg.0123456789abcdef.r2%2Fid%2Fwith%2Fslash/part/3?sha256=$sha",
                    "PUT https://api.typica.dev/v1/blobs/multipart/stg.0123456789abcdef.r2%2Fid%2Fwith%2Fslash/part/4?sha256=$sha",
                    "PUT https://api.typica.dev/v1/blobs/multipart/stg.0123456789abcdef.r2%2Fid%2Fwith%2Fslash/part/5?sha256=$sha",
                    "POST https://api.typica.dev/v1/blobs/multipart/stg.0123456789abcdef.r2%2Fid%2Fwith%2Fslash/complete",
                    "POST https://api.typica.dev/v1/blobs/commit",
                    "PUT https://api.typica.dev/v1/blobs/thumb/$sha",
                    "SYNC",
                ),
                okEvents,
            )
        }
    }

    @Test
    fun viewersFetchRemoteBlobsAndThumbnailsWithLocalCacheAndPlaceholderFallback() = runBlocking {
        val dir1 = tempFolder.newFolder("viewer-ws1")
        val dir2 = tempFolder.newFolder("viewer-ws2")
        val mediaCache = tempFolder.newFolder("viewer-media-cache")
        val imageBytes = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x11, 0x22)
        val imageThumb = byteArrayOf(0x52, 0x49, 0x46, 0x46, 0x01, 0x02, 0x03)
        val videoBytes = "ftypmp42-remote-video-payload".toByteArray(StandardCharsets.UTF_8)
        val videoPoster = byteArrayOf(0x52, 0x49, 0x46, 0x46, 0x04, 0x05, 0x06)
        val csvBytes = "metric,value\nlatency,12\n".toByteArray(StandardCharsets.UTF_8)
        val missingSha = sha256Hex("missing-blob".toByteArray(StandardCharsets.UTF_8))

        LoopbackTestServer().use { server ->
            val imgSha = sha256Hex(imageBytes)
            val vidSha = sha256Hex(videoBytes)
            val csvSha = sha256Hex(csvBytes)

            TypicaRepository.open(File(dir1, "w1.db").absolutePath, File(dir1, "blobs").absolutePath).use { r1 ->
                r1.configureSync(server.baseUrl, "pat_viewer", "android-1")
                assertEquals(imgSha, r1.registerLocalBlob("image/png", imageBytes, pinned = true))
                r1.uploadBlob(imgSha)
                r1.uploadBlobThumbnail(imgSha, imageThumb, "image/webp")
                assertArrayEquals(imageThumb, r1.getCachedBlobThumbnail(imgSha))

                assertEquals(vidSha, r1.registerLocalBlob("video/mp4", videoBytes, pinned = true))
                r1.uploadBlob(vidSha)
                r1.uploadBlobThumbnail(vidSha, videoPoster, "image/webp")

                assertEquals(csvSha, r1.registerLocalBlob("text/csv", csvBytes, pinned = true))
                r1.uploadBlob(csvSha)
            }

            server.seedItem(
                id = "remote-img-1",
                kind = "image",
                mimeType = "image/png",
                title = "Remote Image",
                contentInline = "{\"caption\":\"Arch diagram\"}",
                blobSha256 = imgSha,
            )
            server.seedItem(
                id = "remote-vid-1",
                kind = "video",
                mimeType = "video/mp4",
                title = "Remote Video",
                contentInline = "{\"notes\":\"Demo clip\"}",
                blobSha256 = vidSha,
            )
            server.seedItem(
                id = "remote-csv-1",
                kind = "file",
                mimeType = "text/csv",
                title = "report.csv",
                contentInline = "{\"filename\":\"report.csv\"}",
                blobSha256 = csvSha,
            )

            TypicaRepository.open(File(dir2, "w2.db").absolutePath, File(dir2, "blobs").absolutePath).use { r2 ->
                TypicaWorkspaceState(r2).use { state ->
                    state.bootstrapColdStart()
                    state.configureSync(server.baseUrl, "pat_viewer", "android-2")
                    r2.pullNow()

                    val imgItem = requireNotNull(r2.getItem("remote-img-1")).item
                    val vidItem = requireNotNull(r2.getItem("remote-vid-1")).item
                    val csvItem = requireNotNull(r2.getItem("remote-csv-1")).item

                    assertEquals(0, server.requestCount("GET", "/v1/blobs/$imgSha/thumb"))
                    assertEquals(0, server.requestCount("GET", "/v1/blobs/$vidSha/thumb"))
                    assertEquals(0, server.requestCount("GET", "/v1/blobs/$imgSha"))
                    assertEquals(0, server.requestCount("GET", "/v1/blobs/$vidSha"))

                    val imgModel = ImageViewerModel()
                    imgModel.load(imgItem, cachedBlobBytes = state.getCachedBlob(imgSha))
                    assertNull(imgModel.imageBytes)
                    assertNull(imgModel.thumbnailBytes)

                    imgModel.loadThumbnail(imgItem, state::loadBlobThumbnail)
                    assertArrayEquals(imageThumb, imgModel.loadState.value.thumbnailBytes)
                    assertFalse(imgModel.loadState.value.isThumbnailFromLocalCache)
                    assertEquals(1, server.requestCount("GET", "/v1/blobs/$imgSha/thumb"))

                    val imgModel2 = ImageViewerModel()
                    imgModel2.load(imgItem, cachedBlobBytes = null)
                    imgModel2.loadThumbnail(imgItem, state::loadBlobThumbnail)
                    assertArrayEquals(imageThumb, imgModel2.loadState.value.thumbnailBytes)
                    assertTrue(imgModel2.loadState.value.isThumbnailFromLocalCache)
                    assertEquals(1, server.requestCount("GET", "/v1/blobs/$imgSha/thumb"))

                    imgModel.fetchFullImage(imgItem, state::fetchBlobOrThrow)
                    assertArrayEquals(imageBytes, imgModel.imageBytes)
                    assertEquals(1, server.requestCount("GET", "/v1/blobs/$imgSha"))

                    val mediaModel = MediaViewerModel(FfiItemKind.VIDEO)
                    mediaModel.load(vidItem, cachedBlobBytes = state.getCachedBlob(vidSha), cacheDir = mediaCache)
                    assertNull(mediaModel.loadState.value.posterBytes)
                    assertNull(mediaModel.playbackUriString)

                    mediaModel.loadPosterThumbnail(vidItem, state::loadBlobThumbnail)
                    assertArrayEquals(videoPoster, mediaModel.loadState.value.posterBytes)
                    assertFalse(mediaModel.loadState.value.isPosterFromLocalCache)
                    assertEquals(1, server.requestCount("GET", "/v1/blobs/$vidSha/thumb"))

                    val mediaModel2 = MediaViewerModel(FfiItemKind.VIDEO)
                    mediaModel2.load(vidItem, cachedBlobBytes = null, cacheDir = mediaCache)
                    mediaModel2.loadPosterThumbnail(vidItem, state::loadBlobThumbnail)
                    assertArrayEquals(videoPoster, mediaModel2.loadState.value.posterBytes)
                    assertTrue(mediaModel2.loadState.value.isPosterFromLocalCache)
                    assertEquals(1, server.requestCount("GET", "/v1/blobs/$vidSha/thumb"))

                    mediaModel.fetchMediaBlob(vidItem, mediaCache, state::fetchBlobOrThrow, pinned = true)
                    assertTrue(mediaModel.isUsingLocalCache)
                    assertNotNull(mediaModel.playbackUriString)
                    assertTrue(mediaModel.playbackUriString!!.startsWith("file:"))
                    assertEquals(1, server.requestCount("GET", "/v1/blobs/$vidSha"))

                    val fileModel = FileViewerModel()
                    fileModel.load(csvItem, cachedBlobBytes = null, cacheDir = mediaCache)
                    assertEquals(0, fileModel.byteSize)
                    fileModel.fetchFileBlob(csvItem, mediaCache, state::fetchBlobOrThrow)
                    assertEquals(FilePreviewKind.CSV, fileModel.previewKind)
                    assertEquals(listOf("metric", "value"), fileModel.csvData?.headers)

                    val missingItem = FfiItem(
                        id = "missing-media-1",
                        kind = FfiItemKind.VIDEO,
                        mimeType = "video/mp4",
                        title = "Missing Video",
                        contentInline = null,
                        blobSha256 = missingSha,
                        folderId = null,
                        encryptionMode = FfiEncryptionMode.NONE,
                        decryptionLocked = false,
                        pinned = false,
                        revision = 1uL,
                        createdAt = 1L,
                        updatedAt = 1L,
                        deletedAt = null,
                    )
                    val missingModel = MediaViewerModel(FfiItemKind.VIDEO)
                    missingModel.load(missingItem, cachedBlobBytes = null, cacheDir = mediaCache)
                    missingModel.loadPosterThumbnail(missingItem, state::loadBlobThumbnail)
                    assertNull(missingModel.loadState.value.posterBytes)
                    assertFalse(missingModel.loadState.value.isLoadingPoster)
                }
            }
        }
    }

    @Test
    fun watchSyncOnceReceivesWebSocketDeltaAndBackgroundWatchLoopCancelsAndBacksOffCleanly() = runBlocking {
        val dir = tempFolder.newFolder("watch-sync")
        val dbPath = File(dir, "typica.db").absolutePath
        val blobsDir = File(dir, "blobs").absolutePath

        LoopbackTestServer().use { server ->
            TypicaRepository.open(dbPath, blobsDir).use { repo ->
                TypicaWorkspaceState(repo).use { state ->
                    state.bootstrapColdStart()
                    state.configureSync(server.baseUrl, "pat_watch", "android-watch")

                    val pusher = Thread {
                        assertTrue(server.waitForWsClient(5_000L))
                        val seq = server.seedItem(
                            id = "ws-pushed-item-1",
                            kind = "markdown",
                            mimeType = "text/markdown",
                            title = "Arrived via WebSocket",
                            contentInline = "Synced via watch_sync_once",
                        )
                        server.broadcastWsItemUpsert(seq, "ws-pushed-item-1")
                    }.apply {
                        isDaemon = true
                        start()
                    }

                    val report = state.watchSyncOnce(maxEvents = 1uL, timeoutSecs = 5uL, pullOnly = false)
                    pusher.join(5_000L)

                    assertNotNull(report)
                    assertEquals(1uL, report!!.eventsReceived)
                    assertTrue(report.pullsRun >= 1uL)
                    assertTrue(report.lastSyncedSeq >= 1uL)
                    assertEquals("max_events", report.stopReason)
                    assertFalse(state.uiState.value.isWatching)
                    assertTrue(state.uiState.value.items.any { it.id == "ws-pushed-item-1" })
                    assertEquals("Arrived via WebSocket", rGetTitle(repo, "ws-pushed-item-1"))
                }
            }
        }

        val backoffDir = tempFolder.newFolder("watch-loop-backoff")
        val calls = AtomicInteger(0)
        TypicaRepository.openInMemory(backoffDir.absolutePath).use { repo ->
            val state = TypicaWorkspaceState(
                repository = repo,
                watchExecutor = { _, _, _ ->
                    val count = calls.incrementAndGet()
                    if (count <= 2) {
                        throw IOException("transient ws disconnect #$count")
                    }
                    FfiWatchReport(
                        eventsReceived = 0uL,
                        pullsRun = 0uL,
                        pushesRun = 0uL,
                        reconnects = 0uL,
                        lastSyncedSeq = 0uL,
                        stopReason = "timeout",
                    )
                },
            )
            state.use {
                it.bootstrapColdStart()
                it.configureSync("https://api.typica.dev", "pat_loop", "android-loop")
                val job = it.startBackgroundWatchLoop(
                    maxEvents = 5uL,
                    timeoutSecs = 1uL,
                    pullOnly = false,
                    reconnectBaseDelayMs = 20L,
                    reconnectMaxDelayMs = 80L,
                )
                assertNotNull(job)
                val deadline = System.currentTimeMillis() + 3_000L
                while (calls.get() < 3 && System.currentTimeMillis() < deadline) {
                    delay(15L)
                }
                assertTrue(calls.get() >= 3)
                it.stopBackgroundWatchLoop()
                delay(50L)
                assertFalse(it.uiState.value.isWatching)
                val countAtStop = calls.get()
                delay(60L)
                assertEquals(countAtStop, calls.get())
            }
        }
    }

    private fun rGetTitle(repo: TypicaRepository, itemId: String): String? {
        return repo.getItem(itemId)?.item?.title
    }

    @Test
    fun e2eeVaultItemsExcludePlaintextThumbnailsAndViewerThumbnailBlobFetches() = runBlocking {
        val baseDir = tempFolder.newFolder("e2ee-vault-exclusion")
        val dbPath = File(baseDir, "typica.db").absolutePath
        val blobsDir = File(baseDir, "blobs").absolutePath
        var generatorInvoked = false
        val trackingGenerator = object : MediaThumbnailGenerator {
            override fun generateImageThumbnail(imageBytes: ByteArray, mimeType: String, maxDimensionPx: Int): GeneratedThumbnail {
                generatorInvoked = true
                return GeneratedThumbnail(byteArrayOf(1, 2, 3), "image/webp")
            }

            override fun generateVideoPoster(videoFile: File, mimeType: String, maxDimensionPx: Int): GeneratedThumbnail {
                generatorInvoked = true
                return GeneratedThumbnail(byteArrayOf(4, 5, 6), "image/webp")
            }
        }

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            repo.setupVault("vault-passphrase-123")
            val vaultFolder = repo.createFolder("Private Vault", isVault = true)
            val coordinator = ShareIngestionCoordinator(repo, baseDir, thumbnailGenerator = trackingGenerator)

            var rejectedVaultMedia = false
            try {
                coordinator.ingest(
                    ShareIngestionPayload.Image(
                        bytes = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 1, 2, 3),
                        filename = "secret.png",
                        mimeType = "image/png",
                        caption = "Secret",
                    ),
                    folderId = vaultFolder.id,
                )
            } catch (_: IllegalArgumentException) {
                rejectedVaultMedia = true
            }
            assertTrue(rejectedVaultMedia)
            assertFalse(generatorInvoked)
            assertTrue(coordinator.pendingStagedBlobs().isEmpty())

            var rejectedEncryptVideo = false
            try {
                coordinator.ingest(
                    ShareIngestionPayload.Video(
                        bytes = ByteArray(21 * 1024 * 1024) { 7 },
                        filename = "secret-video.mp4",
                        mimeType = "video/mp4",
                        notes = null,
                    ),
                    encrypt = true,
                )
            } catch (_: IllegalArgumentException) {
                rejectedEncryptVideo = true
            }
            assertTrue(rejectedEncryptVideo)
            assertFalse(generatorInvoked)
            assertTrue(coordinator.pendingStagedBlobs().isEmpty())

            val inlineVaultResult = coordinator.ingest(
                ShareIngestionPayload.Markdown("# Vault Note\nTop secret", title = "Vault Note"),
                folderId = vaultFolder.id,
            )
            assertEquals(FfiEncryptionMode.E2EE_V1, inlineVaultResult.item.item.encryptionMode)
            assertNull(inlineVaultResult.stagedBlob)
            assertFalse(generatorInvoked)

            var thumbLoaderCalls = 0
            var blobFetcherCalls = 0
            val fakeVaultMedia = FfiItem(
                id = "vault-media-item",
                kind = FfiItemKind.IMAGE,
                mimeType = "image/png",
                title = "[Encrypted]",
                contentInline = null,
                blobSha256 = sha256Hex("vault-blob".toByteArray(StandardCharsets.UTF_8)),
                folderId = vaultFolder.id,
                encryptionMode = FfiEncryptionMode.E2EE_V1,
                decryptionLocked = true,
                pinned = false,
                revision = 1uL,
                createdAt = 1L,
                updatedAt = 1L,
                deletedAt = null,
            )

            val imgModel = ImageViewerModel()
            imgModel.load(fakeVaultMedia, cachedBlobBytes = null)
            imgModel.loadThumbnail(fakeVaultMedia) {
                thumbLoaderCalls += 1
                fail("E2EE thumbnail loader must not be called")
                null
            }
            imgModel.fetchFullImage(fakeVaultMedia, { _, _ ->
                blobFetcherCalls += 1
                fail("E2EE blob fetcher must not be called")
                ByteArray(0)
            })
            assertNull(imgModel.loadState.value.thumbnailBytes)
            assertNotNull(imgModel.loadState.value.fetchError)

            val vidVaultItem = fakeVaultMedia.copy(kind = FfiItemKind.VIDEO, mimeType = "video/mp4")
            val mediaModel = MediaViewerModel(FfiItemKind.VIDEO)
            mediaModel.load(vidVaultItem, cachedBlobBytes = null, cacheDir = baseDir)
            mediaModel.loadPosterThumbnail(vidVaultItem) {
                thumbLoaderCalls += 1
                fail("E2EE poster loader must not be called")
                null
            }
            mediaModel.fetchMediaBlob(vidVaultItem, baseDir, { _, _ ->
                blobFetcherCalls += 1
                fail("E2EE media blob fetcher must not be called")
                ByteArray(0)
            })
            assertNull(mediaModel.loadState.value.posterBytes)
            assertNotNull(mediaModel.playbackError)

            val fileVaultItem = fakeVaultMedia.copy(kind = FfiItemKind.FILE, mimeType = "application/pdf")
            val fileModel = FileViewerModel()
            fileModel.load(fileVaultItem, cachedBlobBytes = null, cacheDir = baseDir)
            fileModel.fetchFileBlob(fileVaultItem, baseDir, { _, _ ->
                blobFetcherCalls += 1
                fail("E2EE file blob fetcher must not be called")
                ByteArray(0)
            })
            assertNotNull(fileModel.loadState.value.fetchError)
            assertEquals(0, thumbLoaderCalls)
            assertEquals(0, blobFetcherCalls)
        }
    }

    @Test
    fun shareBlobUploadCoordinatorEstablishesBlobGrantBeforeUploadingThumbnailInDeferredAndImmediatePaths() = runBlocking {
        val baseDir = tempFolder.newFolder("share-thumb-grant-ordering")
        val dbPath = File(baseDir, "typica.db").absolutePath
        val blobsDir = File(baseDir, "blobs").absolutePath

        val deferredBytes = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 1, 2, 3, 4, 5)
        val retryBytes = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 6, 7, 8, 9, 10)
        val immediateBytes = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 11, 12, 13, 14, 15)
        val thumbPayload = byteArrayOf(0x52, 0x49, 0x46, 0x46, 0x22, 0x33, 0x44)

        val stubGenerator = object : MediaThumbnailGenerator {
            override fun generateImageThumbnail(imageBytes: ByteArray, mimeType: String, maxDimensionPx: Int): GeneratedThumbnail {
                return GeneratedThumbnail(bytes = thumbPayload, mimeType = "image/webp")
            }

            override fun generateVideoPoster(videoFile: File, mimeType: String, maxDimensionPx: Int): GeneratedThumbnail? = null
        }

        LoopbackTestServer(requireBlobGrantForThumbnail = true).use { server ->
            TypicaRepository.open(dbPath, blobsDir).use { repo ->
                val folder = repo.createFolder("Scoped Work")
                val coordinator = ShareIngestionCoordinator(repo, baseDir, thumbnailGenerator = stubGenerator)
                val uploader = ShareBlobUploadCoordinator(coordinator)

                val deferredIngested = coordinator.ingest(
                    ShareIngestionPayload.Image(
                        bytes = deferredBytes,
                        filename = "deferred.png",
                        mimeType = "image/png",
                        caption = "Deferred sync path",
                    ),
                    folderId = folder.id,
                )
                val deferredSha = deferredIngested.stagedBlob!!.sha256
                assertNotNull(repo.getCachedBlob(deferredSha))
                assertTrue(repo.outboxPendingCount() > 0uL)

                val deferredResult = uploader.flushBlobsAndSyncRepository(
                    repository = repo,
                    endpointUrl = server.baseUrl,
                    bearerToken = "pat_folder_scoped",
                )
                assertEquals(1, deferredResult.uploadedBlobs)
                assertTrue(deferredResult.syncInvoked)
                assertTrue(coordinator.pendingStagedBlobs().isEmpty())
                assertEquals(0uL, repo.outboxPendingCount())
                assertEquals(1, server.requestCount("POST", "/v1/blobs/presign"))
                assertEquals(1, server.requestCount("PUT", "/v1/blobs/upload/$deferredSha"))
                assertEquals(1, server.requestCount("POST", "/v1/sync/push"))
                assertEquals(1, server.requestCount("PUT", "/v1/blobs/thumb/$deferredSha"))
                assertArrayEquals(deferredBytes, server.storedBlob(deferredSha))
                assertArrayEquals(thumbPayload, server.storedThumbnail(deferredSha))

                val uploadIdx = server.recordedRequests.indexOf("PUT /v1/blobs/upload/$deferredSha")
                val pushIdx = server.recordedRequests.indexOf("POST /v1/sync/push")
                val thumbIdx = server.recordedRequests.indexOf("PUT /v1/blobs/thumb/$deferredSha")
                assertTrue(uploadIdx >= 0)
                assertTrue(pushIdx > uploadIdx)
                assertTrue(thumbIdx > pushIdx)

                server.recordedRequests.clear()
                val retryIngested = coordinator.ingest(
                    ShareIngestionPayload.Image(
                        bytes = retryBytes,
                        filename = "retry.png",
                        mimeType = "image/png",
                        caption = "Retry after thumb failure",
                    ),
                    folderId = folder.id,
                )
                val retrySha = retryIngested.stagedBlob!!.sha256
                server.failNextThumbnailPuts(1)
                var retryThrew = false
                try {
                    uploader.flushBlobsAndSyncRepository(
                        repository = repo,
                        endpointUrl = server.baseUrl,
                        bearerToken = "pat_folder_scoped",
                    )
                } catch (_: Throwable) {
                    retryThrew = true
                }
                assertTrue(retryThrew)
                assertEquals(0uL, repo.outboxPendingCount())
                assertEquals(1, coordinator.pendingStagedBlobs().size)
                assertNull(server.storedThumbnail(retrySha))

                server.recordedRequests.clear()
                val recoveredResult = uploader.flushBlobsAndSyncRepository(
                    repository = repo,
                    endpointUrl = server.baseUrl,
                    bearerToken = "pat_folder_scoped",
                )
                assertEquals(1, recoveredResult.uploadedBlobs)
                assertTrue(coordinator.pendingStagedBlobs().isEmpty())
                assertArrayEquals(thumbPayload, server.storedThumbnail(retrySha))
                val retryPresignIdx = server.recordedRequests.indexOf("POST /v1/blobs/presign")
                val retryThumbIdx = server.recordedRequests.indexOf("PUT /v1/blobs/thumb/$retrySha")
                assertTrue(retryPresignIdx >= 0)
                assertTrue(retryThumbIdx > retryPresignIdx)

                server.recordedRequests.clear()
                val immediateIngested = coordinator.ingest(
                    ShareIngestionPayload.Image(
                        bytes = immediateBytes,
                        filename = "immediate.png",
                        mimeType = "image/png",
                        caption = "Immediate uploadPendingBlobs path",
                    ),
                    folderId = folder.id,
                )
                val immediateSha = immediateIngested.stagedBlob!!.sha256
                assertNotNull(repo.getCachedBlob(immediateSha))
                assertTrue(repo.outboxPendingCount() > 0uL)

                val uploadedCount = uploader.uploadPendingBlobs(
                    endpointUrl = server.baseUrl,
                    bearerToken = "pat_folder_scoped",
                )
                assertEquals(1, uploadedCount)
                assertTrue(coordinator.pendingStagedBlobs().isEmpty())
                assertArrayEquals(immediateBytes, server.storedBlob(immediateSha))
                assertArrayEquals(thumbPayload, server.storedThumbnail(immediateSha))

                val immediateUploadIdx = server.recordedRequests.indexOf("PUT /v1/blobs/upload/$immediateSha")
                val immediateCommitIdx = server.recordedRequests.indexOf("POST /v1/blobs/commit")
                val immediateThumbIdx = server.recordedRequests.indexOf("PUT /v1/blobs/thumb/$immediateSha")
                assertTrue(immediateUploadIdx >= 0)
                assertTrue(immediateCommitIdx > immediateUploadIdx)
                assertTrue(immediateThumbIdx > immediateCommitIdx)
            }
        }
    }
}

package io.damao.typica

import io.damao.typica.data.GraphSource
import io.damao.typica.data.JsonValue
import io.damao.typica.data.SearchMode
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import io.damao.typica.data.VaultIsolationException
import io.damao.typica.data.canSaveRemoteConfig
import io.damao.typica.data.validateConfigBaseRevisionInput
import io.damao.typica.data.ConfigBaseRevisionValidation
import io.damao.typica.state.AdaptiveLayoutMode
import io.damao.typica.state.CompactRoute
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.state.WindowGeometry
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.typica_ffi.FfiAiIndexStatus
import uniffi.typica_ffi.FfiEncryptionMode
import uniffi.typica_ffi.FfiException
import uniffi.typica_ffi.FfiItemKind
import uniffi.typica_ffi.FfiLinkType
import uniffi.typica_ffi.FfiRemoteSearchMode
import uniffi.typica_ffi.FfiWatchReport
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.InputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.URLDecoder
import java.nio.charset.StandardCharsets
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import kotlin.concurrent.thread

private class M13LoopbackMockServer : AutoCloseable {
    private val serverSocket = ServerSocket(0, 16, InetAddress.getLoopbackAddress())
    private val running = AtomicBoolean(true)

    val requests = CopyOnWriteArrayList<RecordedM13Request>()
    var searchResults: List<Map<String, Any?>> = emptyList()
    var searchDegraded: Boolean = false
    var searchModeOverride: String? = null
    var remoteGraphNodes: List<Map<String, Any?>> = emptyList()
    var remoteGraphEdges: List<Map<String, Any?>> = emptyList()
    val aiStatuses = ConcurrentHashMap<String, Map<String, Any?>>()
    val aiReindexResponses = ConcurrentHashMap<String, Map<String, Any?>>()
    val configs = ConcurrentHashMap<String, MutableMap<String, Any?>>()
    val prefixedConfigs = ConcurrentHashMap<String, ConcurrentHashMap<String, MutableMap<String, Any?>>>()
    val seededSyncItems = CopyOnWriteArrayList<Map<String, Any?>>()
    val seededSyncConfigs = CopyOnWriteArrayList<Map<String, Any?>>()
    private val syncSeq = AtomicInteger(0)
    var failAllWithStatus: Int? = null
    @Volatile
    var aiStatusRequestStarted: CountDownLatch? = null
    @Volatile
    var aiStatusGate: CountDownLatch? = null
    @Volatile
    var aiReindexRequestStarted: CountDownLatch? = null
    @Volatile
    var aiReindexGate: CountDownLatch? = null
    @Volatile
    var syncDeltaRequestStarted: CountDownLatch? = null
    @Volatile
    var syncDeltaGate: CountDownLatch? = null
    @Volatile
    var searchRequestStarted: CountDownLatch? = null
    @Volatile
    var searchGate: CountDownLatch? = null
    @Volatile
    var configGetRequestStarted: CountDownLatch? = null
    @Volatile
    var configGetGate: CountDownLatch? = null
    @Volatile
    var configPutRequestStarted: CountDownLatch? = null
    @Volatile
    var configPutGate: CountDownLatch? = null

    fun setConfig(key: String, value: Any?, revision: Long, updatedAt: Long = 1_700_000_000_000L + revision) {
        val entry = linkedMapOf<String, Any?>(
            "key" to key,
            "value" to value,
            "revision" to revision,
            "updated_at" to updatedAt,
        )
        configs[key] = entry
    }

    fun setConfigForPrefix(
        prefix: String,
        key: String,
        value: Any?,
        revision: Long,
        updatedAt: Long = 1_700_000_000_000L + revision,
    ) {
        val normalizedPrefix = prefix.trimEnd('/')
        val targetMap = if (normalizedPrefix.isEmpty()) {
            configs
        } else {
            prefixedConfigs.computeIfAbsent(normalizedPrefix) { ConcurrentHashMap() }
        }
        targetMap[key] = linkedMapOf(
            "key" to key,
            "value" to value,
            "revision" to revision,
            "updated_at" to updatedAt,
        )
    }

    fun seedSyncConfig(key: String, value: Any?, revision: Long, updatedAt: Long = 1_700_000_000_000L + revision) {
        val seq = syncSeq.incrementAndGet()
        setConfig(key, value, revision, updatedAt)
        seededSyncConfigs.add(
            linkedMapOf(
                "key" to key,
                "value" to value,
                "revision" to revision,
                "updated_at" to updatedAt,
                "seq" to seq,
            )
        )
    }

    fun seedSyncItem(
        id: String,
        title: String,
        contentInline: String?,
        folderId: String? = null,
        kind: String = "markdown",
        mimeType: String = "text/markdown",
    ) {
        val seq = syncSeq.incrementAndGet()
        val now = 1_700_000_000_000L + seq
        seededSyncItems.add(
            linkedMapOf(
                "id" to id,
                "folder_id" to folderId,
                "kind" to kind,
                "mime_type" to mimeType,
                "title" to title,
                "content_inline" to contentInline,
                "blob_sha256" to null,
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
    }

    data class RecordedM13Request(
        val method: String,
        val target: String,
        val body: String,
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

    private fun handleConnection(socket: Socket) {
        socket.use { sock ->
            val input = sock.getInputStream()
            val output = sock.getOutputStream()
            val parsed = readHttpRequest(input) ?: return
            val pathOnly = parsed.target.substringBefore('?')
            val bodyText = parsed.body.toString(StandardCharsets.UTF_8)
            requests.add(RecordedM13Request(parsed.method, parsed.target, bodyText))

            val forcedStatus = failAllWithStatus
            if (forcedStatus != null) {
                writeJson(output, forcedStatus, "{\"error\":\"Server unavailable\"}")
                return
            }

            when {
                parsed.method == "POST" && pathOnly == "/v1/search" -> {
                    searchRequestStarted?.countDown()
                    searchGate?.await(5, TimeUnit.SECONDS)
                    val reqObj = TypicaJsonCodec.parseObjectOrNull(bodyText) ?: emptyMap()
                    val query = TypicaJsonCodec.asString(reqObj["query"]).orEmpty()
                    val modeReq = TypicaJsonCodec.asString(reqObj["mode"]) ?: "hybrid"
                    val folderId = TypicaJsonCodec.asString(reqObj["folder_id"])
                    val kind = TypicaJsonCodec.asString(reqObj["kind"])
                    val limit = (TypicaJsonCodec.asLong(reqObj["limit"]) ?: 20L).toInt().coerceIn(1, 100)
                    val offset = (TypicaJsonCodec.asLong(reqObj["offset"]) ?: 0L).toInt().coerceAtLeast(0)

                    val filtered = searchResults.filter { hit ->
                        val hitFolder = hit["folder_id"] as? String
                        val hitKind = hit["kind"] as? String
                        (folderId == null || hitFolder == folderId) &&
                            (kind == null || hitKind == kind)
                    }
                    val paged = filtered.drop(offset).take(limit)
                    val modeUsed = searchModeOverride ?: when (modeReq) {
                        "keyword" -> "fts5_only"
                        "semantic" -> "semantic_only"
                        else -> "hybrid_rrf"
                    }
                    val payload = TypicaJsonCodec.encodeObject(
                        mapOf(
                            "query" to query,
                            "mode_requested" to modeReq,
                            "mode_used" to modeUsed,
                            "degraded" to searchDegraded,
                            "total" to filtered.size,
                            "limit" to limit,
                            "offset" to offset,
                            "results" to paged,
                        ),
                        pretty = false,
                    )
                    writeJson(output, 200, payload)
                }

                parsed.method == "GET" && pathOnly == "/v1/graph" -> {
                    val folderId = parsed.target.substringAfter("folder_id=", "")
                        .substringBefore('&')
                        .takeIf { parsed.target.contains("folder_id=") && it.isNotEmpty() }
                    val nodes = if (folderId == null) {
                        remoteGraphNodes
                    } else {
                        remoteGraphNodes.filter { it["folder_id"] == folderId }
                    }
                    val nodeIds = nodes.mapNotNull { it["id"] as? String }.toSet()
                    val edges = remoteGraphEdges.filter { edge ->
                        (edge["source"] as? String) in nodeIds && (edge["target"] as? String) in nodeIds
                    }
                    val payload = TypicaJsonCodec.encodeObject(
                        mapOf(
                            "nodes" to nodes,
                            "edges" to edges,
                        ),
                        pretty = false,
                    )
                    writeJson(output, 200, payload)
                }

                parsed.method == "GET" && pathOnly.startsWith("/v1/ai/reindex/") -> {
                    val itemId = pathOnly.removePrefix("/v1/ai/reindex/")
                    aiStatusRequestStarted?.countDown()
                    aiStatusGate?.await(5, TimeUnit.SECONDS)
                    val status = aiStatuses[itemId]
                    if (status == null) {
                        writeJson(output, 404, "{\"error\":\"Item not found\"}")
                    } else {
                        writeJson(output, 200, TypicaJsonCodec.encodeObject(status, pretty = false))
                    }
                }

                parsed.method == "POST" && pathOnly.startsWith("/v1/ai/reindex/") -> {
                    val itemId = pathOnly.removePrefix("/v1/ai/reindex/")
                    aiReindexRequestStarted?.countDown()
                    aiReindexGate?.await(5, TimeUnit.SECONDS)
                    val res = aiReindexResponses[itemId]
                    if (res == null) {
                        writeJson(output, 404, "{\"error\":\"Item not found\"}")
                    } else {
                        writeJson(output, 200, TypicaJsonCodec.encodeObject(res, pretty = false))
                    }
                }

                parsed.method == "GET" && pathOnly.contains("/v1/config/") -> {
                    val configIdx = pathOnly.indexOf("/v1/config/")
                    val prefix = pathOnly.substring(0, configIdx)
                    val targetMap = if (prefix.isEmpty()) {
                        configs
                    } else {
                        prefixedConfigs.computeIfAbsent(prefix) { ConcurrentHashMap() }
                    }
                    val rawKey = pathOnly.substring(configIdx + "/v1/config/".length)
                    val key = URLDecoder.decode(rawKey, StandardCharsets.UTF_8.name())
                    configGetRequestStarted?.countDown()
                    configGetGate?.await(5, TimeUnit.SECONDS)
                    val entry = targetMap[key]
                    if (entry == null) {
                        writeJson(output, 404, "{\"error\":\"Config entry not found\"}")
                    } else {
                        writeJson(output, 200, encodeConfigEntryJson(entry))
                    }
                }

                parsed.method == "PUT" && pathOnly.contains("/v1/config/") -> {
                    val configIdx = pathOnly.indexOf("/v1/config/")
                    val prefix = pathOnly.substring(0, configIdx)
                    val targetMap = if (prefix.isEmpty()) {
                        configs
                    } else {
                        prefixedConfigs.computeIfAbsent(prefix) { ConcurrentHashMap() }
                    }
                    val rawKey = pathOnly.substring(configIdx + "/v1/config/".length)
                    val key = URLDecoder.decode(rawKey, StandardCharsets.UTF_8.name())
                    configPutRequestStarted?.countDown()
                    configPutGate?.await(5, TimeUnit.SECONDS)
                    val reqObj = TypicaJsonCodec.parseObjectOrNull(bodyText)
                    if (reqObj == null || !reqObj.containsKey("value")) {
                        writeJson(output, 400, "{\"error\":\"Config value is required\"}")
                    } else {
                        val incomingValue = unwrapJsonValue(reqObj["value"])
                        val baseRev = TypicaJsonCodec.asLong(reqObj["base_revision"])
                        val existing = targetMap[key]
                        if (existing == null) {
                            if (baseRev != null) {
                                writeJson(output, 409, "{\"error\":\"Config entry not found for base_revision\"}")
                            } else {
                                val updatedAt = 1_700_000_000_001L
                                val created = linkedMapOf<String, Any?>(
                                    "key" to key,
                                    "value" to incomingValue,
                                    "revision" to 1L,
                                    "updated_at" to updatedAt,
                                )
                                targetMap[key] = created
                                writeJson(output, 200, encodeConfigEntryJson(created))
                            }
                        } else {
                            val currentRev = (existing["revision"] as Number).toLong()
                            if (baseRev != null && baseRev != currentRev) {
                                val conflictPayload = TypicaJsonCodec.encodeObject(
                                    mapOf(
                                        "error" to "Config revision conflict",
                                        "current_revision" to currentRev,
                                        "base_revision" to baseRev,
                                    ),
                                    pretty = false,
                                )
                                writeJson(output, 409, conflictPayload)
                            } else {
                                val nextRev = currentRev + 1L
                                val updatedAt = 1_700_000_000_000L + nextRev
                                val updated = linkedMapOf<String, Any?>(
                                    "key" to key,
                                    "value" to incomingValue,
                                    "revision" to nextRev,
                                    "updated_at" to updatedAt,
                                )
                                targetMap[key] = updated
                                writeJson(output, 200, encodeConfigEntryJson(updated))
                            }
                        }
                    }
                }

                parsed.method == "GET" && pathOnly == "/v1/sync/delta" -> {
                    syncDeltaRequestStarted?.countDown()
                    syncDeltaGate?.await(5, TimeUnit.SECONDS)
                    val sinceSeq = parsed.target.substringAfter("since_seq=", "0").substringBefore('&').toIntOrNull() ?: 0
                    val deltaItems = seededSyncItems.filter { (it["seq"] as Int) > sinceSeq }
                    val deltaConfigs = seededSyncConfigs.filter { (it["seq"] as Int) > sinceSeq }
                    val itemEntries = deltaItems.map { item ->
                        mapOf(
                            "seq" to item["seq"],
                            "entity_type" to "item",
                            "entity_id" to item["id"],
                            "op" to "upsert",
                            "created_at" to item["created_at"],
                        )
                    }
                    val configEntries = deltaConfigs.map { cfg ->
                        mapOf(
                            "seq" to cfg["seq"],
                            "entity_type" to "config",
                            "entity_id" to cfg["key"],
                            "op" to "upsert",
                            "created_at" to cfg["updated_at"],
                        )
                    }
                    val entries = (itemEntries + configEntries).sortedBy { (it["seq"] as Int) }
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
                    val entitiesConfigs = deltaConfigs.map { cfg ->
                        JsonValue.Object(
                            linkedMapOf(
                                "key" to JsonValue.Str(cfg["key"] as String),
                                "value" to TypicaJsonCodec.toJsonValue(cfg["value"]),
                                "revision" to JsonValue.Num(cfg["revision"].toString()),
                                "updated_at" to JsonValue.Num(cfg["updated_at"].toString()),
                            )
                        )
                    }
                    val json = TypicaJsonCodec.encodeObject(
                        mapOf(
                            "since_seq" to sinceSeq,
                            "latest_seq" to syncSeq.get(),
                            "has_more" to false,
                            "entries" to entries,
                            "entities" to mapOf(
                                "items" to entitiesItems,
                                "folders" to emptyList<Any>(),
                                "tags" to emptyList<Any>(),
                                "config" to entitiesConfigs,
                            ),
                        ),
                        pretty = false,
                    )
                    writeJson(output, 200, json)
                }

                parsed.method == "POST" && pathOnly == "/v1/sync/push" -> {
                    val pushObj = TypicaJsonCodec.parseObjectOrNull(bodyText)
                    val mutations = (pushObj?.get("mutations") as? JsonValue.Array)?.elements.orEmpty()
                    val results = mutations.mapIndexed { idx, entry ->
                        val m = (entry as? JsonValue.Object)?.entries
                        val cid = TypicaJsonCodec.asString(m?.get("client_mutation_id")) ?: "cid_$idx"
                        val entityType = TypicaJsonCodec.asString(m?.get("entity_type")) ?: "item"
                        val entityId = TypicaJsonCodec.asString(m?.get("entity_id")) ?: "id_$idx"
                        val op = TypicaJsonCodec.asString(m?.get("op")) ?: "upsert"
                        if (entityType == "config" && op == "upsert") {
                            val dataObj = (m?.get("data") as? JsonValue.Object)?.entries
                            val key = TypicaJsonCodec.asString(dataObj?.get("key")) ?: entityId
                            val baseRev = TypicaJsonCodec.asLong(m?.get("base_revision"))
                            val incomingValue = unwrapJsonValue(dataObj?.get("value"))
                            val existing = configs[key]
                            if (existing == null) {
                                if (baseRev != null) {
                                    mapOf(
                                        "client_mutation_id" to cid,
                                        "status" to "conflict",
                                        "replayed" to false,
                                        "entity_type" to entityType,
                                        "entity_id" to key,
                                        "op" to op,
                                        "base_revision" to baseRev,
                                        "current_revision" to 0L,
                                    )
                                } else {
                                    val seq = syncSeq.incrementAndGet()
                                    val created = linkedMapOf<String, Any?>(
                                        "key" to key,
                                        "value" to incomingValue,
                                        "revision" to 1L,
                                        "updated_at" to 1_700_000_000_001L,
                                    )
                                    configs[key] = created
                                    mapOf(
                                        "client_mutation_id" to cid,
                                        "status" to "applied",
                                        "replayed" to false,
                                        "entity_type" to entityType,
                                        "entity_id" to key,
                                        "op" to op,
                                        "revision" to 1L,
                                        "seq" to seq,
                                        "entry" to encodeConfigEntryObject(created),
                                    )
                                }
                            } else {
                                val currentRev = (existing["revision"] as Number).toLong()
                                if (baseRev == null || baseRev != currentRev) {
                                    val conflictResult = linkedMapOf<String, Any?>(
                                        "client_mutation_id" to cid,
                                        "status" to "conflict",
                                        "replayed" to false,
                                        "entity_type" to entityType,
                                        "entity_id" to key,
                                        "op" to op,
                                        "current_revision" to currentRev,
                                        "current_entry" to encodeConfigEntryObject(existing),
                                    )
                                    if (baseRev != null) {
                                        conflictResult["base_revision"] = baseRev
                                    }
                                    conflictResult
                                } else {
                                    val seq = syncSeq.incrementAndGet()
                                    val nextRev = currentRev + 1L
                                    val updated = linkedMapOf<String, Any?>(
                                        "key" to key,
                                        "value" to incomingValue,
                                        "revision" to nextRev,
                                        "updated_at" to (1_700_000_000_000L + nextRev),
                                    )
                                    configs[key] = updated
                                    mapOf(
                                        "client_mutation_id" to cid,
                                        "status" to "applied",
                                        "replayed" to false,
                                        "entity_type" to entityType,
                                        "entity_id" to key,
                                        "op" to op,
                                        "revision" to nextRev,
                                        "seq" to seq,
                                        "entry" to encodeConfigEntryObject(updated),
                                    )
                                }
                            }
                        } else {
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
                    }
                    val json = TypicaJsonCodec.encodeObject(
                        mapOf(
                            "results" to results,
                            "conflicts" to emptyList<Any>(),
                            "latest_seq" to syncSeq.get(),
                        ),
                        pretty = false,
                    )
                    writeJson(output, 200, json)
                }

                else -> writeJson(output, 404, "{\"error\":\"Not found\"}")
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
        var matched = 0
        while (true) {
            val b = input.read()
            if (b == -1) return null
            headerBuf.write(b)
            matched = when {
                matched == 0 && b == '\r'.code -> 1
                matched == 1 && b == '\n'.code -> 2
                matched == 2 && b == '\r'.code -> 3
                matched == 3 && b == '\n'.code -> 4
                b == '\r'.code -> 1
                else -> 0
            }
            if (matched == 4) break
        }
        val headerStr = headerBuf.toByteArray().toString(StandardCharsets.ISO_8859_1)
        val lines = headerStr.split("\r\n").filter { it.isNotEmpty() }
        if (lines.isEmpty()) return null
        val reqParts = lines.first().split(" ")
        if (reqParts.size < 2) return null
        val headers = linkedMapOf<String, String>()
        for (line in lines.drop(1)) {
            val idx = line.indexOf(':')
            if (idx > 0) {
                headers[line.substring(0, idx).trim().lowercase()] = line.substring(idx + 1).trim()
            }
        }
        val contentLength = headers["content-length"]?.toIntOrNull() ?: 0
        val body = ByteArray(contentLength)
        var read = 0
        while (read < contentLength) {
            val count = input.read(body, read, contentLength - read)
            if (count <= 0) break
            read += count
        }
        return ParsedHttpRequest(reqParts[0], reqParts[1], headers, body.copyOf(read))
    }

    private fun unwrapJsonValue(value: JsonValue?): Any? {
        return when (value) {
            null, JsonValue.Null -> null
            is JsonValue.Bool -> value.value
            is JsonValue.Str -> value.value
            is JsonValue.Num -> value.raw.toLongOrNull() ?: value.raw.toDoubleOrNull() ?: value.raw
            is JsonValue.Array -> value.elements.map { unwrapJsonValue(it) }
            is JsonValue.Object -> value.entries.mapValues { unwrapJsonValue(it.value) }
        }
    }

    private fun encodeConfigEntryObject(entry: Map<String, Any?>): JsonValue.Object {
        return JsonValue.Object(
            linkedMapOf(
                "key" to JsonValue.Str(entry["key"] as String),
                "value" to TypicaJsonCodec.toJsonValue(entry["value"]),
                "revision" to JsonValue.Num(entry["revision"].toString()),
                "updated_at" to JsonValue.Num(entry["updated_at"].toString()),
            )
        )
    }

    private fun encodeConfigEntryJson(entry: Map<String, Any?>): String {
        return TypicaJsonCodec.encode(encodeConfigEntryObject(entry), pretty = false)
    }

    private fun writeJson(output: OutputStream, status: Int, json: String) {
        val bytes = json.toByteArray(StandardCharsets.UTF_8)
        val statusText = when (status) {
            200 -> "OK"
            400 -> "Bad Request"
            401 -> "Unauthorized"
            403 -> "Forbidden"
            404 -> "Not Found"
            409 -> "Conflict"
            503 -> "Service Unavailable"
            else -> "Error"
        }
        val header = "HTTP/1.1 $status $statusText\r\n" +
            "Content-Type: application/json\r\n" +
            "Content-Length: ${bytes.size}\r\n" +
            "Connection: close\r\n\r\n"
        output.write(header.toByteArray(StandardCharsets.US_ASCII))
        output.write(bytes)
        output.flush()
    }

    override fun close() {
        running.set(false)
        runCatching { serverSocket.close() }
        runCatching { acceptThread.join(1_000L) }
    }
}

class HybridSearchGraphAndAiTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    private suspend fun awaitRemoteSearchIdle(state: TypicaWorkspaceState) {
        withTimeout(2_000L) {
            while (state.uiState.value.isSearchingRemote) {
                delay(10L)
            }
        }
    }

    @Test
    fun hybridAndSemanticSearchResultsArePreservedAcrossStorageRefreshes() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-search-refresh").absolutePath
        M13LoopbackMockServer().use { server ->
            TypicaRepository.openInMemory(blobsDir).use { repo ->
                val state = TypicaWorkspaceState(repo)
                state.bootstrapColdStart()

                val work = state.createFolder("Work")
                requireNotNull(work)

                val draftNote = state.createNote(
                    title = "Draft Scratchpad",
                    content = "ordinary local notes",
                    folderId = work.id,
                )
                val semanticNote = state.createNote(
                    title = "Embedding Architecture",
                    content = "latent conceptual retrieval without exact keyword",
                    folderId = work.id,
                )
                requireNotNull(draftNote)
                requireNotNull(semanticNote)

                server.searchResults = listOf(
                    mapOf(
                        "item_id" to semanticNote.item.id,
                        "title" to "Embedding Architecture",
                        "kind" to "markdown",
                        "mime_type" to "text/markdown",
                        "folder_id" to work.id,
                        "snippet" to "latent conceptual retrieval",
                        "score" to 0.91,
                        "fts_rank" to null,
                        "vector_rank" to 1,
                        "vector_score" to 0.91,
                        "tags" to emptyList<String>(),
                        "created_at" to 100L,
                        "updated_at" to 100L,
                    ),
                )

                state.configureSync(server.baseUrl, "pat_m13_refresh")
                state.selectSearchMode(SearchMode.SEMANTIC)
                val semanticRes = state.searchNow("quantum-vector-probe", SearchMode.SEMANTIC)
                assertNotNull(semanticRes)
                assertEquals("semantic_only", state.uiState.value.searchModeUsed)
                assertEquals(listOf(semanticNote.item.id), state.uiState.value.searchHits.map { it.itemId })
                assertTrue(state.uiState.value.remoteSearchHits.containsKey(semanticNote.item.id))
                assertEquals(1uL, state.uiState.value.searchTotal)

                state.selectItem(draftNote.item.id)
                state.updateEditorContent("ordinary local notes updated", 28, 28)
                val searchCountBeforeSave = server.requests.count { it.target == "/v1/search" }
                assertTrue(state.saveCurrentDraft())
                assertEquals(listOf(semanticNote.item.id), state.uiState.value.searchHits.map { it.itemId })
                assertEquals("semantic_only", state.uiState.value.searchModeUsed)
                assertTrue(state.uiState.value.remoteSearchHits.containsKey(semanticNote.item.id))
                assertEquals(1uL, state.uiState.value.searchTotal)
                awaitRemoteSearchIdle(state)
                assertTrue(server.requests.count { it.target == "/v1/search" } > searchCountBeforeSave)
                assertEquals(listOf(semanticNote.item.id), state.uiState.value.searchHits.map { it.itemId })
                assertEquals("semantic_only", state.uiState.value.searchModeUsed)

                val searchCountBeforePin = server.requests.count { it.target == "/v1/search" }
                state.togglePinSelectedItem()
                assertEquals(listOf(semanticNote.item.id), state.uiState.value.searchHits.map { it.itemId })
                assertEquals("semantic_only", state.uiState.value.searchModeUsed)
                awaitRemoteSearchIdle(state)
                assertTrue(server.requests.count { it.target == "/v1/search" } > searchCountBeforePin)
                assertEquals(listOf(semanticNote.item.id), state.uiState.value.searchHits.map { it.itemId })

                state.selectSearchMode(SearchMode.HYBRID)
                val hybridRes = state.searchNow("quantum-vector-probe", SearchMode.HYBRID)
                assertNotNull(hybridRes)
                assertEquals("hybrid_rrf", state.uiState.value.searchModeUsed)

                val searchCountBeforeSync = server.requests.count { it.target == "/v1/search" }
                val syncReport = state.triggerSyncBlocking()
                assertNotNull(syncReport)
                assertEquals(listOf(semanticNote.item.id), state.uiState.value.searchHits.map { it.itemId })
                assertEquals("hybrid_rrf", state.uiState.value.searchModeUsed)
                assertTrue(state.uiState.value.remoteSearchHits.containsKey(semanticNote.item.id))
                assertEquals(1uL, state.uiState.value.searchTotal)
                awaitRemoteSearchIdle(state)
                assertTrue(server.requests.count { it.target == "/v1/search" } > searchCountBeforeSync)
                val lastReq = server.requests.last { it.target == "/v1/search" }
                val lastReqJson = TypicaJsonCodec.parseObjectOrNull(lastReq.body)
                assertEquals("hybrid", TypicaJsonCodec.asString(lastReqJson?.get("mode")))
                assertEquals(listOf(semanticNote.item.id), state.uiState.value.searchHits.map { it.itemId })
            }
        }
    }

    @Test
    fun searchModeRoutingSupportsLocalHybridSemanticAndOfflineFallback() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-search").absolutePath
        M13LoopbackMockServer().use { server ->
            TypicaRepository.openInMemory(blobsDir).use { repo ->
                val state = TypicaWorkspaceState(repo)
                state.bootstrapColdStart()

                val work = state.createFolder("Work")
                val vaultFolder = state.createFolder("Vault", isVault = true)
                requireNotNull(work)
                requireNotNull(vaultFolder)

                state.setupVault("vault-secret-pass-1")

                val localNote = state.createNote(
                    title = "Local Architecture Spec",
                    content = "vectorize semantic hybrid search design",
                    folderId = work.id,
                    tagNames = listOf("arch"),
                )
                val vaultNote = state.createNote(
                    title = "Vault Search Secret",
                    content = "vectorize confidential needle",
                    folderId = vaultFolder.id,
                )
                requireNotNull(localNote)
                requireNotNull(vaultNote)

                server.searchResults = listOf(
                    mapOf(
                        "item_id" to localNote.item.id,
                        "title" to "Local Architecture Spec",
                        "kind" to "markdown",
                        "mime_type" to "text/markdown",
                        "folder_id" to work.id,
                        "snippet" to "vectorize semantic hybrid search design",
                        "score" to 0.94,
                        "fts_rank" to 1,
                        "vector_rank" to 2,
                        "vector_score" to 0.89,
                        "tags" to listOf("arch"),
                        "created_at" to 100L,
                        "updated_at" to 100L,
                    ),
                    mapOf(
                        "item_id" to vaultNote.item.id,
                        "title" to "[Encrypted]",
                        "kind" to "markdown",
                        "mime_type" to "text/markdown",
                        "folder_id" to vaultFolder.id,
                        "snippet" to "",
                        "score" to 0.5,
                        "fts_rank" to null,
                        "vector_rank" to null,
                        "vector_score" to null,
                        "tags" to emptyList<String>(),
                        "created_at" to 101L,
                        "updated_at" to 101L,
                    ),
                )

                state.updateSearchQuery("vectorize")
                assertEquals(SearchMode.LOCAL, state.uiState.value.searchMode)
                assertEquals(2, state.uiState.value.searchHits.size)
                assertFalse(state.uiState.value.searchFellBackToLocal)
                assertEquals(0, server.requests.count { it.target == "/v1/search" })

                state.selectSearchMode(SearchMode.HYBRID)
                val offlineResult = state.searchNow()
                assertNotNull(offlineResult)
                assertTrue(state.uiState.value.searchFellBackToLocal)
                assertTrue(state.uiState.value.searchDegraded)
                assertEquals(2, state.uiState.value.searchHits.size)

                state.configureSync(server.baseUrl, "pat_m13_test")
                val hybridRes = state.searchNow()
                assertNotNull(hybridRes)
                assertEquals("hybrid_rrf", state.uiState.value.searchModeUsed)
                assertFalse(state.uiState.value.searchFellBackToLocal)
                assertEquals(listOf(localNote.item.id), state.uiState.value.searchHits.map { it.itemId })
                assertFalse(state.uiState.value.searchHits.any { it.itemId == vaultNote.item.id })
                val remoteMeta = state.uiState.value.remoteSearchHits[localNote.item.id]
                assertNotNull(remoteMeta)
                assertEquals(1u, remoteMeta?.ftsRank)
                assertEquals(2u, remoteMeta?.vectorRank)
                assertEquals(0.89, remoteMeta?.vectorScore ?: 0.0, 0.001)

                state.selectSearchMode(SearchMode.SEMANTIC)
                val semanticRes = state.searchNow()
                assertNotNull(semanticRes)
                assertEquals("semantic_only", state.uiState.value.searchModeUsed)
                val lastSearchReq = server.requests.last { it.target == "/v1/search" }
                val reqJson = TypicaJsonCodec.parseObjectOrNull(lastSearchReq.body)
                assertEquals("semantic", TypicaJsonCodec.asString(reqJson?.get("mode")))

                val reqCountBeforeVaultFolder = server.requests.size
                state.selectFolder(vaultFolder.id)
                val vaultFolderFallback = state.searchNow()
                assertNotNull(vaultFolderFallback)
                assertEquals(reqCountBeforeVaultFolder, server.requests.size)
                assertTrue(state.uiState.value.searchFellBackToLocal)
                assertEquals(listOf(vaultNote.item.id), state.uiState.value.searchHits.map { it.itemId })

                state.selectFolder(null)
                server.failAllWithStatus = 503
                val errorFallback = state.searchNow()
                assertNotNull(errorFallback)
                assertTrue(state.uiState.value.searchFellBackToLocal)
                assertEquals("local_fts5_fallback", state.uiState.value.searchModeUsed)
                assertEquals(2, state.uiState.value.searchHits.size)
            }
        }
    }

    @Test
    fun knowledgeGraphFilteringOfflineFallbackAndVaultIsolationWork() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-graph").absolutePath
        M13LoopbackMockServer().use { server ->
            TypicaRepository.openInMemory(blobsDir).use { repo ->
                val state = TypicaWorkspaceState(repo)
                state.bootstrapColdStart()
                state.updateWindowGeometry(WindowGeometry(widthDp = 412, heightDp = 915))
                state.setupVault("vault-graph-pass")

                val work = state.createFolder("Work")
                val personal = state.createFolder("Personal")
                val vaultRoot = state.createFolder("VaultRoot", isVault = true)
                requireNotNull(work)
                requireNotNull(personal)
                requireNotNull(vaultRoot)
                val vaultChild = state.createFolder("VaultChild", parentId = vaultRoot.id, isVault = false)
                requireNotNull(vaultChild)

                val target = repo.createItem(
                    id = "g-target",
                    title = "Target Spec",
                    content = "Target body",
                    kind = FfiItemKind.MARKDOWN,
                    folderId = work.id,
                )
                val jsonNode = repo.createItem(
                    id = "g-json",
                    title = "Schema Payload",
                    content = "{\"graph\":true}",
                    kind = FfiItemKind.JSON,
                    folderId = personal.id,
                )
                val source = repo.createItem(
                    id = "g-source",
                    title = "Source Guide",
                    content = "Links to [[g-target]] and ![[g-json]]",
                    kind = FfiItemKind.MARKDOWN,
                    folderId = work.id,
                )
                val vaultItem = repo.createItem(
                    id = "g-vault",
                    title = "Vault Graph Secret",
                    content = "Hidden vault item",
                    kind = FfiItemKind.MARKDOWN,
                    folderId = vaultChild.id,
                )
                assertEquals(FfiEncryptionMode.E2EE_V1, vaultItem.item.encryptionMode)

                state.openGraphView()
                assertTrue(state.uiState.value.isGraphVisible)
                assertEquals(CompactRoute.GRAPH, state.uiState.value.compactRoute)

                val defaultIds = state.uiState.value.graphSnapshot.nodes.map { it.id }.toSet()
                assertEquals(setOf(target.item.id, source.item.id, jsonNode.item.id), defaultIds)
                assertFalse(defaultIds.contains(vaultItem.item.id))
                assertEquals(2, state.uiState.value.graphSnapshot.edges.size)

                state.setGraphIncludeVault(true)
                val withVaultIds = state.uiState.value.graphSnapshot.nodes.map { it.id }.toSet()
                assertTrue(withVaultIds.contains(vaultItem.item.id))
                val decryptedVaultNode = state.uiState.value.graphSnapshot.nodes.first { it.id == vaultItem.item.id }
                assertEquals("Vault Graph Secret", decryptedVaultNode.title)
                assertTrue(decryptedVaultNode.fromVault)

                state.lockVault()
                assertFalse(state.uiState.value.graphIncludeVault)
                assertFalse(state.uiState.value.graphSnapshot.nodes.any { it.id == vaultItem.item.id })

                state.unlockVault("vault-graph-pass")
                state.setGraphKindFilter(FfiItemKind.MARKDOWN)
                assertEquals(
                    setOf(target.item.id, source.item.id),
                    state.uiState.value.graphSnapshot.nodes.map { it.id }.toSet(),
                )
                assertEquals(1, state.uiState.value.graphSnapshot.edges.size)
                assertEquals(FfiLinkType.REFERENCE, state.uiState.value.graphSnapshot.edges.first().linkType)

                state.updateGraphQuery("Target")
                assertEquals(listOf(target.item.id), state.uiState.value.graphSnapshot.nodes.map { it.id })
                assertTrue(state.uiState.value.graphSnapshot.edges.isEmpty())

                state.updateGraphQuery("")
                state.setGraphKindFilter(null)
                state.setGraphFolderFilter(work.id)
                assertEquals(
                    setOf(target.item.id, source.item.id),
                    state.uiState.value.graphSnapshot.nodes.map { it.id }.toSet(),
                )
                assertEquals(1, state.uiState.value.graphSnapshot.edges.size)

                server.remoteGraphNodes = listOf(
                    mapOf(
                        "id" to target.item.id,
                        "title" to "Target Spec",
                        "kind" to "markdown",
                        "folder_id" to work.id,
                        "pinned" to false,
                        "updated_at" to 100L,
                    ),
                    mapOf(
                        "id" to "g-remote-only",
                        "title" to "Remote Graph Node",
                        "kind" to "markdown",
                        "folder_id" to work.id,
                        "pinned" to false,
                        "updated_at" to 101L,
                    ),
                    mapOf(
                        "id" to vaultItem.item.id,
                        "title" to "[Encrypted]",
                        "kind" to "markdown",
                        "folder_id" to vaultChild.id,
                        "pinned" to false,
                        "updated_at" to 102L,
                        "from_vault" to true,
                    ),
                )
                server.remoteGraphEdges = listOf(
                    mapOf(
                        "source" to "g-remote-only",
                        "target" to target.item.id,
                        "link_type" to "reference",
                        "context_snippet" to "[[g-target]]",
                    ),
                    mapOf(
                        "source" to vaultItem.item.id,
                        "target" to target.item.id,
                        "link_type" to "reference",
                        "context_snippet" to null,
                    ),
                )

                state.setGraphFolderFilter(null)
                state.setGraphSource(GraphSource.REMOTE)
                state.refreshGraphNow()
                assertTrue(state.uiState.value.graphFellBackToLocal)
                assertFalse(state.uiState.value.graphIncludeVault)

                state.configureSync(server.baseUrl, "pat_graph_test")
                state.refreshGraphNow()
                assertFalse(state.uiState.value.graphFellBackToLocal)
                assertEquals(
                    setOf(target.item.id, "g-remote-only"),
                    state.uiState.value.graphSnapshot.nodes.map { it.id }.toSet(),
                )
                assertEquals(1, state.uiState.value.graphSnapshot.edges.size)
                assertEquals("g-remote-only", state.uiState.value.graphSnapshot.edges.first().source)

                val beforeVaultFolderRemote = server.requests.size
                state.setGraphFolderFilter(vaultChild.id)
                state.refreshGraphNow()
                assertEquals(beforeVaultFolderRemote, server.requests.size)
                assertTrue(state.uiState.value.graphFellBackToLocal)
                assertTrue(state.uiState.value.graphSnapshot.nodes.isEmpty())

                state.setGraphSource(GraphSource.LOCAL)
                state.setGraphFolderFilter(null)
                state.selectGraphNode(target.item.id)
                assertEquals(target.item.id, state.uiState.value.selectedGraphNodeId)
                state.openGraphNodeInEditor(target.item.id)
                assertFalse(state.uiState.value.isGraphVisible)
                assertEquals(target.item.id, state.uiState.value.selectedItemId)
                assertEquals(CompactRoute.EDITOR, state.uiState.value.compactRoute)

                state.openGraphView()
                state.setGraphSource(GraphSource.REMOTE)
                state.refreshGraphNow()
                state.clearSyncConfiguration()
                val offlineRemoteOpen = state.openGraphNodeInEditorNow("g-remote-only")
                assertFalse(offlineRemoteOpen)
                assertTrue(state.uiState.value.isGraphVisible)
                assertEquals(target.item.id, state.uiState.value.selectedItemId)
                assertNotNull(state.uiState.value.graphError)

                state.configureSync(server.baseUrl, "pat_graph_test")
                server.seedSyncItem(
                    id = "g-remote-only",
                    title = "Remote Graph Node",
                    contentInline = "Synced remote body [[g-target]]",
                    folderId = work.id,
                )
                val syncedRemoteOpen = state.openGraphNodeInEditorNow("g-remote-only")
                assertTrue(syncedRemoteOpen)
                assertFalse(state.uiState.value.isGraphVisible)
                assertNull(state.uiState.value.graphError)
                assertEquals("g-remote-only", state.uiState.value.selectedItemId)
                assertEquals("Remote Graph Node", state.uiState.value.editorDraft.title)
                assertEquals("Synced remote body [[g-target]]", state.uiState.value.editorDraft.content)
                assertEquals(CompactRoute.EDITOR, state.uiState.value.compactRoute)
            }
        }
    }

    @Test
    fun aiIndexStatusAndReindexRespectOfflineFallbackAndStrictVaultIsolation() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-ai").absolutePath
        M13LoopbackMockServer().use { server ->
            TypicaRepository.openInMemory(blobsDir).use { repo ->
                val state = TypicaWorkspaceState(repo)
                state.bootstrapColdStart()
                state.setupVault("vault-ai-pass")

                val work = state.createFolder("Work")
                val vaultFolder = state.createFolder("Vault", isVault = true)
                requireNotNull(work)
                requireNotNull(vaultFolder)
                val vaultNested = state.createFolder("Nested", parentId = vaultFolder.id, isVault = false)
                requireNotNull(vaultNested)

                val standardNote = state.createNote(
                    title = "Standard AI Note",
                    content = "Multimodal summary target",
                    folderId = work.id,
                )
                val vaultNote = state.createNote(
                    title = "Vault Private Note",
                    content = "Zero cloud exposure",
                    folderId = vaultNested.id,
                )
                requireNotNull(standardNote)
                requireNotNull(vaultNote)

                server.aiStatuses[standardNote.item.id] = mapOf(
                    "item_id" to standardNote.item.id,
                    "ai_index_status" to "indexed",
                    "ai_enabled" to true,
                    "policy_reason" to null,
                    "revision" to 1,
                    "updated_at" to 200L,
                )
                server.aiReindexResponses[standardNote.item.id] = mapOf(
                    "item_id" to standardNote.item.id,
                    "queued" to true,
                    "ai_index_status" to "pending",
                    "reason" to "queued_for_multimodal_pipeline",
                )

                state.selectItem(standardNote.item.id)
                val offlineStatus = state.refreshAiIndexStatusNow()
                assertNotNull(offlineStatus)
                assertTrue(offlineStatus!!.offlineFallback)
                assertTrue(state.uiState.value.aiStatusOfflineFallback)
                assertNull(state.uiState.value.aiIndexStatus)

                val offlineReindex = state.triggerAiReindexNow()
                assertNotNull(offlineReindex)
                assertTrue(offlineReindex!!.offlineFallback)
                assertNull(offlineReindex.result)

                state.configureSync(server.baseUrl, "pat_ai_test")
                val statusResult = state.refreshAiIndexStatusNow()
                assertNotNull(statusResult)
                assertFalse(statusResult!!.offlineFallback)
                assertFalse(statusResult.excludedByVault)
                assertEquals(FfiAiIndexStatus.INDEXED, state.uiState.value.aiIndexStatus?.aiIndexStatus)
                assertEquals(true, state.uiState.value.aiIndexStatus?.aiEnabled)

                val reindexResult = state.triggerAiReindexNow()
                assertNotNull(reindexResult)
                assertTrue(reindexResult!!.result?.queued == true)
                assertEquals(FfiAiIndexStatus.PENDING, state.uiState.value.aiIndexStatus?.aiIndexStatus)
                assertEquals(FfiAiIndexStatus.PENDING, state.uiState.value.lastAiReindexResult?.aiIndexStatus)

                val requestsBeforeVault = server.requests.size
                state.selectItem(vaultNote.item.id)
                val vaultStatus = state.refreshAiIndexStatusNow()
                assertNotNull(vaultStatus)
                assertTrue(vaultStatus!!.excludedByVault)
                assertTrue(state.uiState.value.aiExcludedByVault)
                assertNull(state.uiState.value.aiIndexStatus)

                val vaultReindex = state.triggerAiReindexNow()
                assertNotNull(vaultReindex)
                assertTrue(vaultReindex!!.excludedByVault)
                assertNull(vaultReindex.result)
                assertEquals(requestsBeforeVault, server.requests.size)
                assertFalse(server.requests.any { it.target.contains(vaultNote.item.id) })

                try {
                    repo.remoteSearch(
                        query = "secret",
                        mode = FfiRemoteSearchMode.HYBRID,
                        folderId = vaultNested.id,
                    )
                    fail("Expected VaultIsolationException for vault folder remoteSearch")
                } catch (_: VaultIsolationException) {
                }

                try {
                    repo.fetchRemoteGraph(folderId = vaultNested.id)
                    fail("Expected VaultIsolationException for vault folder fetchRemoteGraph")
                } catch (_: VaultIsolationException) {
                }
            }
        }
    }

    @Test
    fun remoteSearchHitSelectionResolvesRemoteItemGuardsStaleAndFailedPulls() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-remote-search-open").absolutePath
        M13LoopbackMockServer().use { server ->
            TypicaRepository.openInMemory(blobsDir).use { repo ->
                val state = TypicaWorkspaceState(repo)
                state.bootstrapColdStart()
                state.updateWindowGeometry(WindowGeometry(widthDp = 412, heightDp = 915))

                val work = state.createFolder("Work")
                requireNotNull(work)
                val localNote = state.createNote(
                    title = "Local Anchor",
                    content = "local baseline note",
                    folderId = work.id,
                )
                requireNotNull(localNote)
                state.selectItem(localNote.item.id)

                server.searchResults = listOf(
                    mapOf(
                        "item_id" to "s-remote-only",
                        "title" to "Remote Search Hit",
                        "kind" to "markdown",
                        "mime_type" to "text/markdown",
                        "folder_id" to work.id,
                        "snippet" to "remote semantic match",
                        "score" to 0.95,
                        "fts_rank" to null,
                        "vector_rank" to 1,
                        "vector_score" to 0.95,
                        "tags" to emptyList<String>(),
                        "created_at" to 200L,
                        "updated_at" to 200L,
                    ),
                    mapOf(
                        "item_id" to "s-remote-missing",
                        "title" to "Missing Remote Hit",
                        "kind" to "markdown",
                        "mime_type" to "text/markdown",
                        "folder_id" to work.id,
                        "snippet" to "not seeded in sync",
                        "score" to 0.70,
                        "fts_rank" to null,
                        "vector_rank" to 2,
                        "vector_score" to 0.70,
                        "tags" to emptyList<String>(),
                        "created_at" to 201L,
                        "updated_at" to 201L,
                    ),
                )

                state.configureSync(server.baseUrl, "pat_remote_search_open")
                state.selectSearchMode(SearchMode.SEMANTIC)
                val searchRes = state.searchNow("remote semantic match", SearchMode.SEMANTIC)
                assertNotNull(searchRes)
                assertEquals(
                    listOf("s-remote-only", "s-remote-missing"),
                    state.uiState.value.searchHits.map { it.itemId },
                )

                state.clearSyncConfiguration()
                val offlineOpen = state.selectItemNow("s-remote-only")
                assertFalse(offlineOpen)
                assertFalse(state.uiState.value.isOpeningRemoteItem)
                assertEquals(localNote.item.id, state.uiState.value.selectedItemId)
                assertEquals("Local Anchor", state.uiState.value.editorDraft.title)
                assertNotNull(state.uiState.value.lastError)

                state.configureSync(server.baseUrl, "pat_remote_search_open")
                server.failAllWithStatus = 503
                val failedPullOpen = state.selectItemNow("s-remote-only")
                assertFalse(failedPullOpen)
                assertFalse(state.uiState.value.isOpeningRemoteItem)
                assertEquals(localNote.item.id, state.uiState.value.selectedItemId)
                assertNotNull(state.uiState.value.lastError)

                server.failAllWithStatus = null
                val missingAfterSyncOpen = state.selectItemNow("s-remote-missing")
                assertFalse(missingAfterSyncOpen)
                assertFalse(state.uiState.value.isOpeningRemoteItem)
                assertEquals(localNote.item.id, state.uiState.value.selectedItemId)
                assertTrue(state.uiState.value.lastError?.contains("s-remote-missing") == true)

                server.seedSyncItem(
                    id = "s-remote-stale",
                    title = "Stale Remote Item",
                    contentInline = "stale pull should be ignored",
                    folderId = work.id,
                )
                val deltaStarted = CountDownLatch(1)
                val deltaGate = CountDownLatch(1)
                server.syncDeltaRequestStarted = deltaStarted
                server.syncDeltaGate = deltaGate
                try {
                    state.selectItem("s-remote-stale")
                    assertTrue(deltaStarted.await(2, TimeUnit.SECONDS))
                    assertTrue(state.uiState.value.isOpeningRemoteItem)

                    state.selectItem(localNote.item.id)
                    assertEquals(localNote.item.id, state.uiState.value.selectedItemId)
                    assertFalse(state.uiState.value.isOpeningRemoteItem)
                } finally {
                    deltaGate.countDown()
                    server.syncDeltaRequestStarted = null
                    server.syncDeltaGate = null
                }
                delay(100L)
                assertEquals(localNote.item.id, state.uiState.value.selectedItemId)
                assertEquals("Local Anchor", state.uiState.value.editorDraft.title)
                assertFalse(state.uiState.value.isOpeningRemoteItem)
                assertNull(state.uiState.value.lastError)

                server.seedSyncItem(
                    id = "s-remote-only",
                    title = "Remote Search Hit",
                    contentInline = "Synced remote search content",
                    folderId = work.id,
                )
                val syncedOpen = state.selectItemNow("s-remote-only")
                assertTrue(syncedOpen)
                assertFalse(state.uiState.value.isOpeningRemoteItem)
                assertNull(state.uiState.value.lastError)
                assertEquals("s-remote-only", state.uiState.value.selectedItemId)
                assertEquals("Remote Search Hit", state.uiState.value.editorDraft.title)
                assertEquals("Synced remote search content", state.uiState.value.editorDraft.content)
                assertEquals(CompactRoute.EDITOR, state.uiState.value.compactRoute)
            }
        }
    }

    @Test
    fun reopeningInspectorDuringActiveAiReindexIsolatesStatusAndReindexState() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-ai-isolation").absolutePath
        M13LoopbackMockServer().use { server ->
            TypicaRepository.openInMemory(blobsDir).use { repo ->
                val state = TypicaWorkspaceState(repo)
                state.bootstrapColdStart()

                val work = state.createFolder("Work")
                requireNotNull(work)
                val note = state.createNote(
                    title = "AI Isolation Note",
                    content = "Concurrent status vs reindex",
                    folderId = work.id,
                )
                requireNotNull(note)

                server.aiStatuses[note.item.id] = mapOf(
                    "item_id" to note.item.id,
                    "ai_index_status" to "indexed",
                    "ai_enabled" to true,
                    "policy_reason" to null,
                    "revision" to 1,
                    "updated_at" to 200L,
                )
                server.aiReindexResponses[note.item.id] = mapOf(
                    "item_id" to note.item.id,
                    "queued" to true,
                    "ai_index_status" to "pending",
                    "reason" to "queued_for_multimodal_pipeline",
                )

                state.configureSync(server.baseUrl, "pat_ai_isolation")
                state.selectItem(note.item.id)
                state.toggleInspector()
                withTimeout(2_000L) {
                    while (state.uiState.value.isAiStatusLoading) {
                        delay(10L)
                    }
                }
                assertEquals(FfiAiIndexStatus.INDEXED, state.uiState.value.aiIndexStatus?.aiIndexStatus)

                val reindexStarted = CountDownLatch(1)
                val reindexGate = CountDownLatch(1)
                server.aiReindexRequestStarted = reindexStarted
                server.aiReindexGate = reindexGate
                try {
                    state.triggerAiReindex()
                    assertTrue(reindexStarted.await(2, TimeUnit.SECONDS))
                    assertTrue(state.uiState.value.isAiReindexing)

                    state.toggleInspector()
                    assertFalse(state.uiState.value.isInspectorVisible)
                    state.toggleInspector()
                    assertTrue(state.uiState.value.isInspectorVisible)

                    withTimeout(2_000L) {
                        while (state.uiState.value.isAiStatusLoading) {
                            delay(10L)
                        }
                    }
                    assertTrue(state.uiState.value.isAiReindexing)
                } finally {
                    reindexGate.countDown()
                    server.aiReindexRequestStarted = null
                    server.aiReindexGate = null
                }

                withTimeout(2_000L) {
                    while (state.uiState.value.isAiReindexing) {
                        delay(10L)
                    }
                }
                assertFalse(state.uiState.value.isAiStatusLoading)
                assertFalse(state.uiState.value.isAiReindexing)
                assertEquals(true, state.uiState.value.lastAiReindexResult?.queued)
                assertEquals(FfiAiIndexStatus.PENDING, state.uiState.value.aiIndexStatus?.aiIndexStatus)

                val staleStatusStarted = CountDownLatch(1)
                val staleStatusGate = CountDownLatch(1)
                server.aiStatusRequestStarted = staleStatusStarted
                server.aiStatusGate = staleStatusGate
                try {
                    state.refreshAiIndexStatus()
                    assertTrue(staleStatusStarted.await(2, TimeUnit.SECONDS))
                    assertTrue(state.uiState.value.isAiStatusLoading)

                    val reindexRes = state.triggerAiReindexNow()
                    assertNotNull(reindexRes)
                    assertEquals(FfiAiIndexStatus.PENDING, state.uiState.value.aiIndexStatus?.aiIndexStatus)
                    assertFalse(state.uiState.value.isAiStatusLoading)
                    assertFalse(state.uiState.value.isAiReindexing)
                } finally {
                    staleStatusGate.countDown()
                    server.aiStatusRequestStarted = null
                    server.aiStatusGate = null
                }
                delay(100L)
                assertEquals(FfiAiIndexStatus.PENDING, state.uiState.value.aiIndexStatus?.aiIndexStatus)
                assertFalse(state.uiState.value.isAiStatusLoading)
                assertFalse(state.uiState.value.isAiReindexing)

                val overlapReindexStarted = CountDownLatch(1)
                val overlapReindexGate = CountDownLatch(1)
                val overlapStatusStarted = CountDownLatch(1)
                val overlapStatusGate = CountDownLatch(1)
                server.aiReindexRequestStarted = overlapReindexStarted
                server.aiReindexGate = overlapReindexGate
                try {
                    state.triggerAiReindex()
                    assertTrue(overlapReindexStarted.await(2, TimeUnit.SECONDS))
                    assertTrue(state.uiState.value.isAiReindexing)

                    server.aiStatusRequestStarted = overlapStatusStarted
                    server.aiStatusGate = overlapStatusGate
                    state.toggleInspector()
                    state.toggleInspector()
                    assertTrue(overlapStatusStarted.await(2, TimeUnit.SECONDS))
                    assertTrue(state.uiState.value.isAiStatusLoading)
                    assertTrue(state.uiState.value.isAiReindexing)

                    overlapReindexGate.countDown()
                    withTimeout(2_000L) {
                        while (state.uiState.value.isAiReindexing) {
                            delay(10L)
                        }
                    }
                    assertFalse(state.uiState.value.isAiStatusLoading)
                    assertEquals(FfiAiIndexStatus.PENDING, state.uiState.value.aiIndexStatus?.aiIndexStatus)
                } finally {
                    overlapReindexGate.countDown()
                    overlapStatusGate.countDown()
                    server.aiReindexRequestStarted = null
                    server.aiReindexGate = null
                    server.aiStatusRequestStarted = null
                    server.aiStatusGate = null
                }
                delay(100L)
                assertEquals(FfiAiIndexStatus.PENDING, state.uiState.value.aiIndexStatus?.aiIndexStatus)
                assertFalse(state.uiState.value.isAiStatusLoading)
                assertFalse(state.uiState.value.isAiReindexing)
            }
        }
    }

    @Test
    fun missingRemoteHitErrorPersistsAcrossStorageRefreshSearchCompletion() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-missing-remote-error").absolutePath
        M13LoopbackMockServer().use { server ->
            TypicaRepository.openInMemory(blobsDir).use { repo ->
                val state = TypicaWorkspaceState(repo)
                state.bootstrapColdStart()

                val work = state.createFolder("Work")
                requireNotNull(work)
                val localNote = state.createNote(
                    title = "Local Anchor",
                    content = "local baseline note",
                    folderId = work.id,
                )
                requireNotNull(localNote)
                state.selectItem(localNote.item.id)

                server.searchResults = listOf(
                    mapOf(
                        "item_id" to "s-remote-missing",
                        "title" to "Missing Remote Hit",
                        "kind" to "markdown",
                        "mime_type" to "text/markdown",
                        "folder_id" to work.id,
                        "snippet" to "remote semantic match",
                        "score" to 0.91,
                        "fts_rank" to null,
                        "vector_rank" to 1,
                        "vector_score" to 0.91,
                        "tags" to emptyList<String>(),
                        "created_at" to 201L,
                        "updated_at" to 201L,
                    ),
                )

                state.configureSync(server.baseUrl, "pat_missing_remote_error")
                state.selectSearchMode(SearchMode.SEMANTIC)
                val initialSearch = state.searchNow("remote semantic match", SearchMode.SEMANTIC)
                assertNotNull(initialSearch)
                assertNull(state.uiState.value.lastError)

                val refreshSearchStarted = CountDownLatch(1)
                val refreshSearchGate = CountDownLatch(1)
                server.searchRequestStarted = refreshSearchStarted
                server.searchGate = refreshSearchGate
                try {
                    val missingOpen = state.selectItemNow("s-remote-missing")
                    assertFalse(missingOpen)
                    assertFalse(state.uiState.value.isOpeningRemoteItem)
                    assertEquals(localNote.item.id, state.uiState.value.selectedItemId)
                    assertTrue(state.uiState.value.lastError?.contains("s-remote-missing") == true)
                    assertTrue(refreshSearchStarted.await(2, TimeUnit.SECONDS))
                    assertTrue(state.uiState.value.isSearchingRemote)
                } finally {
                    refreshSearchGate.countDown()
                    server.searchRequestStarted = null
                    server.searchGate = null
                }

                awaitRemoteSearchIdle(state)
                assertEquals(localNote.item.id, state.uiState.value.selectedItemId)
                assertTrue(state.uiState.value.lastError?.contains("s-remote-missing") == true)

                state.updateSearchQuery("remote semantic")
                awaitRemoteSearchIdle(state)
                assertNull(state.uiState.value.lastError)

                val userSearchStarted = CountDownLatch(1)
                val userSearchGate = CountDownLatch(1)
                server.searchRequestStarted = userSearchStarted
                server.searchGate = userSearchGate
                try {
                    state.updateSearchQuery("remote semantic match")
                    assertTrue(userSearchStarted.await(2, TimeUnit.SECONDS))
                    assertTrue(state.uiState.value.isSearchingRemote)

                    state.clearSyncConfiguration()
                    state.selectItem("s-remote-missing")
                    assertTrue(
                        state.uiState.value.lastError?.contains("Connect sync to download it before opening.") == true
                    )
                } finally {
                    userSearchGate.countDown()
                    server.searchRequestStarted = null
                    server.searchGate = null
                }

                awaitRemoteSearchIdle(state)
                assertTrue(
                    state.uiState.value.lastError?.contains("Connect sync to download it before opening.") == true
                )
            }
        }
    }

    @Test
    fun concurrentEditorEditsDuringRemotePullAndSaveArePreserved() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-concurrent-draft-save").absolutePath
        M13LoopbackMockServer().use { server ->
            TypicaRepository.openInMemory(blobsDir).use { repo ->
                val state = TypicaWorkspaceState(repo)
                state.bootstrapColdStart()

                val work = state.createFolder("Work")
                requireNotNull(work)
                val localNote = state.createNote(
                    title = "Local Anchor",
                    content = "local baseline note",
                    folderId = work.id,
                )
                requireNotNull(localNote)
                state.selectItem(localNote.item.id)

                server.seedSyncItem(
                    id = "s-remote-concurrent",
                    title = "Remote Concurrent Hit",
                    contentInline = "Synced remote concurrent content",
                    folderId = work.id,
                )
                server.seedSyncItem(
                    id = "s-remote-clean-check",
                    title = "Remote Clean Check",
                    contentInline = "Clean check content",
                    folderId = work.id,
                )
                state.configureSync(server.baseUrl, "pat_concurrent_draft")

                val deltaStarted = CountDownLatch(1)
                val deltaGate = CountDownLatch(1)
                server.syncDeltaRequestStarted = deltaStarted
                server.syncDeltaGate = deltaGate
                try {
                    state.selectItem("s-remote-concurrent")
                    assertTrue(deltaStarted.await(2, TimeUnit.SECONDS))
                    assertTrue(state.uiState.value.isOpeningRemoteItem)

                    state.updateEditorTitle("Local Anchor Edited While Pulling")
                    val editedContent = "local baseline note + edit while pulling"
                    state.updateEditorContent(editedContent, editedContent.length, editedContent.length)
                    assertEquals("Local Anchor Edited While Pulling", state.uiState.value.editorDraft.title)
                    assertEquals(editedContent, state.uiState.value.editorDraft.content)
                    assertTrue(state.uiState.value.editorDraft.isDirty)
                } finally {
                    deltaGate.countDown()
                    server.syncDeltaRequestStarted = null
                    server.syncDeltaGate = null
                }

                withTimeout(2_000L) {
                    while (state.uiState.value.isOpeningRemoteItem) {
                        delay(10L)
                    }
                }
                assertEquals("s-remote-concurrent", state.uiState.value.selectedItemId)
                assertEquals("Remote Concurrent Hit", state.uiState.value.editorDraft.title)
                assertEquals("Synced remote concurrent content", state.uiState.value.editorDraft.content)
                assertFalse(state.uiState.value.editorDraft.isDirty)

                val persistedAfterPull = repo.getItem(localNote.item.id)
                requireNotNull(persistedAfterPull)
                assertEquals("Local Anchor Edited While Pulling", persistedAfterPull.item.title)
                assertEquals("local baseline note + edit while pulling", persistedAfterPull.item.contentInline)

                assertTrue(state.selectItemNow(localNote.item.id))
                val revisionBeforeCleanSwitch = repo.getItem(localNote.item.id)?.item?.revision
                assertTrue(state.selectItemNow("s-remote-clean-check"))
                assertEquals("s-remote-clean-check", state.uiState.value.selectedItemId)
                assertEquals(revisionBeforeCleanSwitch, repo.getItem(localNote.item.id)?.item?.revision)

                assertTrue(state.selectItemNow(localNote.item.id))
                val iterations = 40
                val startGate = CountDownLatch(1)
                val editorDone = AtomicBoolean(false)
                val editorErrors = CopyOnWriteArrayList<Throwable>()
                val saverErrors = CopyOnWriteArrayList<Throwable>()

                val editorThread = thread(start = true) {
                    try {
                        startGate.await(2, TimeUnit.SECONDS)
                        for (i in 1..iterations) {
                            val title = "Concurrent Title $i"
                            val content = "Concurrent Content $i"
                            state.updateEditorTitle(title)
                            state.updateEditorContent(content, content.length, content.length)
                        }
                    } catch (err: Throwable) {
                        editorErrors.add(err)
                    } finally {
                        editorDone.set(true)
                    }
                }

                val saverThread = thread(start = true) {
                    try {
                        startGate.await(2, TimeUnit.SECONDS)
                        while (!editorDone.get()) {
                            assertTrue(state.saveCurrentDraft())
                        }
                    } catch (err: Throwable) {
                        saverErrors.add(err)
                    }
                }

                startGate.countDown()
                editorThread.join(5_000L)
                saverThread.join(5_000L)
                assertFalse(editorThread.isAlive)
                assertFalse(saverThread.isAlive)
                assertTrue(editorErrors.isEmpty())
                assertTrue(saverErrors.isEmpty())

                assertTrue(state.saveCurrentDraft())
                val persistedAfterConcurrentSave = repo.getItem(localNote.item.id)
                requireNotNull(persistedAfterConcurrentSave)
                assertEquals("Concurrent Title $iterations", persistedAfterConcurrentSave.item.title)
                assertEquals("Concurrent Content $iterations", persistedAfterConcurrentSave.item.contentInline)
                assertEquals("Concurrent Title $iterations", state.uiState.value.editorDraft.title)
                assertEquals("Concurrent Content $iterations", state.uiState.value.editorDraft.content)
                assertFalse(state.uiState.value.editorDraft.isDirty)
            }
        }
    }

    @Test
    fun workspaceConfigAndGlobalAiToggleSupportOnlineMutation409ConflictAndOfflineFallback() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-config-ai-policy").absolutePath
        M13LoopbackMockServer().use { server ->
            TypicaRepository.openInMemory(blobsDir).use { repo ->
                val state = TypicaWorkspaceState(repo)
                state.bootstrapColdStart()
                state.setupVault("vault-config-pass")

                val work = state.createFolder("Work")
                val vaultFolder = state.createFolder("Private", isVault = true)
                requireNotNull(work)
                requireNotNull(vaultFolder)

                val publicNote = state.createNote(
                    title = "Public Policy Note",
                    content = "Indexable body",
                    folderId = work.id,
                )
                val vaultNote = state.createNote(
                    title = "Vault Policy Note",
                    content = "Secret vault body",
                    folderId = vaultFolder.id,
                    encrypt = true,
                )
                requireNotNull(publicNote)
                requireNotNull(vaultNote)

                val offlineDefault = state.getAiGlobalEnabledNow()
                assertTrue(offlineDefault.enabled)
                assertFalse(offlineDefault.configured)
                assertTrue(state.uiState.value.aiGlobalPolicyIsCachedFallback)
                assertNull(state.uiState.value.aiGlobalPolicyError)

                val offlineDisabled = state.setAiGlobalEnabledNow(false)
                assertNotNull(offlineDisabled)
                assertEquals(false, offlineDisabled?.enabled)
                assertFalse(state.uiState.value.aiGlobalPolicy.enabled)
                assertTrue(state.uiState.value.aiGlobalPolicyIsCachedFallback)
                assertTrue(state.uiState.value.outboxPending >= 1uL)

                server.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, true, 1L)
                server.setConfig("theme.active", "dark", 1L)
                state.configureSync(server.baseUrl, "pat_m15_config")

                val remotePolicy = state.getAiGlobalEnabledNow()
                assertTrue(remotePolicy.enabled)
                assertTrue(remotePolicy.configured)
                assertEquals(1uL, remotePolicy.revision)
                assertFalse(state.uiState.value.aiGlobalPolicyIsCachedFallback)
                assertNull(state.uiState.value.aiGlobalPolicyError)
                assertNull(state.uiState.value.aiGlobalPolicyConflict)

                val toggledOff = state.setAiGlobalEnabledNow(false)
                assertEquals(false, toggledOff?.enabled)
                assertEquals(2uL, toggledOff?.revision)
                assertFalse(state.uiState.value.aiGlobalPolicy.enabled)
                assertEquals(2uL, state.uiState.value.aiGlobalPolicy.revision)
                assertNull(state.uiState.value.aiGlobalPolicyConflict)

                server.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, true, 3L)
                val conflictResult = state.setAiGlobalEnabledNow(false, baseRevision = 2uL)
                assertNull(conflictResult)
                assertNotNull(state.uiState.value.aiGlobalPolicyConflict)
                assertNotNull(state.uiState.value.aiGlobalPolicyError)
                assertEquals(2uL, state.uiState.value.aiGlobalPolicy.revision)
                assertFalse(state.uiState.value.isUpdatingAiGlobalPolicy)

                val reloadedPolicy = state.getAiGlobalEnabledNow()
                assertTrue(reloadedPolicy.enabled)
                assertEquals(3uL, reloadedPolicy.revision)
                assertNull(state.uiState.value.aiGlobalPolicyConflict)
                assertNull(state.uiState.value.aiGlobalPolicyError)

                val toggledOffAfterReload = state.setAiGlobalEnabledNow(false)
                assertEquals(false, toggledOffAfterReload?.enabled)
                assertEquals(4uL, toggledOffAfterReload?.revision)

                val fetchedTheme = state.getRemoteConfigNow("theme.active")
                assertEquals("\"dark\"", fetchedTheme?.valueJson)
                assertEquals(1uL, fetchedTheme?.revision)
                assertFalse(state.uiState.value.inspectedConfigIsCachedFallback)

                val themeConflict = state.putRemoteConfigNow(
                    key = "theme.active",
                    valueJson = "\"light\"",
                    baseRevision = 99uL,
                )
                assertNull(themeConflict)
                assertNotNull(state.uiState.value.configConflict)
                assertNotNull(state.uiState.value.configError)
                assertFalse(state.uiState.value.isSavingConfig)

                val savedTheme = state.putRemoteConfigNow(
                    key = "theme.active",
                    valueJson = "\"light\"",
                    baseRevision = 1uL,
                )
                assertEquals(2uL, savedTheme?.revision)
                assertEquals("\"light\"", savedTheme?.valueJson)
                assertNull(state.uiState.value.configConflict)
                assertNull(state.uiState.value.configError)

                val requestsBeforeVault = server.requests.size
                state.selectItem(vaultNote.item.id)
                val vaultStatus = state.refreshAiIndexStatusNow()
                assertTrue(vaultStatus?.excludedByVault == true)
                assertTrue(state.uiState.value.aiExcludedByVault)
                val vaultReindex = state.triggerAiReindexNow()
                assertTrue(vaultReindex?.excludedByVault == true)
                assertNull(vaultReindex?.result)
                assertEquals(requestsBeforeVault, server.requests.size)

                server.close()

                val cachedFallbackPolicy = state.getAiGlobalEnabledNow()
                assertFalse(cachedFallbackPolicy.enabled)
                assertTrue(cachedFallbackPolicy.configured)
                assertEquals(4uL, cachedFallbackPolicy.revision)
                assertTrue(state.uiState.value.aiGlobalPolicyIsCachedFallback)
                assertNotNull(state.uiState.value.aiGlobalPolicyMessage)
                assertNull(state.uiState.value.aiGlobalPolicyError)

                val cachedFallbackConfig = state.getRemoteConfigNow("theme.active")
                assertEquals("\"light\"", cachedFallbackConfig?.valueJson)
                assertEquals(2uL, cachedFallbackConfig?.revision)
                assertTrue(state.uiState.value.inspectedConfigIsCachedFallback)
                assertNotNull(state.uiState.value.configStatusMessage)
                assertNull(state.uiState.value.configError)
            }
        }
    }

    @Test
    fun configAndAiPolicyEnforceAppLockEndpointSwitchAndSyncReloadIsolation() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-config-lock-switch").absolutePath
        M13LoopbackMockServer().use { serverA ->
            M13LoopbackMockServer().use { serverB ->
                serverA.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, false, 5L)
                serverA.setConfig("theme.active", "dark", 2L)
                serverB.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, true, 1L)

                TypicaRepository.openInMemory(blobsDir).use { repo ->
                    val state = TypicaWorkspaceState(
                        repository = repo,
                        watchExecutor = { _, _, _ ->
                            val pulled = repo.pullNow()
                            FfiWatchReport(
                                eventsReceived = 1uL,
                                pullsRun = 1uL,
                                pushesRun = 0uL,
                                reconnects = 0uL,
                                lastSyncedSeq = pulled.lastSyncedSeq,
                                stopReason = "max_events",
                            )
                        },
                    )
                    state.bootstrapColdStart()
                    state.configureSync(serverA.baseUrl, "pat_m15_a")

                    val getStarted = CountDownLatch(1)
                    val getGate = CountDownLatch(1)
                    serverA.configGetRequestStarted = getStarted
                    serverA.configGetGate = getGate
                    var inFlightJob: Job? = null
                    try {
                        inFlightJob = state.refreshAiGlobalPolicy()
                        assertNotNull(inFlightJob)
                        assertTrue(getStarted.await(2, TimeUnit.SECONDS))
                        assertTrue(state.uiState.value.isLoadingAiGlobalPolicy)

                        state.configureSync(serverB.baseUrl, "pat_m15_b")
                        assertFalse(state.uiState.value.isLoadingAiGlobalPolicy)
                        assertTrue(state.uiState.value.aiGlobalPolicy.enabled)
                        assertFalse(state.uiState.value.aiGlobalPolicy.configured)
                        assertNull(state.uiState.value.aiGlobalPolicy.revision)
                        assertNull(state.uiState.value.inspectedConfigEntry)
                        assertTrue(state.uiState.value.cachedConfigs.isEmpty())
                    } finally {
                        getGate.countDown()
                        serverA.configGetRequestStarted = null
                        serverA.configGetGate = null
                    }
                    withTimeout(2_000L) { inFlightJob?.join() }
                    delay(100L)
                    assertTrue(state.uiState.value.aiGlobalPolicy.enabled)
                    assertFalse(state.uiState.value.aiGlobalPolicy.configured)
                    assertNull(state.uiState.value.aiGlobalPolicy.revision)
                    assertFalse(repo.getCachedAiGlobalEnabled().configured)

                    val policyB = state.getAiGlobalEnabledNow()
                    assertTrue(policyB.enabled)
                    assertEquals(1uL, policyB.revision)

                    state.configureSync(serverA.baseUrl, "pat_m15_a")
                    val policyA = state.getAiGlobalEnabledNow()
                    assertFalse(policyA.enabled)
                    assertEquals(5uL, policyA.revision)
                    val configA = state.getRemoteConfigNow("theme.active")
                    assertEquals("theme.active", configA?.key)
                    assertFalse(state.uiState.value.cachedConfigs.isEmpty())

                    state.setLocalPin("246810")
                    state.lockApp()
                    assertTrue(state.uiState.value.isAppLocked)
                    assertTrue(state.uiState.value.cachedConfigs.isEmpty())
                    assertNull(state.uiState.value.inspectedConfigEntry)
                    assertTrue(state.uiState.value.aiGlobalPolicy.enabled)
                    assertFalse(state.uiState.value.aiGlobalPolicy.configured)
                    assertNull(state.uiState.value.aiGlobalPolicy.revision)

                    try {
                        state.getCachedConfig("theme.active")
                        fail("Expected getCachedConfig to fail while locked")
                    } catch (_: IllegalStateException) {
                    }
                    try {
                        state.listCachedConfigs()
                        fail("Expected listCachedConfigs to fail while locked")
                    } catch (_: IllegalStateException) {
                    }
                    try {
                        state.getCachedAiGlobalEnabled()
                        fail("Expected getCachedAiGlobalEnabled to fail while locked")
                    } catch (_: IllegalStateException) {
                    }
                    try {
                        state.setLocalAiGlobalEnabled(true)
                        fail("Expected setLocalAiGlobalEnabled to fail while locked")
                    } catch (_: IllegalStateException) {
                    }

                    val reqCountBeforeLockedCalls = serverA.requests.size
                    assertNull(state.getRemoteConfigNow("theme.active"))
                    assertNull(state.putRemoteConfigNow("theme.active", "\"light\"", null))
                    assertNull(state.setAiGlobalEnabledNow(true))
                    val lockedPolicy = state.getAiGlobalEnabledNow()
                    assertTrue(lockedPolicy.enabled)
                    assertFalse(lockedPolicy.configured)
                    assertEquals(reqCountBeforeLockedCalls, serverA.requests.size)

                    assertTrue(state.unlockAppWithPin("246810"))
                    assertFalse(state.uiState.value.isAppLocked)
                    assertFalse(state.uiState.value.aiGlobalPolicy.enabled)
                    assertEquals(5uL, state.uiState.value.aiGlobalPolicy.revision)
                    assertTrue(state.uiState.value.cachedConfigs.any { it.key == "theme.active" })

                    serverA.seedSyncConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, true, 6L)
                    val syncReport = state.triggerSyncBlocking()
                    assertNotNull(syncReport)
                    assertTrue(state.uiState.value.aiGlobalPolicy.enabled)
                    assertEquals(6uL, state.uiState.value.aiGlobalPolicy.revision)
                    assertTrue(
                        state.uiState.value.cachedConfigs.any {
                            it.key == TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY && it.revision == 6uL
                        }
                    )

                    serverA.seedSyncConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, false, 7L)
                    val watchReport = state.watchSyncOnce(maxEvents = 1uL, timeoutSecs = 1uL, pullOnly = true)
                    assertNotNull(watchReport)
                    assertFalse(state.uiState.value.aiGlobalPolicy.enabled)
                    assertEquals(7uL, state.uiState.value.aiGlobalPolicy.revision)
                }
            }
        }
    }

    @Test
    fun reopenedRepositoryIsolatesEndpointConfigCachesAcrossRestarts() = runBlocking {
        val root = tempFolder.newFolder("reopen-endpoint-config-isolation")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        M13LoopbackMockServer().use { serverA ->
            M13LoopbackMockServer().use { serverB ->
                M13LoopbackMockServer().use { serverC ->
                    serverA.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, false, 5L)
                    serverA.setConfig("theme.active", "dark", 2L)
                    serverB.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, true, 1L)

                    val repo1 = TypicaRepository.open(dbPath, blobsDir)
                    TypicaWorkspaceState(repo1).use { state1 ->
                        state1.bootstrapColdStart()

                        state1.configureSync(serverA.baseUrl, "pat_m15_a")
                        assertTrue(state1.uiState.value.cachedConfigs.isEmpty())

                        val policyA = state1.getAiGlobalEnabledNow()
                        assertFalse(policyA.enabled)
                        assertTrue(policyA.configured)
                        assertEquals(5uL, policyA.revision)

                        val themeA = state1.getRemoteConfigNow("theme.active")
                        assertEquals("\"dark\"", themeA?.valueJson)
                        assertEquals(2uL, themeA?.revision)

                        state1.configureSync(serverB.baseUrl, "pat_m15_b")
                        assertTrue(state1.uiState.value.cachedConfigs.isEmpty())
                        assertTrue(state1.uiState.value.aiGlobalPolicy.enabled)
                        assertFalse(state1.uiState.value.aiGlobalPolicy.configured)
                        assertNull(state1.uiState.value.aiGlobalPolicy.revision)

                        val policyB = state1.getAiGlobalEnabledNow()
                        assertTrue(policyB.enabled)
                        assertTrue(policyB.configured)
                        assertEquals(1uL, policyB.revision)

                        state1.configureSync(serverA.baseUrl, "pat_m15_a")
                        assertFalse(state1.uiState.value.aiGlobalPolicy.enabled)
                        assertTrue(state1.uiState.value.aiGlobalPolicy.configured)
                        assertEquals(5uL, state1.uiState.value.aiGlobalPolicy.revision)
                        assertFalse(repo1.getCachedAiGlobalEnabled().enabled)
                        assertEquals(5uL, repo1.getCachedAiGlobalEnabled().revision)
                        assertTrue(
                            state1.uiState.value.cachedConfigs.any {
                                it.key == "theme.active" && it.revision == 2uL
                            }
                        )
                        assertFalse(
                            state1.uiState.value.cachedConfigs.any {
                                it.key == TypicaRepository.SYNC_ENDPOINT_CONFIG_KEY
                            }
                        )
                    }

                    serverA.failAllWithStatus = 500
                    serverB.failAllWithStatus = 500
                    serverC.failAllWithStatus = 500

                    val repo2 = TypicaRepository.open(dbPath, blobsDir)
                    TypicaWorkspaceState(repo2).use { state2 ->
                        repo2.configureSync(serverA.baseUrl, "pat_m15_a")
                        val cachedPolicyA = repo2.getCachedAiGlobalEnabled()
                        assertFalse(cachedPolicyA.enabled)
                        assertTrue(cachedPolicyA.configured)
                        assertEquals(5uL, cachedPolicyA.revision)
                        assertEquals("\"dark\"", repo2.getCachedConfig("theme.active")?.valueJson)
                        assertNull(repo2.getCachedConfig(TypicaRepository.SYNC_ENDPOINT_CONFIG_KEY))
                        assertEquals(serverA.baseUrl, repo2.getPersistedSyncEndpoint())
                        val cachedListA = repo2.listCachedConfigs()
                        assertTrue(
                            cachedListA.any {
                                it.key == TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY && it.revision == 5uL
                            }
                        )
                        assertTrue(cachedListA.any { it.key == "theme.active" && it.revision == 2uL })
                        assertFalse(cachedListA.any { it.key == TypicaRepository.SYNC_ENDPOINT_CONFIG_KEY })

                        state2.bootstrapColdStart()
                        state2.configureSync(serverA.baseUrl, "pat_m15_a")
                        assertFalse(state2.uiState.value.aiGlobalPolicy.enabled)
                        assertTrue(state2.uiState.value.aiGlobalPolicy.configured)
                        assertEquals(5uL, state2.uiState.value.aiGlobalPolicy.revision)
                        assertTrue(state2.uiState.value.cachedConfigs.any { it.key == "theme.active" })
                        assertFalse(
                            state2.uiState.value.cachedConfigs.any {
                                it.key == TypicaRepository.SYNC_ENDPOINT_CONFIG_KEY
                            }
                        )

                        state2.configureSync(serverB.baseUrl, "pat_m15_b")
                        assertTrue(state2.uiState.value.aiGlobalPolicy.enabled)
                        assertTrue(state2.uiState.value.aiGlobalPolicy.configured)
                        assertEquals(1uL, state2.uiState.value.aiGlobalPolicy.revision)
                        assertTrue(repo2.getCachedAiGlobalEnabled().enabled)
                        assertEquals(1uL, repo2.getCachedAiGlobalEnabled().revision)
                        assertFalse(state2.uiState.value.cachedConfigs.any { it.key == "theme.active" })

                        state2.configureSync(serverC.baseUrl, "pat_m15_c")
                        assertTrue(state2.uiState.value.aiGlobalPolicy.enabled)
                        assertFalse(state2.uiState.value.aiGlobalPolicy.configured)
                        assertNull(state2.uiState.value.aiGlobalPolicy.revision)
                        assertTrue(state2.uiState.value.cachedConfigs.isEmpty())
                        assertFalse(repo2.getCachedAiGlobalEnabled().configured)
                    }

                    val repo3 = TypicaRepository.open(dbPath, blobsDir)
                    TypicaWorkspaceState(repo3).use { state3 ->
                        state3.bootstrapColdStart()
                        assertTrue(state3.uiState.value.cachedConfigs.isEmpty())
                        assertFalse(state3.uiState.value.aiGlobalPolicy.configured)

                        state3.configureSync(serverA.baseUrl, "pat_m15_a")
                        assertFalse(state3.uiState.value.aiGlobalPolicy.enabled)
                        assertTrue(state3.uiState.value.aiGlobalPolicy.configured)
                        assertEquals(5uL, state3.uiState.value.aiGlobalPolicy.revision)
                        assertTrue(state3.uiState.value.cachedConfigs.any { it.key == "theme.active" })
                    }
                }
            }
        }
    }

    @Test
    fun aiGlobalPolicyReadAndWriteOverlapDoesNotStrandBusyFlagsOrClobberState() = runBlocking {
        M13LoopbackMockServer().use { server ->
            val blobsDir1 = tempFolder.newFolder("blobs-overlap-1").absolutePath
            server.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, true, 1L)
            TypicaRepository.openInMemory(blobsDir1).use { repo1 ->
                val state1 = TypicaWorkspaceState(repo1)
                state1.bootstrapColdStart()
                state1.configureSync(server.baseUrl, "pat_m15_overlap_1")

                val writeStarted = CountDownLatch(1)
                val writeGate = CountDownLatch(1)
                val readStarted = CountDownLatch(1)
                val readGate = CountDownLatch(1)
                server.configPutRequestStarted = writeStarted
                server.configPutGate = writeGate
                server.configGetRequestStarted = readStarted
                server.configGetGate = readGate
                try {
                    val writeJob = state1.setAiGlobalEnabled(false, baseRevision = 1uL)
                    assertNotNull(writeJob)
                    assertTrue(writeStarted.await(2, TimeUnit.SECONDS))
                    assertTrue(state1.uiState.value.isUpdatingAiGlobalPolicy)

                    val readJob = state1.refreshAiGlobalPolicy()
                    assertNotNull(readJob)
                    assertTrue(readStarted.await(2, TimeUnit.SECONDS))
                    assertTrue(state1.uiState.value.isUpdatingAiGlobalPolicy)
                    assertTrue(state1.uiState.value.isLoadingAiGlobalPolicy)

                    writeGate.countDown()
                    withTimeout(2_000L) { writeJob?.join() }
                    assertFalse(state1.uiState.value.isUpdatingAiGlobalPolicy)
                    assertTrue(state1.uiState.value.isLoadingAiGlobalPolicy)
                    assertFalse(state1.uiState.value.aiGlobalPolicy.enabled)
                    assertEquals(2uL, state1.uiState.value.aiGlobalPolicy.revision)

                    readGate.countDown()
                    withTimeout(2_000L) { readJob?.join() }
                    assertFalse(state1.uiState.value.isUpdatingAiGlobalPolicy)
                    assertFalse(state1.uiState.value.isLoadingAiGlobalPolicy)
                    assertFalse(state1.uiState.value.aiGlobalPolicy.enabled)
                    assertEquals(2uL, state1.uiState.value.aiGlobalPolicy.revision)
                } finally {
                    writeGate.countDown()
                    readGate.countDown()
                    server.configPutRequestStarted = null
                    server.configPutGate = null
                    server.configGetRequestStarted = null
                    server.configGetGate = null
                }
            }

            val blobsDir2 = tempFolder.newFolder("blobs-overlap-2").absolutePath
            server.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, true, 1L)
            TypicaRepository.openInMemory(blobsDir2).use { repo2 ->
                val state2 = TypicaWorkspaceState(repo2)
                state2.bootstrapColdStart()
                state2.configureSync(server.baseUrl, "pat_m15_overlap_2")

                val readStarted = CountDownLatch(1)
                val readGate = CountDownLatch(1)
                val writeStarted = CountDownLatch(1)
                val writeGate = CountDownLatch(1)
                server.configGetRequestStarted = readStarted
                server.configGetGate = readGate
                server.configPutRequestStarted = writeStarted
                server.configPutGate = writeGate
                try {
                    val readJob = state2.refreshAiGlobalPolicy()
                    assertNotNull(readJob)
                    assertTrue(readStarted.await(2, TimeUnit.SECONDS))
                    assertTrue(state2.uiState.value.isLoadingAiGlobalPolicy)

                    val writeJob = state2.setAiGlobalEnabled(false, baseRevision = 1uL)
                    assertNotNull(writeJob)
                    assertTrue(writeStarted.await(2, TimeUnit.SECONDS))
                    assertTrue(state2.uiState.value.isUpdatingAiGlobalPolicy)

                    readGate.countDown()
                    withTimeout(2_000L) { readJob?.join() }
                    assertFalse(state2.uiState.value.isLoadingAiGlobalPolicy)
                    assertTrue(state2.uiState.value.isUpdatingAiGlobalPolicy)

                    writeGate.countDown()
                    withTimeout(2_000L) { writeJob?.join() }
                    assertFalse(state2.uiState.value.isUpdatingAiGlobalPolicy)
                    assertFalse(state2.uiState.value.aiGlobalPolicy.enabled)
                    assertEquals(2uL, state2.uiState.value.aiGlobalPolicy.revision)
                } finally {
                    readGate.countDown()
                    writeGate.countDown()
                    server.configGetRequestStarted = null
                    server.configGetGate = null
                    server.configPutRequestStarted = null
                    server.configPutGate = null
                }
            }

            val blobsDir3 = tempFolder.newFolder("blobs-overlap-3").absolutePath
            server.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, true, 1L)
            TypicaRepository.openInMemory(blobsDir3).use { repo3 ->
                val state3 = TypicaWorkspaceState(repo3)
                state3.bootstrapColdStart()
                state3.configureSync(server.baseUrl, "pat_m15_overlap_3")

                val writeStarted = CountDownLatch(1)
                val writeGate = CountDownLatch(1)
                val readStarted = CountDownLatch(1)
                val readGate = CountDownLatch(1)
                server.configPutRequestStarted = writeStarted
                server.configPutGate = writeGate
                server.configGetRequestStarted = readStarted
                server.configGetGate = readGate
                try {
                    val writeJob = state3.setAiGlobalEnabled(false, baseRevision = 1uL)
                    assertNotNull(writeJob)
                    assertTrue(writeStarted.await(2, TimeUnit.SECONDS))
                    assertTrue(state3.uiState.value.isUpdatingAiGlobalPolicy)

                    val readJob = state3.refreshAiGlobalPolicy()
                    assertNotNull(readJob)
                    assertTrue(readStarted.await(2, TimeUnit.SECONDS))
                    assertTrue(state3.uiState.value.isLoadingAiGlobalPolicy)

                    readGate.countDown()
                    withTimeout(2_000L) { readJob?.join() }
                    assertFalse(state3.uiState.value.isLoadingAiGlobalPolicy)
                    assertTrue(state3.uiState.value.isUpdatingAiGlobalPolicy)

                    writeGate.countDown()
                    withTimeout(2_000L) { writeJob?.join() }
                    assertFalse(state3.uiState.value.isUpdatingAiGlobalPolicy)
                    assertFalse(state3.uiState.value.aiGlobalPolicy.enabled)
                    assertEquals(2uL, state3.uiState.value.aiGlobalPolicy.revision)
                } finally {
                    readGate.countDown()
                    writeGate.countDown()
                    server.configPutRequestStarted = null
                    server.configPutGate = null
                    server.configGetRequestStarted = null
                    server.configGetGate = null
                }
            }
        }
    }

    @Test
    fun remoteConfigBaseRevisionValidationBlocksMalformedInput() {
        assertEquals(ConfigBaseRevisionValidation.Empty, validateConfigBaseRevisionInput(""))
        assertEquals(ConfigBaseRevisionValidation.Empty, validateConfigBaseRevisionInput("   \n "))
        assertNull(validateConfigBaseRevisionInput("").parsedRevision)
        assertTrue(validateConfigBaseRevisionInput("").isValid)
        assertNull(validateConfigBaseRevisionInput("").errorOrNull)

        assertEquals(ConfigBaseRevisionValidation.Valid(1uL), validateConfigBaseRevisionInput("1"))
        assertEquals(ConfigBaseRevisionValidation.Valid(42uL), validateConfigBaseRevisionInput(" 42 "))
        assertEquals(
            ConfigBaseRevisionValidation.Valid(ULong.MAX_VALUE),
            validateConfigBaseRevisionInput(ULong.MAX_VALUE.toString()),
        )

        val malformedInputs = listOf(
            "3x",
            "0",
            "-1",
            "+1",
            "1_000",
            "99999999999999999999999999",
            "١٢",
        )
        for (malformed in malformedInputs) {
            val result = validateConfigBaseRevisionInput(malformed)
            assertFalse("Expected malformed revision '$malformed' to be invalid", result.isValid)
            assertNotNull("Expected error message for '$malformed'", result.errorOrNull)
            assertNull(result.parsedRevision)
            assertFalse(
                canSaveRemoteConfig(
                    isAppLocked = false,
                    syncConfigured = true,
                    isLoadingConfig = false,
                    isSavingConfig = false,
                    keyInput = "theme.active",
                    baseRevisionInput = malformed,
                )
            )
        }

        assertTrue(
            canSaveRemoteConfig(
                isAppLocked = false,
                syncConfigured = true,
                isLoadingConfig = false,
                isSavingConfig = false,
                keyInput = "theme.active",
                baseRevisionInput = "",
            )
        )
        assertTrue(
            canSaveRemoteConfig(
                isAppLocked = false,
                syncConfigured = true,
                isLoadingConfig = false,
                isSavingConfig = false,
                keyInput = "theme.active",
                baseRevisionInput = "3",
            )
        )
    }

    @Test
    fun offlineAiPolicyToggleAfterEndpointSwitchUsesActiveEndpointRevision() = runBlocking {
        val root = tempFolder.newFolder("offline-policy-endpoint-partition")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        M13LoopbackMockServer().use { serverA ->
            M13LoopbackMockServer().use { serverB ->
                serverA.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, false, 5L)
                serverB.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, true, 1L)

                TypicaRepository.open(dbPath, blobsDir).use { repo1 ->
                    val state1 = TypicaWorkspaceState(repo1)
                    state1.bootstrapColdStart()

                    state1.configureSync(serverA.baseUrl, "pat_a")
                    val policyA = state1.getAiGlobalEnabledNow()
                    assertFalse(policyA.enabled)
                    assertEquals(5uL, policyA.revision)

                    state1.configureSync(serverB.baseUrl, "pat_b")
                    val policyB = state1.getAiGlobalEnabledNow()
                    assertTrue(policyB.enabled)
                    assertEquals(1uL, policyB.revision)

                    state1.configureSync(serverA.baseUrl, "pat_a")
                    assertFalse(state1.uiState.value.aiGlobalPolicy.enabled)
                    assertEquals(5uL, state1.uiState.value.aiGlobalPolicy.revision)

                    state1.clearSyncConfiguration()
                    assertFalse(state1.uiState.value.syncConfigured)
                    assertEquals(5uL, state1.uiState.value.aiGlobalPolicy.revision)

                    val toggledOnlineFallback = state1.setAiGlobalEnabledNow(true)
                    assertNotNull(toggledOnlineFallback)
                    assertTrue(toggledOnlineFallback?.enabled == true)
                    assertEquals(6uL, toggledOnlineFallback?.revision)
                    assertTrue(state1.uiState.value.aiGlobalPolicy.enabled)
                    assertEquals(6uL, state1.uiState.value.aiGlobalPolicy.revision)
                    assertNull(state1.uiState.value.aiGlobalPolicyConflict)
                    assertNull(state1.uiState.value.aiGlobalPolicyError)

                    try {
                        state1.setLocalAiGlobalEnabled(false, baseRevision = 1uL)
                        fail("Expected conflict when using stale endpoint B revision 1 on endpoint A")
                    } catch (_: FfiException.Conflict) {
                    }
                    assertEquals(6uL, repo1.getCachedAiGlobalEnabled().revision)

                    val explicitToggle = state1.setLocalAiGlobalEnabled(false, baseRevision = 6uL)
                    assertFalse(explicitToggle.enabled)
                    assertEquals(7uL, explicitToggle.revision)
                    assertEquals(7uL, state1.uiState.value.aiGlobalPolicy.revision)

                    state1.configureSync(serverB.baseUrl, "pat_b")
                    assertTrue(state1.uiState.value.aiGlobalPolicy.enabled)
                    assertEquals(1uL, state1.uiState.value.aiGlobalPolicy.revision)

                    state1.configureSync(serverA.baseUrl, "pat_a")
                    assertFalse(state1.uiState.value.aiGlobalPolicy.enabled)
                    assertEquals(7uL, state1.uiState.value.aiGlobalPolicy.revision)
                }

                TypicaRepository.open(dbPath, blobsDir).use { repo2 ->
                    val state2 = TypicaWorkspaceState(repo2)
                    state2.bootstrapColdStart()
                    assertFalse(state2.uiState.value.aiGlobalPolicy.enabled)
                    assertEquals(7uL, state2.uiState.value.aiGlobalPolicy.revision)
                }
            }
        }
    }

    @Test
    fun caseSensitiveUrlPathPrefixesMaintainDistinctEndpointCachesAndEpochs() = runBlocking {
        assertEquals(
            "https://example.com/TeamA?Env=Prod",
            TypicaRepository.normalizeEndpointCacheKey("HTTPS://Example.COM/TeamA/?Env=Prod"),
        )
        assertEquals(
            "https://example.com/teama?env=prod",
            TypicaRepository.normalizeEndpointCacheKey("https://example.com/teama?env=prod"),
        )
        assertEquals(
            "http://[::1]:8787/TeamA",
            TypicaRepository.normalizeEndpointCacheKey("HTTP://[::1]:8787/TeamA/"),
        )
        assertNull(TypicaRepository.normalizeEndpointCacheKey("http://example.com/TeamA"))

        val root = tempFolder.newFolder("case-sensitive-path-endpoint-cache")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        M13LoopbackMockServer().use { server ->
            server.setConfigForPrefix("/TeamA", TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, false, 5L)
            server.setConfigForPrefix("/TeamA", "theme.active", "dark", 2L)
            server.setConfigForPrefix("/teama", TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, true, 1L)
            server.setConfigForPrefix("/teama", "theme.active", "light", 3L)

            val upperUrl = "http://127.0.0.1:${server.port}/TeamA"
            val upperUrlWithMixedHost = "HTTP://127.0.0.1:${server.port}/TeamA/"
            val lowerUrl = "http://127.0.0.1:${server.port}/teama"

            TypicaRepository.open(dbPath, blobsDir).use { repo1 ->
                val state1 = TypicaWorkspaceState(repo1)
                state1.bootstrapColdStart()

                state1.configureSync(upperUrl, "pat_upper")
                assertEquals("http://127.0.0.1:${server.port}/TeamA", repo1.currentActiveEndpointKey())
                val genAfterFirst = repo1.currentConfigEndpointGeneration()

                val policyUpper = state1.getAiGlobalEnabledNow()
                assertFalse(policyUpper.enabled)
                assertEquals(5uL, policyUpper.revision)
                val themeUpper = state1.getRemoteConfigNow("theme.active")
                assertEquals("\"dark\"", themeUpper?.valueJson)
                assertEquals(2uL, themeUpper?.revision)

                state1.configureSync(upperUrlWithMixedHost, "pat_upper")
                assertEquals(genAfterFirst, repo1.currentConfigEndpointGeneration())
                assertEquals("http://127.0.0.1:${server.port}/TeamA", repo1.currentActiveEndpointKey())
                assertFalse(state1.uiState.value.aiGlobalPolicy.enabled)
                assertEquals(5uL, state1.uiState.value.aiGlobalPolicy.revision)

                state1.configureSync(lowerUrl, "pat_lower")
                val genAfterSwitchToLower = repo1.currentConfigEndpointGeneration()
                assertTrue(genAfterSwitchToLower > genAfterFirst)
                assertEquals("http://127.0.0.1:${server.port}/teama", repo1.currentActiveEndpointKey())
                assertTrue(state1.uiState.value.cachedConfigs.isEmpty())
                assertFalse(state1.uiState.value.aiGlobalPolicy.configured)
                assertNull(state1.uiState.value.aiGlobalPolicy.revision)

                val policyLower = state1.getAiGlobalEnabledNow()
                assertTrue(policyLower.enabled)
                assertEquals(1uL, policyLower.revision)
                val themeLower = state1.getRemoteConfigNow("theme.active")
                assertEquals("\"light\"", themeLower?.valueJson)
                assertEquals(3uL, themeLower?.revision)

                state1.configureSync(upperUrl, "pat_upper")
                val genAfterSwitchBack = repo1.currentConfigEndpointGeneration()
                assertTrue(genAfterSwitchBack > genAfterSwitchToLower)
                assertEquals("http://127.0.0.1:${server.port}/TeamA", repo1.currentActiveEndpointKey())
                assertFalse(state1.uiState.value.aiGlobalPolicy.enabled)
                assertEquals(5uL, state1.uiState.value.aiGlobalPolicy.revision)
                assertEquals("\"dark\"", repo1.getCachedConfig("theme.active")?.valueJson)
                assertEquals(2uL, repo1.getCachedConfig("theme.active")?.revision)
            }

            server.failAllWithStatus = 500

            TypicaRepository.open(dbPath, blobsDir).use { repo2 ->
                val state2 = TypicaWorkspaceState(repo2)
                state2.bootstrapColdStart()
                assertEquals("http://127.0.0.1:${server.port}/TeamA", repo2.currentActiveEndpointKey())
                assertFalse(state2.uiState.value.aiGlobalPolicy.enabled)
                assertEquals(5uL, state2.uiState.value.aiGlobalPolicy.revision)

                val genBeforePersistedSwitch = repo2.currentConfigEndpointGeneration()
                state2.configureSync("HTTP://127.0.0.1:${server.port}/teama/", "pat_lower")
                assertTrue(repo2.currentConfigEndpointGeneration() > genBeforePersistedSwitch)
                assertEquals("http://127.0.0.1:${server.port}/teama", repo2.currentActiveEndpointKey())
                assertTrue(state2.uiState.value.aiGlobalPolicy.enabled)
                assertEquals(1uL, state2.uiState.value.aiGlobalPolicy.revision)
                assertEquals("\"light\"", repo2.getCachedConfig("theme.active")?.valueJson)
                assertEquals(3uL, repo2.getCachedConfig("theme.active")?.revision)
            }
        }
    }

    @Test
    fun offlineAiPolicyPendingMutationPersistsPerEndpointAndDeliversOnSyncWithoutCrossEndpointLeak() = runBlocking {
        val root = tempFolder.newFolder("offline-policy-outbox-delivery")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        M13LoopbackMockServer().use { serverA ->
            M13LoopbackMockServer().use { serverB ->
                serverA.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, true, 5L)
                serverB.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, true, 1L)

                TypicaRepository.open(dbPath, blobsDir).use { repo1 ->
                    val state1 = TypicaWorkspaceState(repo1)
                    state1.bootstrapColdStart()

                    state1.configureSync(serverA.baseUrl, "pat_a")
                    val policyA = state1.getAiGlobalEnabledNow()
                    assertTrue(policyA.enabled)
                    assertEquals(5uL, policyA.revision)

                    state1.configureSync(serverB.baseUrl, "pat_b")
                    val policyB = state1.getAiGlobalEnabledNow()
                    assertTrue(policyB.enabled)
                    assertEquals(1uL, policyB.revision)

                    state1.configureSync(serverA.baseUrl, "pat_a")
                    assertTrue(state1.uiState.value.aiGlobalPolicy.enabled)
                    assertEquals(5uL, state1.uiState.value.aiGlobalPolicy.revision)

                    state1.clearSyncConfiguration()
                    val offlinePolicy = state1.setLocalAiGlobalEnabled(false, baseRevision = 5uL)
                    assertFalse(offlinePolicy.enabled)
                    assertEquals(6uL, offlinePolicy.revision)
                    assertEquals(1uL, repo1.outboxPendingCount())
                    assertEquals(1uL, state1.uiState.value.outboxPending)

                    state1.configureSync(serverB.baseUrl, "pat_b")
                    assertEquals(0uL, repo1.outboxPendingCount())
                    assertEquals(0uL, state1.uiState.value.outboxPending)
                    assertTrue(state1.uiState.value.aiGlobalPolicy.enabled)
                    assertEquals(1uL, state1.uiState.value.aiGlobalPolicy.revision)

                    val bRequestsBefore = serverB.requests.size
                    val pushB = repo1.pushNow()
                    assertEquals(0uL, pushB.pushedAcked)
                    assertEquals(0uL, pushB.outboxPending)
                    val syncB = state1.triggerSyncBlocking()
                    assertNotNull(syncB)
                    assertEquals(0uL, syncB?.pushedAcked)
                    val watchB = repo1.watchSyncOnce(maxEvents = 0uL, timeoutSecs = 1uL, pullOnly = false)
                    assertEquals(0uL, watchB.pushesRun)
                    val bNewRequests = serverB.requests.drop(bRequestsBefore)
                    assertFalse(bNewRequests.any { it.method == "PUT" && it.target.contains("/v1/config/") })
                    assertFalse(bNewRequests.any { it.method == "POST" && it.target == "/v1/sync/push" })
                    assertEquals(true, serverB.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("value"))
                    assertEquals(1L, serverB.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("revision"))

                    state1.configureSync(serverA.baseUrl, "pat_a")
                    assertEquals(1uL, repo1.outboxPendingCount())
                    assertEquals(1uL, state1.uiState.value.outboxPending)
                    assertFalse(repo1.getCachedAiGlobalEnabled().enabled)
                }

                TypicaRepository.open(dbPath, blobsDir).use { repo2 ->
                    val state2 = TypicaWorkspaceState(repo2)
                    state2.bootstrapColdStart()
                    assertEquals(1uL, repo2.outboxPendingCount())
                    assertEquals(1uL, state2.uiState.value.outboxPending)
                    assertFalse(repo2.getCachedAiGlobalEnabled().enabled)

                    state2.configureSync(serverA.baseUrl, "pat_a")
                    assertEquals(1uL, repo2.outboxPendingCount())
                    assertEquals(1uL, state2.uiState.value.outboxPending)

                    val fetchedBeforeSync = state2.getAiGlobalEnabledNow()
                    assertTrue(fetchedBeforeSync.enabled)
                    assertEquals(5uL, fetchedBeforeSync.revision)
                    assertFalse(repo2.getCachedAiGlobalEnabled().enabled)
                    assertEquals(6uL, repo2.getCachedAiGlobalEnabled().revision)
                    assertEquals(1uL, repo2.outboxPendingCount())

                    val watchPullOnly = repo2.watchSyncOnce(maxEvents = 0uL, timeoutSecs = 1uL, pullOnly = true)
                    assertEquals(0uL, watchPullOnly.pushesRun)
                    assertEquals(1uL, repo2.outboxPendingCount())
                    assertEquals(true, serverA.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("value"))

                    val syncA = state2.triggerSyncBlocking()
                    assertNotNull(syncA)
                    assertEquals(1uL, syncA?.pushedAcked)
                    assertEquals(0uL, syncA?.pushedRejected)
                    assertEquals(0uL, syncA?.outboxPending)
                    assertEquals(0uL, repo2.outboxPendingCount())
                    assertEquals(0uL, state2.uiState.value.outboxPending)
                    assertEquals(false, serverA.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("value"))
                    assertEquals(6L, serverA.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("revision"))
                    assertFalse(state2.uiState.value.aiGlobalPolicy.enabled)
                    assertEquals(6uL, state2.uiState.value.aiGlobalPolicy.revision)

                    state2.clearSyncConfiguration()
                    val offlineReenable = state2.setLocalAiGlobalEnabled(true, baseRevision = 6uL)
                    assertTrue(offlineReenable.enabled)
                    assertEquals(7uL, offlineReenable.revision)
                    assertEquals(1uL, repo2.outboxPendingCount())

                    state2.configureSync(serverA.baseUrl, "pat_a")
                    val pushA = repo2.pushNow()
                    assertEquals(1uL, pushA.pushedAcked)
                    assertEquals(0uL, pushA.outboxPending)
                    assertEquals(0uL, repo2.outboxPendingCount())
                    assertEquals(true, serverA.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("value"))
                    assertEquals(7L, serverA.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("revision"))

                    state2.clearSyncConfiguration()
                    state2.setLocalAiGlobalEnabled(false, baseRevision = 7uL)
                    assertEquals(1uL, repo2.outboxPendingCount())

                    state2.configureSync(serverA.baseUrl, "pat_a")
                    val watchPush = state2.watchSyncOnce(maxEvents = 0uL, timeoutSecs = 1uL, pullOnly = false)
                    assertNotNull(watchPush)
                    assertTrue((watchPush?.pushesRun ?: 0uL) >= 1uL)
                    assertEquals(0uL, repo2.outboxPendingCount())
                    assertEquals(0uL, state2.uiState.value.outboxPending)
                    assertEquals(false, serverA.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("value"))
                    assertEquals(8L, serverA.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("revision"))

                    state2.clearSyncConfiguration()
                    val firstOffline = state2.setLocalAiGlobalEnabled(true, baseRevision = 8uL)
                    assertTrue(firstOffline.enabled)
                    assertEquals(9uL, firstOffline.revision)
                    val secondOffline = state2.setLocalAiGlobalEnabled(false, baseRevision = 9uL)
                    assertFalse(secondOffline.enabled)
                    assertEquals(10uL, secondOffline.revision)
                    assertEquals(1uL, repo2.outboxPendingCount())

                    serverA.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, true, 9L)
                    state2.configureSync(serverA.baseUrl, "pat_a")
                    val conflictSync = state2.triggerSyncBlocking()
                    assertNotNull(conflictSync)
                    assertEquals(0uL, conflictSync?.pushedAcked)
                    assertEquals(1uL, conflictSync?.pushedRejected)
                    assertEquals(0uL, conflictSync?.outboxPending)
                    assertEquals(0uL, repo2.outboxPendingCount())
                    assertEquals(0uL, state2.uiState.value.outboxPending)
                    assertTrue(state2.uiState.value.aiGlobalPolicy.enabled)
                    assertEquals(9uL, state2.uiState.value.aiGlobalPolicy.revision)
                }
            }
        }
    }

    @Test
    fun nullEndpointOfflinePolicyWriteThenFreshEndpointAndSecondToggleDeliversLatestOnSync() = runBlocking {
        val root = tempFolder.newFolder("null-endpoint-then-fresh-endpoint-policy")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        M13LoopbackMockServer().use { server ->
            assertNull(server.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY])

            TypicaRepository.open(dbPath, blobsDir).use { repo1 ->
                val state1 = TypicaWorkspaceState(repo1)
                state1.bootstrapColdStart()
                assertNull(repo1.currentActiveEndpointKey())

                val firstOffline = state1.setLocalAiGlobalEnabled(false)
                assertFalse(firstOffline.enabled)
                assertEquals(1uL, firstOffline.revision)
                assertEquals(1uL, repo1.outboxPendingCount())
                assertEquals(1uL, state1.uiState.value.outboxPending)

                state1.configureSync(server.baseUrl, "pat_fresh")
                assertFalse(repo1.getCachedAiGlobalEnabled().enabled)
                assertEquals(1uL, repo1.getCachedAiGlobalEnabled().revision)
                assertEquals(1uL, repo1.outboxPendingCount())

                state1.clearSyncConfiguration()
                val secondOffline = state1.setLocalAiGlobalEnabled(true)
                assertTrue(secondOffline.enabled)
                assertEquals(2uL, secondOffline.revision)
                assertEquals(2uL, repo1.outboxPendingCount())
                assertEquals(2uL, state1.uiState.value.outboxPending)

                state1.configureSync(server.baseUrl, "pat_fresh")
                val syncReport = state1.triggerSyncBlocking()
                assertNotNull(syncReport)
                assertEquals(2uL, syncReport?.pushedAcked)
                assertEquals(0uL, syncReport?.pushedRejected)
                assertEquals(0uL, syncReport?.outboxPending)
                assertEquals(0uL, repo1.outboxPendingCount())
                assertEquals(0uL, state1.uiState.value.outboxPending)
                assertEquals(true, server.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("value"))
                assertEquals(2L, server.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("revision"))
                assertTrue(repo1.getCachedAiGlobalEnabled().enabled)
                assertEquals(2uL, repo1.getCachedAiGlobalEnabled().revision)
                assertTrue(state1.uiState.value.aiGlobalPolicy.enabled)
                assertEquals(2uL, state1.uiState.value.aiGlobalPolicy.revision)

                val pushIdx = server.requests.indexOfFirst {
                    it.method == "POST" && it.target == "/v1/sync/push"
                }
                val putIdx = server.requests.indexOfFirst {
                    it.method == "PUT" && it.target == "/v1/config/ai.global_enabled"
                }
                assertTrue(pushIdx >= 0)
                assertTrue(putIdx > pushIdx)
            }

            TypicaRepository.open(dbPath, blobsDir).use { repo2 ->
                val state2 = TypicaWorkspaceState(repo2)
                state2.bootstrapColdStart()
                assertTrue(repo2.getCachedAiGlobalEnabled().enabled)
                assertEquals(2uL, repo2.getCachedAiGlobalEnabled().revision)
                assertTrue(state2.uiState.value.aiGlobalPolicy.enabled)
                assertEquals(2uL, state2.uiState.value.aiGlobalPolicy.revision)
                assertEquals(0uL, repo2.outboxPendingCount())
            }
        }
    }

    @Test
    fun concurrentConfigureSyncDuringPendingPolicyFlushIsSerializedAndBoundToOriginalEndpoint() = runBlocking {
        val root = tempFolder.newFolder("atomic-endpoint-flush-serialization")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        M13LoopbackMockServer().use { serverA ->
            M13LoopbackMockServer().use { serverB ->
                serverA.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, true, 5L)
                serverB.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, true, 5L)

                TypicaRepository.open(dbPath, blobsDir).use { repo ->
                    repo.configureSync(serverA.baseUrl, "pat_a")
                    val initialA = repo.getAiGlobalEnabled()
                    assertTrue(initialA.enabled)
                    assertEquals(5uL, initialA.revision)

                    repo.clearSyncConfiguration()
                    val offlineA = repo.setLocalAiGlobalEnabled(false, baseRevision = 5uL)
                    assertFalse(offlineA.enabled)
                    assertEquals(6uL, offlineA.revision)
                    assertEquals(1uL, repo.outboxPendingCount())

                    repo.configureSync(serverA.baseUrl, "pat_a")
                    val putStarted = CountDownLatch(1)
                    val putGate = CountDownLatch(1)
                    serverA.configPutRequestStarted = putStarted
                    serverA.configPutGate = putGate

                    val bRequestsBeforePut = serverB.requests.size
                    val flushError = java.util.concurrent.atomic.AtomicReference<Throwable?>(null)
                    val switchError = java.util.concurrent.atomic.AtomicReference<Throwable?>(null)
                    val switchDone = CountDownLatch(1)
                    var flushThread: Thread? = null
                    var switchThread: Thread? = null
                    try {
                        flushThread = thread(start = true) {
                            try {
                                repo.pushNow()
                            } catch (t: Throwable) {
                                flushError.set(t)
                            }
                        }
                        assertTrue(putStarted.await(2, TimeUnit.SECONDS))

                        switchThread = thread(start = true) {
                            try {
                                repo.configureSync(serverB.baseUrl, "pat_b")
                            } catch (t: Throwable) {
                                switchError.set(t)
                            } finally {
                                switchDone.countDown()
                            }
                        }
                        assertFalse(switchDone.await(50, TimeUnit.MILLISECONDS))
                    } finally {
                        putGate.countDown()
                        serverA.configPutRequestStarted = null
                        serverA.configPutGate = null
                    }
                    flushThread?.join(5_000L)
                    switchThread?.join(5_000L)
                    assertNull(flushError.get())
                    assertNull(switchError.get())
                    assertTrue(switchDone.await(2, TimeUnit.SECONDS))

                    assertEquals(false, serverA.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("value"))
                    assertEquals(6L, serverA.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("revision"))
                    val bNewRequests = serverB.requests.drop(bRequestsBeforePut)
                    assertFalse(bNewRequests.any { it.method == "PUT" && it.target.contains("/v1/config/") })
                    assertEquals(true, serverB.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("value"))
                    assertEquals(5L, serverB.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("revision"))
                    assertEquals(
                        TypicaRepository.normalizeEndpointCacheKey(serverB.baseUrl),
                        repo.currentActiveEndpointKey(),
                    )

                    repo.configureSync(serverA.baseUrl, "pat_a")
                    assertEquals(0uL, repo.outboxPendingCount())
                    assertFalse(repo.getCachedAiGlobalEnabled().enabled)
                    assertEquals(6uL, repo.getCachedAiGlobalEnabled().revision)

                    repo.clearSyncConfiguration()
                    repo.setLocalAiGlobalEnabled(true, baseRevision = 6uL)
                    assertEquals(1uL, repo.outboxPendingCount())

                    serverA.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, false, 7L)
                    serverB.setConfig(TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY, true, 7L)

                    repo.configureSync(serverA.baseUrl, "pat_a")
                    val getStarted = CountDownLatch(1)
                    val getGate = CountDownLatch(1)
                    serverA.configGetRequestStarted = getStarted
                    serverA.configGetGate = getGate

                    val bRequestsBeforeConflict = serverB.requests.size
                    val conflictFlushError = java.util.concurrent.atomic.AtomicReference<Throwable?>(null)
                    val conflictSwitchError = java.util.concurrent.atomic.AtomicReference<Throwable?>(null)
                    val conflictSwitchDone = CountDownLatch(1)
                    var conflictFlushThread: Thread? = null
                    var conflictSwitchThread: Thread? = null
                    try {
                        conflictFlushThread = thread(start = true) {
                            try {
                                repo.pushNow()
                            } catch (t: Throwable) {
                                conflictFlushError.set(t)
                            }
                        }
                        assertTrue(getStarted.await(2, TimeUnit.SECONDS))

                        conflictSwitchThread = thread(start = true) {
                            try {
                                repo.configureSync(serverB.baseUrl, "pat_b")
                            } catch (t: Throwable) {
                                conflictSwitchError.set(t)
                            } finally {
                                conflictSwitchDone.countDown()
                            }
                        }
                        assertFalse(conflictSwitchDone.await(50, TimeUnit.MILLISECONDS))
                    } finally {
                        getGate.countDown()
                        serverA.configGetRequestStarted = null
                        serverA.configGetGate = null
                    }
                    conflictFlushThread?.join(5_000L)
                    conflictSwitchThread?.join(5_000L)
                    assertNull(conflictFlushError.get())
                    assertNull(conflictSwitchError.get())
                    assertTrue(conflictSwitchDone.await(2, TimeUnit.SECONDS))

                    val bConflictRequests = serverB.requests.drop(bRequestsBeforeConflict)
                    assertFalse(bConflictRequests.any { it.method == "PUT" && it.target.contains("/v1/config/") })
                    assertFalse(bConflictRequests.any { it.method == "GET" && it.target.contains("/v1/config/") })
                    assertEquals(true, serverB.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("value"))
                    assertEquals(7L, serverB.configs[TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY]?.get("revision"))

                    repo.configureSync(serverA.baseUrl, "pat_a")
                    assertEquals(0uL, repo.outboxPendingCount())
                    assertFalse(repo.getCachedAiGlobalEnabled().enabled)
                    assertEquals(7uL, repo.getCachedAiGlobalEnabled().revision)
                }
            }
        }
    }
}

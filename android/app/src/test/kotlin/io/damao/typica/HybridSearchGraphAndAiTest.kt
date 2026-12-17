package io.damao.typica

import io.damao.typica.data.GraphSource
import io.damao.typica.data.JsonValue
import io.damao.typica.data.SearchMode
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import io.damao.typica.data.VaultIsolationException
import io.damao.typica.state.AdaptiveLayoutMode
import io.damao.typica.state.CompactRoute
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.state.WindowGeometry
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
import uniffi.typica_ffi.FfiItemKind
import uniffi.typica_ffi.FfiLinkType
import uniffi.typica_ffi.FfiRemoteSearchMode
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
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
    val seededSyncItems = CopyOnWriteArrayList<Map<String, Any?>>()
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

                parsed.method == "GET" && pathOnly == "/v1/sync/delta" -> {
                    syncDeltaRequestStarted?.countDown()
                    syncDeltaGate?.await(5, TimeUnit.SECONDS)
                    val sinceSeq = parsed.target.substringAfter("since_seq=", "0").substringBefore('&').toIntOrNull() ?: 0
                    val deltaItems = seededSyncItems.filter { (it["seq"] as Int) > sinceSeq }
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
                                "config" to emptyList<Any>(),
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

    private fun writeJson(output: OutputStream, status: Int, json: String) {
        val bytes = json.toByteArray(StandardCharsets.UTF_8)
        val statusText = when (status) {
            200 -> "OK"
            404 -> "Not Found"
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
}

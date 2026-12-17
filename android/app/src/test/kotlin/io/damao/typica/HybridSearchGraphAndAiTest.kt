package io.damao.typica

import io.damao.typica.data.GraphSource
import io.damao.typica.data.SearchMode
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import io.damao.typica.data.VaultIsolationException
import io.damao.typica.state.AdaptiveLayoutMode
import io.damao.typica.state.CompactRoute
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.state.WindowGeometry
import kotlinx.coroutines.runBlocking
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
import java.util.concurrent.atomic.AtomicBoolean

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
    var failAllWithStatus: Int? = null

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
                    val status = aiStatuses[itemId]
                    if (status == null) {
                        writeJson(output, 404, "{\"error\":\"Item not found\"}")
                    } else {
                        writeJson(output, 200, TypicaJsonCodec.encodeObject(status, pretty = false))
                    }
                }

                parsed.method == "POST" && pathOnly.startsWith("/v1/ai/reindex/") -> {
                    val itemId = pathOnly.removePrefix("/v1/ai/reindex/")
                    val res = aiReindexResponses[itemId]
                    if (res == null) {
                        writeJson(output, 404, "{\"error\":\"Item not found\"}")
                    } else {
                        writeJson(output, 200, TypicaJsonCodec.encodeObject(res, pretty = false))
                    }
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
                val source = repo.createItem(
                    id = "g-source",
                    title = "Source Guide",
                    content = "Links to [[g-target]] and ![[g-json]]",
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

                state.setGraphFolderFilter(null)
                state.setGraphSource(GraphSource.LOCAL)
                state.selectGraphNode(target.item.id)
                assertEquals(target.item.id, state.uiState.value.selectedGraphNodeId)
                state.openGraphNodeInEditor(target.item.id)
                assertFalse(state.uiState.value.isGraphVisible)
                assertEquals(target.item.id, state.uiState.value.selectedItemId)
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
}

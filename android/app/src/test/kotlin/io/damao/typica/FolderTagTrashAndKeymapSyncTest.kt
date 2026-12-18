package io.damao.typica

import io.damao.typica.data.JsonValue
import io.damao.typica.data.SearchMode
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import io.damao.typica.editor.AndroidKeymapBridge
import io.damao.typica.editor.HardwareKeyInput
import io.damao.typica.editor.TextBufferState
import io.damao.typica.settings.ThemeStudioController
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.ui.editor.KeymapInvocationDispatcher
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.typica_ffi.FfiConfigEntry
import uniffi.typica_ffi.FfiEncryptionMode
import uniffi.typica_ffi.FfiFolderAiPolicy
import uniffi.typica_ffi.FfiFolderPatch
import uniffi.typica_ffi.FfiKeymapMode
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.URLDecoder
import java.nio.charset.StandardCharsets
import java.security.MessageDigest
import java.util.Base64
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

private class KeymapSyncLoopbackServer : AutoCloseable {
    private val serverSocket = ServerSocket(0, 16, InetAddress.getLoopbackAddress())
    private val running = AtomicBoolean(true)
    private val syncSeq = AtomicInteger(0)
    private val configs = ConcurrentHashMap<String, MutableMap<String, Any?>>()
    private val syncConfigEvents = CopyOnWriteArrayList<Map<String, Any?>>()
    private val syncItemEvents = CopyOnWriteArrayList<Map<String, Any?>>()
    private val wsClients = CopyOnWriteArrayList<OutputStream>()
    val pushedItemPayloads = ConcurrentHashMap<String, Map<String, Any?>>()
    val recordedRequests = CopyOnWriteArrayList<String>()

    val baseUrl: String
        get() = "http://127.0.0.1:${serverSocket.localPort}"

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

    fun setConfig(key: String, value: Any?, revision: Long, updatedAt: Long = 1_700_000_000_000L + revision) {
        configs[key] = linkedMapOf(
            "key" to key,
            "value" to value,
            "revision" to revision,
            "updated_at" to updatedAt,
        )
    }

    fun seedSyncConfig(key: String, value: Any?, revision: Long, updatedAt: Long = 1_700_000_000_000L + revision): Int {
        val seq = syncSeq.incrementAndGet()
        setConfig(key, value, revision, updatedAt)
        syncConfigEvents.add(
            linkedMapOf(
                "key" to key,
                "value" to value,
                "revision" to revision,
                "updated_at" to updatedAt,
                "seq" to seq,
            )
        )
        return seq
    }

    fun seedSyncItem(
        id: String,
        title: String,
        contentInline: String?,
        revision: Long,
        updatedAt: Long,
        deletedAt: Long?,
        encryptionMode: String = "none",
        encryptionMeta: Map<String, Any?>? = null,
    ): Int {
        val seq = syncSeq.incrementAndGet()
        syncItemEvents.add(
            linkedMapOf(
                "id" to id,
                "folder_id" to null,
                "kind" to "markdown",
                "mime_type" to "text/markdown",
                "title" to title,
                "content_inline" to contentInline,
                "blob_sha256" to null,
                "byte_size" to (contentInline?.toByteArray(StandardCharsets.UTF_8)?.size ?: 0),
                "metadata" to emptyMap<String, Any>(),
                "extracted_text" to null,
                "encryption_mode" to encryptionMode,
                "encryption_meta" to encryptionMeta,
                "ai_index_status" to "pending",
                "revision" to revision,
                "pinned" to false,
                "created_at" to updatedAt,
                "updated_at" to updatedAt,
                "deleted_at" to deletedAt,
                "seq" to seq,
            )
        )
        return seq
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

    fun broadcastWsConfigUpsert(seq: Int, key: String) {
        val payload = "{\"seq\":$seq,\"entity_type\":\"config\",\"entity_id\":\"$key\",\"op\":\"upsert\"}"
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
                parsed.method == "GET" && pathOnly.startsWith("/v1/config/") -> {
                    val rawKey = pathOnly.removePrefix("/v1/config/")
                    val key = URLDecoder.decode(rawKey, StandardCharsets.UTF_8.name())
                    val entry = configs[key]
                    if (entry == null) {
                        writeJsonResponse(output, 404, "{\"error\":\"Config entry not found\"}")
                    } else {
                        writeJsonResponse(output, 200, encodeConfigEntryJson(entry))
                    }
                }

                parsed.method == "PUT" && pathOnly.startsWith("/v1/config/") -> {
                    val rawKey = pathOnly.removePrefix("/v1/config/")
                    val key = URLDecoder.decode(rawKey, StandardCharsets.UTF_8.name())
                    val reqObj = TypicaJsonCodec.parseObjectOrNull(parsed.body.toString(StandardCharsets.UTF_8))
                    if (reqObj == null || !reqObj.containsKey("value")) {
                        writeJsonResponse(output, 400, "{\"error\":\"Config value is required\"}")
                    } else {
                        val incomingValue = unwrapJsonValue(reqObj["value"])
                        val baseRev = TypicaJsonCodec.asLong(reqObj["base_revision"])
                        val existing = configs[key]
                        if (existing == null) {
                            if (baseRev != null) {
                                writeJsonResponse(output, 409, "{\"error\":\"Config entry not found for base_revision\"}")
                            } else {
                                val created = linkedMapOf<String, Any?>(
                                    "key" to key,
                                    "value" to incomingValue,
                                    "revision" to 1L,
                                    "updated_at" to 1_700_000_000_001L,
                                )
                                configs[key] = created
                                writeJsonResponse(output, 200, encodeConfigEntryJson(created))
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
                                writeJsonResponse(output, 409, conflictPayload)
                            } else {
                                val nextRev = currentRev + 1L
                                val updated = linkedMapOf<String, Any?>(
                                    "key" to key,
                                    "value" to incomingValue,
                                    "revision" to nextRev,
                                    "updated_at" to 1_700_000_000_000L + nextRev,
                                )
                                configs[key] = updated
                                writeJsonResponse(output, 200, encodeConfigEntryJson(updated))
                            }
                        }
                    }
                }

                parsed.method == "GET" && pathOnly == "/v1/sync/delta" -> {
                    val sinceSeq = parsed.target.substringAfter("since_seq=", "0").substringBefore('&').toIntOrNull() ?: 0
                    val deltaItems = syncItemEvents.filter { (it["seq"] as Int) > sinceSeq }
                    val deltaConfigs = syncConfigEvents.filter { (it["seq"] as Int) > sinceSeq }
                    val itemEntries = deltaItems.map { item ->
                        mapOf(
                            "seq" to item["seq"],
                            "entity_type" to "item",
                            "entity_id" to item["id"],
                            "op" to "upsert",
                            "created_at" to item["updated_at"],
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
                    val entitiesItems = deltaItems.map { item ->
                        val flat = linkedMapOf<String, Any?>()
                        for ((k, v) in item) {
                            if (k != "seq") {
                                flat[k] = v
                            }
                        }
                        flat["tags"] = emptyList<Any>()
                        flat["backlinks"] = emptyList<Any>()
                        flat
                    }
                    val entitiesConfigs = deltaConfigs.map { cfg ->
                        mapOf(
                            "key" to cfg["key"],
                            "value" to cfg["value"],
                            "revision" to cfg["revision"],
                            "updated_at" to cfg["updated_at"],
                        )
                    }
                    val json = TypicaJsonCodec.encodeObject(
                        mapOf(
                            "since_seq" to sinceSeq,
                            "latest_seq" to syncSeq.get(),
                            "has_more" to false,
                            "entries" to (itemEntries + configEntries),
                            "entities" to mapOf(
                                "items" to entitiesItems,
                                "folders" to emptyList<Any>(),
                                "tags" to emptyList<Any>(),
                                "config" to entitiesConfigs,
                            ),
                        ),
                        pretty = false,
                    )
                    writeJsonResponse(output, 200, json)
                }

                parsed.method == "POST" && pathOnly == "/v1/sync/push" -> {
                    val pushObj = TypicaJsonCodec.parseObjectOrNull(parsed.body.toString(StandardCharsets.UTF_8)) ?: emptyMap()
                    val mutations = (pushObj["mutations"] as? JsonValue.Array)?.elements.orEmpty()
                    val applied = mutableListOf<Map<String, Any?>>()
                    for (mut in mutations) {
                        val mObj = (mut as? JsonValue.Object)?.entries ?: continue
                        val clientMutationId = TypicaJsonCodec.asString(mObj["client_mutation_id"]).orEmpty()
                        val entityType = TypicaJsonCodec.asString(mObj["entity_type"]).orEmpty()
                        val entityId = TypicaJsonCodec.asString(mObj["entity_id"]).orEmpty()
                        val op = TypicaJsonCodec.asString(mObj["op"]).orEmpty()
                        val seq = syncSeq.incrementAndGet()
                        if (entityType == "config" && entityId.isNotBlank()) {
                            val dataObj = (mObj["data"] as? JsonValue.Object)?.entries
                            val valJson = dataObj?.get("value") ?: dataObj?.get("value_json")
                            val rawVal = if (valJson != null) unwrapJsonValue(valJson) else null
                            setConfig(entityId, rawVal, ((configs[entityId]?.get("revision") as? Number)?.toLong() ?: 0L) + 1L)
                        } else if (entityType == "item" && entityId.isNotBlank()) {
                            val dataObj = (mObj["data"] as? JsonValue.Object)?.entries
                            if (dataObj != null) {
                                pushedItemPayloads[entityId] = dataObj.mapValues { (_, v) -> unwrapJsonValue(v) }
                            }
                        }
                        applied.add(
                            mapOf(
                                "client_mutation_id" to clientMutationId,
                                "entity_type" to entityType,
                                "entity_id" to entityId,
                                "op" to op,
                                "seq" to seq,
                                "status" to "applied",
                            )
                        )
                    }
                    val results = applied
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

                else -> writeJsonResponse(output, 404, "{\"error\":\"Not found\"}")
            }
        }
    }

    private fun encodeConfigEntryJson(entry: Map<String, Any?>): String {
        return TypicaJsonCodec.encodeObject(
            mapOf(
                "key" to entry["key"],
                "value" to entry["value"],
                "revision" to entry["revision"],
                "updated_at" to entry["updated_at"],
            ),
            pretty = false,
        )
    }

    private fun unwrapJsonValue(value: JsonValue?): Any? {
        return when (value) {
            null, JsonValue.Null -> null
            is JsonValue.Bool -> value.value
            is JsonValue.Str -> value.value
            is JsonValue.Num -> value.raw.toLongOrNull() ?: value.raw.toDoubleOrNull() ?: value.raw
            is JsonValue.Array -> value.elements.map { unwrapJsonValue(it) }
            is JsonValue.Object -> value.entries.mapValues { (_, v) -> unwrapJsonValue(v) }
        }
    }

    private data class ParsedHttpRequest(
        val method: String,
        val target: String,
        val headers: Map<String, String>,
        val body: ByteArray,
    )

    private fun readHttpRequest(input: InputStream): ParsedHttpRequest? {
        val headerBytes = ByteArrayOutputStream()
        var matched = 0
        while (true) {
            val b = input.read()
            if (b == -1) {
                return null
            }
            headerBytes.write(b)
            matched = when {
                (matched == 0 || matched == 2) && b == '\r'.code -> matched + 1
                (matched == 1 || matched == 3) && b == '\n'.code -> matched + 1
                b == '\r'.code -> 1
                else -> 0
            }
            if (matched == 4) {
                break
            }
        }
        val headerText = headerBytes.toByteArray().toString(StandardCharsets.ISO_8859_1)
        val lines = headerText.split("\r\n").filter { it.isNotEmpty() }
        if (lines.isEmpty()) {
            return null
        }
        val parts = lines.first().split(" ")
        if (parts.size < 2) {
            return null
        }
        val headers = linkedMapOf<String, String>()
        for (line in lines.drop(1)) {
            val idx = line.indexOf(':')
            if (idx > 0) {
                headers[line.substring(0, idx).trim().lowercase()] = line.substring(idx + 1).trim()
            }
        }
        val contentLength = headers["content-length"]?.toIntOrNull() ?: 0
        val body = if (contentLength > 0) {
            val buf = ByteArray(contentLength)
            var off = 0
            while (off < contentLength) {
                val read = input.read(buf, off, contentLength - off)
                if (read <= 0) break
                off += read
            }
            buf.copyOf(off)
        } else {
            ByteArray(0)
        }
        return ParsedHttpRequest(
            method = parts[0],
            target = parts[1],
            headers = headers,
            body = body,
        )
    }

    private fun writeJsonResponse(output: OutputStream, status: Int, json: String) {
        val bytes = json.toByteArray(StandardCharsets.UTF_8)
        val reason = when (status) {
            200 -> "OK"
            400 -> "Bad Request"
            404 -> "Not Found"
            409 -> "Conflict"
            else -> "Error"
        }
        val head = "HTTP/1.1 $status $reason\r\n" +
            "Content-Type: application/json\r\n" +
            "Content-Length: ${bytes.size}\r\n" +
            "Connection: close\r\n\r\n"
        output.write(head.toByteArray(StandardCharsets.US_ASCII))
        output.write(bytes)
        output.flush()
    }

    private fun computeWsAccept(clientKey: String): String {
        val magic = "${clientKey.trim()}258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        val digest = MessageDigest.getInstance("SHA-1").digest(magic.toByteArray(StandardCharsets.US_ASCII))
        return Base64.getEncoder().encodeToString(digest)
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
            else -> {
                out.write(127)
                val len = payload.size.toLong()
                for (shift in 56 downTo 0 step 8) {
                    out.write(((len ushr shift) and 0xFF).toInt())
                }
            }
        }
        out.write(payload)
        return out.toByteArray()
    }

    override fun close() {
        running.set(false)
        for (out in wsClients) {
            runCatching { out.close() }
        }
        wsClients.clear()
        runCatching { serverSocket.close() }
        acceptThread.join(1_000L)
    }
}

class FolderTagTrashAndKeymapSyncTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun folderUpdateMoveAiPolicyVaultIsolationAndDelete() {
        val blobsDir = tempFolder.newFolder("blobs-folder-ops").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val root = requireNotNull(state.createFolder("Root"))
                val child = requireNotNull(state.createFolder("Notes", parentId = root.id))
                val secondParent = requireNotNull(state.createFolder("Archive"))
                assertEquals(FfiFolderAiPolicy.INHERIT, child.aiIndexPolicy)

                val updated = state.updateFolder(
                    id = child.id,
                    patch = FfiFolderPatch(
                        name = "Research Notes",
                        parentId = secondParent.id,
                        clearParent = false,
                        icon = "book",
                        clearIcon = false,
                        sortOrder = 42L,
                        aiIndexPolicy = FfiFolderAiPolicy.ENABLED,
                    ),
                )
                requireNotNull(updated)
                assertEquals("Research Notes", updated.name)
                assertEquals(secondParent.id, updated.parentId)
                assertEquals("book", updated.icon)
                assertEquals(42L, updated.sortOrder)
                assertEquals(FfiFolderAiPolicy.ENABLED, updated.aiIndexPolicy)
                assertTrue(
                    state.uiState.value.folders.any {
                        it.id == child.id && it.name == "Research Notes" && it.aiIndexPolicy == FfiFolderAiPolicy.ENABLED
                    }
                )

                val cleared = state.updateFolder(
                    id = child.id,
                    patch = FfiFolderPatch(
                        name = null,
                        parentId = null,
                        clearParent = true,
                        icon = null,
                        clearIcon = true,
                        sortOrder = null,
                        aiIndexPolicy = FfiFolderAiPolicy.DISABLED,
                    ),
                )
                requireNotNull(cleared)
                assertNull(cleared.parentId)
                assertNull(cleared.icon)
                assertEquals(FfiFolderAiPolicy.DISABLED, cleared.aiIndexPolicy)

                val sub = requireNotNull(state.createFolder("Sub", parentId = root.id))
                val validForRoot = state.validParentFolders(root.id).map { it.id }.toSet()
                assertFalse(root.id in validForRoot)
                assertFalse(sub.id in validForRoot)
                assertTrue(secondParent.id in validForRoot)

                state.setupVault("vault-pass-123")
                val vaultFolder = requireNotNull(state.createFolder("Vault", isVault = true))
                val plainParent = requireNotNull(state.createFolder("PlainParent"))
                state.createNote(title = "Plain Note", content = "unencrypted", folderId = plainParent.id)

                val illegalMove = state.updateFolder(
                    id = plainParent.id,
                    patch = FfiFolderPatch(
                        name = null,
                        parentId = vaultFolder.id,
                        clearParent = false,
                        icon = null,
                        clearIcon = false,
                        sortOrder = null,
                        aiIndexPolicy = null,
                    ),
                )
                assertNull(illegalMove)
                assertNotNull(state.uiState.value.lastError)

                assertTrue(state.deleteFolder(child.id, permanent = false))
                assertFalse(state.uiState.value.folders.any { it.id == child.id })
                assertTrue(repo.listFolders(includeDeleted = true).any { it.id == child.id && it.deletedAt != null })

                assertTrue(state.deleteFolder(child.id, permanent = true))
                assertFalse(repo.listFolders(includeDeleted = true).any { it.id == child.id })
            }
        }
    }

    @Test
    fun tagLifecycleItemAssignmentDraftFlushAndWorkspaceDeleteRefresh() {
        val blobsDir = tempFolder.newFolder("blobs-tag-ops").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val folder = requireNotNull(state.createFolder("Work"))
                val tag = requireNotNull(state.createTag("research/ml", "#2563EB"))
                assertEquals("#2563EB", tag.color)
                assertTrue(state.uiState.value.tags.any { it.id == tag.id })

                val note = requireNotNull(state.createNote(title = "Note A", content = "Initial"))
                state.selectItem(note.item.id)
                val initialRev = note.item.revision

                state.updateEditorTitle("Unsaved Title")
                state.updateEditorContent("Unsaved Content", 15, 15)
                assertTrue(state.uiState.value.editorDraft.isDirty)

                assertFalse(state.addTagToSelectedItem("   "))
                assertTrue(state.uiState.value.editorDraft.isDirty)
                assertEquals(initialRev, state.uiState.value.selectedItemDetail?.item?.revision)
                assertEquals("Unsaved Title", state.uiState.value.editorDraft.title)
                assertEquals("Unsaved Content", state.uiState.value.editorDraft.content)

                assertTrue(state.addTagToSelectedItem("research/ml"))
                assertFalse(state.uiState.value.editorDraft.isDirty)
                assertEquals("Unsaved Title", state.uiState.value.selectedItemDetail?.item?.title)
                assertEquals("Unsaved Content", state.uiState.value.selectedItemDetail?.item?.contentInline)
                assertTrue(state.uiState.value.selectedItemDetail?.tags?.any { it.name == "research/ml" } == true)

                state.updateEditorContent("Updated Before Folder Move", 26, 26)
                assertTrue(state.uiState.value.editorDraft.isDirty)
                assertTrue(state.moveSelectedItemToFolder(folder.id))
                assertFalse(state.uiState.value.editorDraft.isDirty)
                assertEquals(folder.id, state.uiState.value.selectedItemDetail?.item?.folderId)
                assertEquals("Updated Before Folder Move", state.uiState.value.selectedItemDetail?.item?.contentInline)

                assertTrue(state.addTagToSelectedItem("focus"))
                assertTrue(state.uiState.value.selectedItemDetail?.tags?.any { it.name == "focus" } == true)
                assertTrue(state.removeTagFromSelectedItem("focus"))
                assertFalse(state.uiState.value.selectedItemDetail?.tags?.any { it.name == "focus" } == true)

                state.selectTag("research/ml")
                assertEquals("research/ml", state.uiState.value.selectedTagName)
                assertEquals(1, state.uiState.value.items.size)

                assertTrue(state.deleteTag(tag.id, permanent = false))
                assertFalse(state.uiState.value.tags.any { it.id == tag.id })
                assertNull(state.uiState.value.selectedTagName)
                assertFalse(state.uiState.value.selectedItemDetail?.tags?.any { it.id == tag.id } == true)
                assertTrue(repo.listTags(includeDeleted = true).any { it.id == tag.id && it.deletedAt != null })

                assertTrue(state.deleteTag(tag.id, permanent = true))
                assertFalse(repo.listTags(includeDeleted = true).any { it.id == tag.id })
            }
        }
    }

    @Test
    fun trashBrowsingSearchIsolationRestoreAndPurgeWorkEndToEnd() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-trash-ops").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val activeNote = requireNotNull(state.createNote(title = "Active Keep", content = "alpha keyword"))
                val trashedNote = requireNotNull(state.createNote(title = "Trash Target", content = "alpha keyword"))
                val trashFolder = requireNotNull(state.createFolder("OldFolder"))
                val trashTag = requireNotNull(state.createTag("old-tag"))

                state.selectItem(trashedNote.item.id)
                state.updateEditorContent("Edited alpha before trash", 25, 25)
                state.deleteSelectedItem(permanent = false)
                assertEquals("Edited alpha before trash", repo.getItem(trashedNote.item.id)?.item?.contentInline)
                assertNotNull(repo.getItem(trashedNote.item.id)?.item?.deletedAt)

                state.selectItem(activeNote.item.id)
                state.updateSearchQuery("alpha")
                assertEquals(listOf(activeNote.item.id), state.uiState.value.searchHits.map { it.itemId })

                state.updateEditorTitle("Dirty Active Title")
                state.updateEditorContent("Dirty Active Body", 17, 17)
                assertTrue(state.uiState.value.editorDraft.isDirty)

                state.selectTrash()
                assertTrue(state.uiState.value.trashOnly)
                assertEquals("", state.uiState.value.searchQuery)
                assertTrue(state.uiState.value.searchHits.isEmpty())
                assertEquals(listOf(trashedNote.item.id), state.uiState.value.items.map { it.id })

                state.updateSearchQuery("alpha")
                assertEquals(listOf(trashedNote.item.id), state.uiState.value.searchHits.map { it.itemId })
                val hybridTrashResult = state.searchNow("alpha", SearchMode.HYBRID)
                assertEquals(listOf(trashedNote.item.id), hybridTrashResult?.hits?.map { it.itemId })
                assertEquals(listOf(trashedNote.item.id), state.uiState.value.searchHits.map { it.itemId })
                assertFalse(state.uiState.value.isSearchingRemote)
                state.updateSearchQuery("")

                val restoredNonSelected = state.restoreTrashedItem(trashedNote.item.id)
                assertNotNull(restoredNonSelected)
                assertNull(restoredNonSelected?.item?.deletedAt)
                assertEquals(activeNote.item.id, state.uiState.value.selectedItemId)
                assertEquals("Dirty Active Title", state.uiState.value.editorDraft.title)
                assertEquals("Dirty Active Body", state.uiState.value.editorDraft.content)
                assertTrue(state.saveCurrentDraft())

                assertTrue(state.deleteItem(trashedNote.item.id, permanent = false))
                state.selectTrash()
                state.selectItem(trashedNote.item.id)
                assertNotNull(state.uiState.value.selectedItemDetail?.item?.deletedAt)
                assertTrue(state.uiState.value.editorDraft.isReadOnly)

                state.updateEditorTitle("Should Be Ignored")
                state.updateEditorContent("Should Be Ignored Body", 22, 22)
                assertEquals("Trash Target", state.uiState.value.editorDraft.title)
                assertEquals("Edited alpha before trash", state.uiState.value.editorDraft.content)
                assertFalse(state.uiState.value.editorDraft.isDirty)
                assertTrue(state.saveCurrentDraft())

                state.selectItem(activeNote.item.id)
                assertEquals(activeNote.item.id, state.uiState.value.selectedItemId)
                assertFalse(state.uiState.value.editorDraft.isReadOnly)

                state.selectTrash()
                state.selectItem(trashedNote.item.id)
                val restoredSelected = state.restoreTrashedItem(trashedNote.item.id)
                assertNotNull(restoredSelected)
                assertNull(restoredSelected?.item?.deletedAt)
                assertEquals(trashedNote.item.id, state.uiState.value.selectedItemId)
                assertNull(state.uiState.value.selectedItemDetail?.item?.deletedAt)
                assertFalse(state.uiState.value.editorDraft.isReadOnly)
                assertEquals(restoredSelected?.item?.revision, state.uiState.value.editorDraft.baseRevision)

                assertNull(state.restoreTrashedItem("missing-item-id"))
                assertNotNull(state.uiState.value.lastError)

                assertTrue(state.deleteItem(trashedNote.item.id, permanent = false))
                assertTrue(state.deleteFolder(trashFolder.id, permanent = false))
                assertTrue(state.deleteTag(trashTag.id, permanent = false))

                state.selectTrash()
                assertEquals(1, state.uiState.value.items.size)
                assertEquals(1, state.uiState.value.deletedFolders.size)
                assertEquals(1, state.uiState.value.deletedTags.size)

                assertTrue(state.purgeTrash())
                assertTrue(state.uiState.value.items.isEmpty())
                assertTrue(state.uiState.value.deletedFolders.isEmpty())
                assertTrue(state.uiState.value.deletedTags.isEmpty())
                assertNull(repo.getItem(trashedNote.item.id))
                assertFalse(repo.listFolders(includeDeleted = true).any { it.id == trashFolder.id })
                assertFalse(repo.listTags(includeDeleted = true).any { it.id == trashTag.id })
            }
        }
    }

    @Test
    fun keymapValidationSyncConflictOfflineFallbackAndLiveBridgeApplication() = runBlocking {
        val dir = tempFolder.newFolder("keymap-sync")
        val dbPath = File(dir, "typica.db").absolutePath
        val blobsDir = File(dir, "blobs").absolutePath

        val validOverrides =
            "{\"version\":1,\"imeAutoSwitch\":true,\"disabled\":[],\"global\":[{\"keys\":\"Ctrl+Alt+t\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"Typica\",\"url\":\"https://typica.dev\"}}],\"presets\":{\"default\":{\"bindings\":[]},\"vim\":{\"normal\":[]},\"emacs\":{\"bindings\":[]}}}"
        val bridge = AndroidKeymapBridge()
        try {
            TypicaRepository.open(dbPath, blobsDir).use { repo ->
                repo.validateKeymapOverridesJson(validOverrides)
                assertTrue(runCatching { repo.validateKeymapOverridesJson("{not-json") }.isFailure)
                assertTrue(
                    runCatching {
                        repo.validateKeymapOverridesJson("{\"version\":1,\"global\":[{\"keys\":\"Cmd+k\",\"command\":\"unknown.cmd\"}]}")
                    }.isFailure
                )

                TypicaWorkspaceState(repo).use { state ->
                    state.bootstrapColdStart()
                    state.bindKeymapBridge(bridge)

                    val savedOfflineMode = state.saveKeymapModeNow(FfiKeymapMode.VIM)
                    assertEquals(FfiKeymapMode.VIM, savedOfflineMode)
                    assertEquals(FfiKeymapMode.VIM, state.uiState.value.keymapMode)
                    assertEquals(FfiKeymapMode.VIM, bridge.keymapMode)
                    assertTrue(state.uiState.value.keymapConfigIsCachedFallback)
                    assertTrue(state.uiState.value.outboxPending >= 1uL)

                    val savedOfflineOverrides = state.saveKeymapOverridesNow(validOverrides)
                    assertNotNull(savedOfflineOverrides)
                    assertEquals(FfiKeymapMode.VIM, bridge.keymapMode)
                    assertNotNull(bridge.overridesJson)
                    val offlineHit = bridge.processKey(HardwareKeyInput("t", ctrl = true, alt = true), hasActiveComposition = false)
                    assertTrue(offlineHit.consumed)
                    assertEquals(listOf("editor.insert_link"), offlineHit.commands)
                    val bufAfterOverride = KeymapInvocationDispatcher.dispatch(TextBufferState("", 0), offlineHit)
                    assertEquals("[Typica](https://typica.dev)", bufAfterOverride.text)

                    KeymapSyncLoopbackServer().use { server ->
                        server.setConfig("keymap.mode", "emacs", revision = 2L, updatedAt = 2_000L)
                        server.setConfig(
                            "keymap.overrides",
                            mapOf(
                                "version" to 1,
                                "imeAutoSwitch" to true,
                                "disabled" to emptyList<Any>(),
                                "global" to listOf(
                                    mapOf(
                                        "keys" to "Ctrl+Alt+m",
                                        "command" to "editor.insert_link",
                                        "args" to mapOf("text" to "Synced", "url" to "https://sync.typica.dev"),
                                    )
                                ),
                                "presets" to mapOf(
                                    "default" to mapOf("bindings" to emptyList<Any>()),
                                    "vim" to mapOf("normal" to emptyList<Any>()),
                                    "emacs" to mapOf("bindings" to emptyList<Any>()),
                                ),
                            ),
                            revision = 4L,
                            updatedAt = 2_001L,
                        )
                        state.configureSync(server.baseUrl, "pat_keymap", "android-keymap")

                        state.fetchRemoteKeymapConfigNow()
                        assertEquals(FfiKeymapMode.EMACS, state.uiState.value.keymapMode)
                        assertEquals(2uL, state.uiState.value.keymapModeEntry?.revision)
                        assertEquals(4uL, state.uiState.value.keymapOverridesEntry?.revision)
                        assertFalse(state.uiState.value.keymapConfigIsCachedFallback)
                        assertNull(state.uiState.value.keymapConfigError)
                        assertEquals(FfiKeymapMode.EMACS, bridge.keymapMode)

                        val remoteHit = bridge.processKey(HardwareKeyInput("m", ctrl = true, alt = true), hasActiveComposition = false)
                        assertTrue(remoteHit.consumed)
                        assertEquals(listOf("editor.insert_link"), remoteHit.commands)
                        val remoteBuf = KeymapInvocationDispatcher.dispatch(TextBufferState("", 0), remoteHit)
                        assertEquals("[Synced](https://sync.typica.dev)", remoteBuf.text)

                        server.setConfig("keymap.overrides", mapOf("version" to 1), revision = 5L, updatedAt = 3_000L)
                        val conflictSave = state.saveKeymapOverridesNow(validOverrides, baseRevision = 4uL)
                        assertNull(conflictSave)
                        assertNotNull(state.uiState.value.keymapConfigConflict)
                        assertNotNull(state.uiState.value.keymapConfigError)
                        assertFalse(state.uiState.value.isSavingKeymapConfig)

                        state.fetchRemoteKeymapConfigNow()
                        assertNull(state.uiState.value.keymapConfigConflict)
                        assertEquals(5uL, state.uiState.value.keymapOverridesEntry?.revision)

                        val studio = ThemeStudioController(state)
                        studio.updateKeymapOverridesDraft("{invalid")
                        assertFalse(studio.state.value.keymapOverridesIsValid)
                        assertNotNull(studio.state.value.keymapOverridesValidationError)
                        assertFalse(studio.saveKeymapOverrides())

                        studio.updateKeymapOverridesDraft(validOverrides)
                        assertTrue(studio.state.value.keymapOverridesIsValid)
                        assertTrue(studio.saveKeymapOverrides())
                        assertEquals(6uL, state.uiState.value.keymapOverridesEntry?.revision)
                        assertNull(state.uiState.value.keymapConfigConflict)

                        val conflictDraft =
                            "{\"version\":1,\"imeAutoSwitch\":false,\"disabled\":[],\"global\":[{\"keys\":\"Ctrl+Alt+k\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"ConflictDraft\",\"url\":\"https://conflict.typica.dev\"}}],\"presets\":{\"default\":{\"bindings\":[]},\"vim\":{\"normal\":[]},\"emacs\":{\"bindings\":[]}}}"
                        studio.updateKeymapOverridesDraft(conflictDraft)
                        server.setConfig("keymap.overrides", mapOf("version" to 1), revision = 9L, updatedAt = 4_000L)
                        assertFalse(studio.saveKeymapOverrides())
                        assertEquals(conflictDraft, studio.state.value.keymapOverridesDraft)
                        assertNotNull(studio.state.value.validationError)
                    }

                    state.fetchRemoteKeymapConfigNow()
                    assertTrue(state.uiState.value.keymapConfigIsCachedFallback)
                    assertNull(state.uiState.value.keymapConfigError)
                    assertNotNull(state.uiState.value.keymapConfigStatusMessage)
                    assertNotNull(state.uiState.value.keymapOverridesJson)
                }
            }
        } finally {
            bridge.close()
        }
    }

    @Test
    fun watchSyncOnceAppliesRemoteKeymapOverridesLiveAndRespectsAppLock() = runBlocking {
        val dir = tempFolder.newFolder("keymap-watch-lock")
        val dbPath = File(dir, "typica.db").absolutePath
        val blobsDir = File(dir, "blobs").absolutePath
        val bridge = AndroidKeymapBridge()

        try {
            KeymapSyncLoopbackServer().use { server ->
                TypicaRepository.open(dbPath, blobsDir).use { repo ->
                    TypicaWorkspaceState(repo).use { state ->
                        state.bootstrapColdStart()
                        state.bindKeymapBridge(bridge)
                        state.configureSync(server.baseUrl, "pat_keymap_watch", "android-watch")

                        val pusher = Thread {
                            assertTrue(server.waitForWsClient(5_000L))
                            server.seedSyncConfig("keymap.mode", "vim", revision = 1L, updatedAt = 10_000L)
                            val seq = server.seedSyncConfig(
                                "keymap.overrides",
                                mapOf(
                                    "version" to 1,
                                    "imeAutoSwitch" to true,
                                    "disabled" to emptyList<Any>(),
                                    "global" to listOf(
                                        mapOf(
                                            "keys" to "Ctrl+Alt+w",
                                            "command" to "editor.insert_link",
                                            "args" to mapOf("text" to "Watched", "url" to "https://watch.typica.dev"),
                                        )
                                    ),
                                    "presets" to emptyMap<String, Any>(),
                                ),
                                revision = 1L,
                                updatedAt = 10_001L,
                            )
                            server.broadcastWsConfigUpsert(seq, "keymap.overrides")
                        }.apply {
                            isDaemon = true
                            start()
                        }

                        val report = state.watchSyncOnce(maxEvents = 1uL, timeoutSecs = 5uL, pullOnly = true)
                        pusher.join(5_000L)

                        assertNotNull(report)
                        assertEquals(1uL, report!!.eventsReceived)
                        assertEquals(FfiKeymapMode.VIM, state.uiState.value.keymapMode)
                        assertEquals(FfiKeymapMode.VIM, bridge.keymapMode)
                        assertNotNull(bridge.overridesJson)

                        val wsHit = bridge.processKey(HardwareKeyInput("w", ctrl = true, alt = true), hasActiveComposition = false)
                        assertTrue(wsHit.consumed)
                        val wsBuf = KeymapInvocationDispatcher.dispatch(TextBufferState("", 0), wsHit)
                        assertEquals("[Watched](https://watch.typica.dev)", wsBuf.text)

                        val folder = requireNotNull(state.createFolder("LockedFolder"))
                        val tag = requireNotNull(state.createTag("locked-tag"))
                        state.setLocalPin("9876")
                        state.lockApp()
                        assertTrue(state.uiState.value.isAppLocked)
                        assertEquals(FfiKeymapMode.DEFAULT, bridge.keymapMode)
                        assertNull(bridge.overridesJson)

                        assertNull(
                            state.updateFolder(
                                folder.id,
                                FfiFolderPatch(
                                    name = "No",
                                    parentId = null,
                                    clearParent = false,
                                    icon = null,
                                    clearIcon = false,
                                    sortOrder = null,
                                    aiIndexPolicy = null,
                                ),
                            )
                        )
                        assertFalse(state.deleteFolder(folder.id, permanent = false))
                        assertFalse(state.deleteTag(tag.id, permanent = false))
                        assertFalse(state.purgeTrash())
                        assertNull(state.saveKeymapModeNow(FfiKeymapMode.DEFAULT))
                        assertNull(state.saveKeymapOverridesNow("{\"version\":1}"))

                        assertTrue(state.unlockAppWithPin("9876"))
                        assertFalse(state.uiState.value.isAppLocked)
                        assertEquals(FfiKeymapMode.VIM, bridge.keymapMode)
                        assertNotNull(bridge.overridesJson)
                    }
                }
            }
        } finally {
            bridge.close()
        }
    }

    @Test
    fun restoreTrashedItemRejectsStaleLocalRevisionAfterRemoteSync() = runBlocking {
        val dir = tempFolder.newFolder("trash-stale-rev")
        val dbPath = File(dir, "typica.db").absolutePath
        val blobsDir = File(dir, "blobs").absolutePath

        KeymapSyncLoopbackServer().use { server ->
            TypicaRepository.open(dbPath, blobsDir).use { repo ->
                TypicaWorkspaceState(repo).use { state ->
                    state.bootstrapColdStart()
                    val note = requireNotNull(state.createNote(title = "Sync Note", content = "Local v1"))
                    state.configureSync(server.baseUrl, "pat_trash_rev", "android-trash-rev")
                    assertNotNull(state.triggerSyncBlocking())

                    server.seedSyncItem(
                        id = note.item.id,
                        title = "Remote Edited Title",
                        contentInline = "Remote newer trashed content",
                        revision = 5L,
                        updatedAt = 1_800_000_000_000L,
                        deletedAt = 1_800_000_000_100L,
                    )
                    assertNotNull(state.triggerSyncBlocking())

                    val synced = repo.getItem(note.item.id)
                    assertNotNull(synced?.item?.deletedAt)
                    assertEquals(5uL, synced?.item?.revision)
                    assertEquals("Remote newer trashed content", synced?.item?.contentInline)

                    val restored = state.restoreTrashedItem(note.item.id)
                    assertNull(restored)
                    assertNotNull(state.uiState.value.lastError)
                    val afterAttempt = repo.getItem(note.item.id)
                    assertNotNull(afterAttempt?.item?.deletedAt)
                    assertEquals("Remote newer trashed content", afterAttempt?.item?.contentInline)
                }
            }
        }
    }

    @Test
    fun restoreTrashedUnlockedE2eeItemSucceedsAndRejectsStaleRemoteE2eeRevision() = runBlocking {
        val dir = tempFolder.newFolder("trash-e2ee-restore")
        val dbPath = File(dir, "typica.db").absolutePath
        val blobsDir = File(dir, "blobs").absolutePath

        KeymapSyncLoopbackServer().use { server ->
            TypicaRepository.open(dbPath, blobsDir).use { repo ->
                TypicaWorkspaceState(repo).use { state ->
                    state.bootstrapColdStart()
                    state.setupVault("vault-trash-pass")

                    val secretNote = requireNotNull(
                        state.createNote(
                            title = "Vault Secret Title",
                            content = "Vault secret body",
                            encrypt = true,
                        )
                    )
                    assertEquals(FfiEncryptionMode.E2EE_V1, secretNote.item.encryptionMode)

                    state.selectItem(secretNote.item.id)
                    state.updateEditorTitle("Vault Secret Updated")
                    state.updateEditorContent("Vault secret updated body", 25, 25)
                    assertTrue(state.saveCurrentDraft())

                    state.deleteSelectedItem(permanent = false)
                    val trashedDetail = requireNotNull(repo.getItem(secretNote.item.id))
                    assertNotNull(trashedDetail.item.deletedAt)
                    assertFalse(trashedDetail.item.decryptionLocked)
                    assertEquals("Vault Secret Updated", trashedDetail.item.title)
                    assertEquals("Vault secret updated body", trashedDetail.item.contentInline)

                    val latestStoredRev = repo.listItemRevisions(secretNote.item.id).first()
                    assertEquals(trashedDetail.item.revision, latestStoredRev.revision)
                    assertNotEquals(trashedDetail.item.title, latestStoredRev.title)

                    assertTrue(state.lockVault())
                    assertNull(state.restoreTrashedItem(secretNote.item.id))
                    assertNotNull(state.uiState.value.lastError)
                    assertNotNull(repo.getItem(secretNote.item.id)?.item?.deletedAt)

                    assertTrue(state.unlockVault("vault-trash-pass"))
                    state.selectTrash()
                    state.selectItem(secretNote.item.id)

                    val restored = state.restoreTrashedItem(secretNote.item.id)
                    assertNotNull(restored)
                    assertNull(restored?.item?.deletedAt)
                    assertEquals("Vault Secret Updated", restored?.item?.title)
                    assertEquals("Vault secret updated body", restored?.item?.contentInline)
                    assertFalse(state.uiState.value.editorDraft.isReadOnly)
                    assertNull(state.uiState.value.lastError)

                    state.configureSync(server.baseUrl, "pat_e2ee_trash", "android-e2ee-trash")
                    assertNotNull(state.triggerSyncBlocking())
                    val pushedPayload = requireNotNull(server.pushedItemPayloads[secretNote.item.id])
                    @Suppress("UNCHECKED_CAST")
                    val pushedMeta = pushedPayload["encryption_meta"] as? Map<String, Any?>
                    assertNotNull(pushedMeta)

                    assertEquals(4uL, restored?.item?.revision)
                    state.updateEditorTitle("Vault Secret Rev5 Local")
                    state.updateEditorContent("Vault secret rev5 body", 22, 22)
                    assertTrue(state.saveCurrentDraft())
                    assertNotNull(state.triggerSyncBlocking())
                    val localRev5 = requireNotNull(repo.getItem(secretNote.item.id))
                    assertEquals(5uL, localRev5.item.revision)
                    assertTrue(repo.verifyLocalRevisionMatchesItem(secretNote.item.id, 5uL))

                    server.seedSyncItem(
                        id = secretNote.item.id,
                        title = pushedPayload["title"] as String,
                        contentInline = pushedPayload["content_inline"] as? String,
                        revision = 5L,
                        updatedAt = 1_800_000_000_000L,
                        deletedAt = 1_800_000_000_050L,
                        encryptionMode = "e2ee_v1",
                        encryptionMeta = pushedMeta,
                    )
                    assertNotNull(state.triggerSyncBlocking())

                    val sameRevConflict = requireNotNull(repo.getItem(secretNote.item.id))
                    assertNotNull(sameRevConflict.item.deletedAt)
                    assertEquals(5uL, sameRevConflict.item.revision)
                    assertEquals(FfiEncryptionMode.E2EE_V1, sameRevConflict.item.encryptionMode)
                    assertFalse(sameRevConflict.item.decryptionLocked)
                    assertEquals("Vault Secret Updated", sameRevConflict.item.title)
                    assertEquals("Vault secret updated body", sameRevConflict.item.contentInline)
                    assertFalse(repo.verifyLocalRevisionMatchesItem(secretNote.item.id, 5uL))

                    val sameRevRestore = state.restoreTrashedItem(secretNote.item.id)
                    assertNull(sameRevRestore)
                    assertNotNull(state.uiState.value.lastError)
                    val afterSameRevAttempt = requireNotNull(repo.getItem(secretNote.item.id))
                    assertNotNull(afterSameRevAttempt.item.deletedAt)
                    assertEquals(5uL, afterSameRevAttempt.item.revision)
                    assertEquals("Vault Secret Updated", afterSameRevAttempt.item.title)
                    assertEquals("Vault secret updated body", afterSameRevAttempt.item.contentInline)

                    server.seedSyncItem(
                        id = secretNote.item.id,
                        title = pushedPayload["title"] as String,
                        contentInline = pushedPayload["content_inline"] as? String,
                        revision = 9L,
                        updatedAt = 1_800_000_000_100L,
                        deletedAt = 1_800_000_000_200L,
                        encryptionMode = "e2ee_v1",
                        encryptionMeta = pushedMeta,
                    )
                    assertNotNull(state.triggerSyncBlocking())

                    val synced = requireNotNull(repo.getItem(secretNote.item.id))
                    assertNotNull(synced.item.deletedAt)
                    assertEquals(9uL, synced.item.revision)
                    assertEquals(FfiEncryptionMode.E2EE_V1, synced.item.encryptionMode)
                    assertFalse(synced.item.decryptionLocked)

                    val staleRestore = state.restoreTrashedItem(secretNote.item.id)
                    assertNull(staleRestore)
                    assertNotNull(state.uiState.value.lastError)
                    val afterStaleAttempt = requireNotNull(repo.getItem(secretNote.item.id))
                    assertNotNull(afterStaleAttempt.item.deletedAt)
                    assertEquals(9uL, afterStaleAttempt.item.revision)
                }
            }
        }
    }

    @Test
    fun themeStudioPreservesDirtyKeymapOverridesAcrossModeSwitch() = runBlocking {
        val dir = tempFolder.newFolder("theme-studio-keymap-dirty")
        val dbPath = File(dir, "typica.db").absolutePath
        val blobsDir = File(dir, "blobs").absolutePath

        KeymapSyncLoopbackServer().use { server ->
            server.setConfig("keymap.mode", "default", revision = 1L, updatedAt = 1_000L)
            server.setConfig(
                "keymap.overrides",
                mapOf(
                    "version" to 1,
                    "imeAutoSwitch" to true,
                    "disabled" to emptyList<Any>(),
                    "global" to listOf(
                        mapOf(
                            "keys" to "Ctrl+Alt+a",
                            "command" to "editor.insert_link",
                            "args" to mapOf("text" to "Initial", "url" to "https://initial.typica.dev"),
                        )
                    ),
                    "presets" to mapOf(
                        "default" to mapOf("bindings" to emptyList<Any>()),
                        "vim" to mapOf("normal" to emptyList<Any>()),
                        "emacs" to mapOf("bindings" to emptyList<Any>()),
                    ),
                ),
                revision = 1L,
                updatedAt = 1_001L,
            )

            TypicaRepository.open(dbPath, blobsDir).use { repo ->
                TypicaWorkspaceState(repo).use { state ->
                    state.bootstrapColdStart()
                    state.configureSync(server.baseUrl, "pat_studio_keymap", "android-studio")
                    state.fetchRemoteKeymapConfigNow()

                    val studio = ThemeStudioController(state)
                    assertFalse(studio.state.value.isKeymapOverridesDirty)

                    val dirtyDraft =
                        "{\"version\":1,\"imeAutoSwitch\":true,\"disabled\":[],\"global\":[{\"keys\":\"Ctrl+Alt+x\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"Unsaved\",\"url\":\"https://unsaved.typica.dev\"}}],\"presets\":{\"default\":{\"bindings\":[]},\"vim\":{\"normal\":[]},\"emacs\":{\"bindings\":[]}}}"
                    studio.updateKeymapOverridesDraft(dirtyDraft)
                    assertTrue(studio.state.value.isKeymapOverridesDirty)
                    assertEquals(dirtyDraft, studio.state.value.keymapOverridesDraft)

                    studio.saveKeymapMode(FfiKeymapMode.VIM)
                    studio.syncKeymapModeFromState()
                    studio.refreshKeymapFromState()
                    assertEquals(FfiKeymapMode.VIM, studio.state.value.keymapMode)
                    assertEquals(dirtyDraft, studio.state.value.keymapOverridesDraft)
                    assertTrue(studio.state.value.isKeymapOverridesDirty)

                    server.setConfig("keymap.overrides", mapOf("version" to 1), revision = 2L, updatedAt = 2_000L)
                    state.fetchRemoteKeymapConfigNow()
                    studio.refreshKeymapFromState()
                    assertEquals(dirtyDraft, studio.state.value.keymapOverridesDraft)
                    assertTrue(studio.state.value.isKeymapOverridesDirty)

                    studio.resetKeymapOverridesDraftToDefault()
                    assertTrue(studio.state.value.isKeymapOverridesDirty)
                    studio.saveKeymapMode(FfiKeymapMode.EMACS)
                    studio.syncKeymapModeFromState()
                    studio.refreshKeymapFromState()
                    assertEquals(FfiKeymapMode.EMACS, studio.state.value.keymapMode)
                    assertEquals(
                        ThemeStudioController.DEFAULT_KEYMAP_OVERRIDES_TEMPLATE,
                        studio.state.value.keymapOverridesDraft,
                    )

                    studio.updateKeymapOverridesDraft(dirtyDraft)
                    assertTrue(studio.saveKeymapOverrides())
                    assertFalse(studio.state.value.isKeymapOverridesDirty)
                    assertTrue(studio.state.value.keymapOverridesDraft.contains("Ctrl+Alt+x"))
                }
            }
        }
    }

    @Test
    fun remoteSensitiveKeymapOverridesRequireLocalApprovalAndPreservePriorOverrides() = runBlocking {
        val dir = tempFolder.newFolder("keymap-remote-approval")
        val dbPath = File(dir, "typica.db").absolutePath
        val blobsDir = File(dir, "blobs").absolutePath

        val bridge = AndroidKeymapBridge()
        try {
            KeymapSyncLoopbackServer().use { server ->
                val localBaselineJson =
                    "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+b\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"Local\",\"url\":\"https://local.example\"}},{\"keys\":\"Ctrl+Alt+s\",\"command\":\"item.save\"}]}"

                TypicaRepository.open(dbPath, blobsDir).use { repo ->
                    TypicaWorkspaceState(repo).use { state ->
                        state.bootstrapColdStart()
                        state.bindKeymapBridge(bridge)
                        state.configureSync(server.baseUrl, "pat_remote_keymap_approval", "android-approval-test")

                        val savedLocal = state.saveKeymapOverridesNow(localBaselineJson)
                        assertNotNull(savedLocal)
                        assertNull(state.uiState.value.pendingRemoteKeymapOverrides)
                        assertEquals(savedLocal?.valueJson, state.uiState.value.keymapOverridesJson)
                        assertTrue(state.uiState.value.isActiveKeymapOverridesLocallyApproved)
                        assertEquals(state.uiState.value.keymapOverridesJson, bridge.overridesJson)

                        val localSaveHit = bridge.processKey(HardwareKeyInput("s", ctrl = true, alt = true), hasActiveComposition = false)
                        assertTrue(localSaveHit.consumed)
                        assertEquals(listOf("item.save"), localSaveHit.commands)

                        server.setConfig(
                            "keymap.overrides",
                            mapOf(
                                "version" to 1,
                                "imeAutoSwitch" to true,
                                "disabled" to emptyList<Any>(),
                                "global" to listOf(
                                    mapOf("keys" to "Ctrl+Alt+d", "command" to "item.delete"),
                                    mapOf("keys" to "Ctrl+Alt+l", "command" to "app.lock_vault"),
                                ),
                                "presets" to emptyMap<String, Any>(),
                            ),
                            revision = 5L,
                            updatedAt = 5_000L,
                        )

                        state.fetchRemoteKeymapConfigNow()
                        assertEquals(5uL, state.uiState.value.keymapOverridesEntry?.revision)
                        assertEquals(5uL, state.uiState.value.pendingRemoteKeymapOverrides?.revision)
                        assertEquals(
                            listOf("item.delete", "app.lock_vault"),
                            state.uiState.value.pendingRemoteKeymapOverrides?.sensitiveCommands,
                        )
                        assertEquals(savedLocal?.valueJson, state.uiState.value.keymapOverridesJson)
                        assertEquals(savedLocal?.valueJson, bridge.overridesJson)

                        val blockedDelete = bridge.processKey(HardwareKeyInput("d", ctrl = true, alt = true), hasActiveComposition = false)
                        assertFalse(blockedDelete.commands.contains("item.delete"))

                        val localStillWorks = bridge.processKey(HardwareKeyInput("b", ctrl = true, alt = true), hasActiveComposition = false)
                        assertTrue(localStillWorks.consumed)
                        val buf = KeymapInvocationDispatcher.dispatch(TextBufferState("", 0), localStillWorks)
                        assertEquals("[Local](https://local.example)", buf.text)
                    }
                }

                TypicaRepository.open(dbPath, blobsDir).use { reopenedRepo ->
                    TypicaWorkspaceState(reopenedRepo).use { reopenedState ->
                        reopenedState.bootstrapColdStart()
                        reopenedState.configureSync(server.baseUrl, "pat_remote_keymap_approval", "android-approval-test")
                        assertEquals(5uL, reopenedState.uiState.value.pendingRemoteKeymapOverrides?.revision)
                        assertEquals(
                            listOf("item.delete", "app.lock_vault"),
                            reopenedState.uiState.value.pendingRemoteKeymapOverrides?.sensitiveCommands,
                        )
                        assertTrue(reopenedState.uiState.value.keymapOverridesJson?.contains("Local") == true)

                        val studio = ThemeStudioController(reopenedState)
                        assertEquals(5uL, studio.state.value.pendingRemoteKeymapOverrides?.revision)
                        assertTrue(studio.dismissPendingRemoteKeymapOverrides())
                        assertNull(reopenedState.uiState.value.pendingRemoteKeymapOverrides)
                        assertNull(studio.state.value.pendingRemoteKeymapOverrides)
                        assertTrue(reopenedState.uiState.value.keymapOverridesJson?.contains("Local") == true)

                        reopenedState.fetchRemoteKeymapConfigNow()
                        assertNull(reopenedState.uiState.value.pendingRemoteKeymapOverrides)
                        assertTrue(reopenedState.uiState.value.keymapOverridesJson?.contains("Local") == true)

                        server.setConfig(
                            "keymap.overrides",
                            mapOf(
                                "version" to 1,
                                "imeAutoSwitch" to true,
                                "disabled" to emptyList<Any>(),
                                "global" to listOf(
                                    mapOf("keys" to "Ctrl+Alt+d", "command" to "item.delete"),
                                ),
                                "presets" to emptyMap<String, Any>(),
                            ),
                            revision = 6L,
                            updatedAt = 6_000L,
                        )

                        reopenedState.fetchRemoteKeymapConfigNow()
                        studio.refreshKeymapFromState()
                        assertEquals(6uL, reopenedState.uiState.value.pendingRemoteKeymapOverrides?.revision)
                        assertEquals(listOf("item.delete"), reopenedState.uiState.value.pendingRemoteKeymapOverrides?.sensitiveCommands)

                        reopenedState.bindKeymapBridge(bridge)
                        assertTrue(reopenedState.uiState.value.keymapOverridesJson?.contains("Local") == true)
                        assertTrue(studio.approvePendingRemoteKeymapOverrides())
                        assertNull(reopenedState.uiState.value.pendingRemoteKeymapOverrides)
                        assertTrue(reopenedState.uiState.value.isActiveKeymapOverridesLocallyApproved)
                        assertTrue(reopenedState.uiState.value.keymapOverridesJson?.contains("item.delete") == true)
                        assertEquals(reopenedState.uiState.value.keymapOverridesJson, bridge.overridesJson)

                        val approvedDelete = bridge.processKey(HardwareKeyInput("d", ctrl = true, alt = true), hasActiveComposition = false)
                        assertTrue(approvedDelete.consumed)
                        assertEquals(listOf("item.delete"), approvedDelete.commands)
                    }
                }

                TypicaRepository.open(dbPath, blobsDir).use { persistedRepo ->
                    TypicaWorkspaceState(persistedRepo).use { persistedState ->
                        persistedState.bootstrapColdStart()
                        persistedState.configureSync(server.baseUrl, "pat_remote_keymap_approval", "android-approval-test")
                        assertNull(persistedState.uiState.value.pendingRemoteKeymapOverrides)
                        assertTrue(persistedState.uiState.value.isActiveKeymapOverridesLocallyApproved)
                        assertTrue(persistedState.uiState.value.keymapOverridesJson?.contains("item.delete") == true)

                        val pusher = Thread {
                            assertTrue(server.waitForWsClient(5_000L))
                            val seq = server.seedSyncConfig(
                                "keymap.overrides",
                                mapOf(
                                    "version" to 1,
                                    "imeAutoSwitch" to true,
                                    "disabled" to emptyList<Any>(),
                                    "global" to listOf(
                                        mapOf("keys" to "Ctrl+Alt+e", "command" to "item.export"),
                                    ),
                                    "presets" to emptyMap<String, Any>(),
                                ),
                                revision = 7L,
                                updatedAt = 7_000L,
                            )
                            server.broadcastWsConfigUpsert(seq, "keymap.overrides")
                        }.apply {
                            isDaemon = true
                            start()
                        }

                        val watchReport = persistedState.watchSyncOnce(maxEvents = 1uL, timeoutSecs = 5uL, pullOnly = true)
                        pusher.join(5_000L)
                        assertNotNull(watchReport)
                        assertEquals(1uL, watchReport!!.eventsReceived)
                        assertEquals(7uL, persistedState.uiState.value.pendingRemoteKeymapOverrides?.revision)
                        assertEquals(listOf("item.export"), persistedState.uiState.value.pendingRemoteKeymapOverrides?.sensitiveCommands)
                        assertTrue(persistedState.uiState.value.keymapOverridesJson?.contains("item.delete") == true)

                        val persistedStudio = ThemeStudioController(persistedState)
                        persistedStudio.updateKeymapOverridesDraft(
                            "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+n\",\"command\":\"item.new\"}]}",
                        )
                        assertTrue(persistedStudio.saveKeymapOverrides())
                        assertNull(persistedState.uiState.value.pendingRemoteKeymapOverrides)
                        assertTrue(persistedState.uiState.value.isActiveKeymapOverridesLocallyApproved)
                        assertTrue(persistedState.uiState.value.keymapOverridesJson?.contains("item.new") == true)
                    }
                }
            }
        } finally {
            bridge.close()
        }
    }

    @Test
    fun offlineLocalSensitiveKeymapSaveBypassesHoldAfterSyncConfiguration() = runBlocking {
        val dir = tempFolder.newFolder("keymap-offline-local-approval")
        val dbPath = File(dir, "typica.db").absolutePath
        val blobsDir = File(dir, "blobs").absolutePath

        val bridge = AndroidKeymapBridge()
        try {
            KeymapSyncLoopbackServer().use { server ->
                val offlineSensitiveJson =
                    "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+n\",\"command\":\"item.new\"}]}"

                TypicaRepository.open(dbPath, blobsDir).use { repo ->
                    TypicaWorkspaceState(repo).use { state ->
                        state.bootstrapColdStart()
                        state.bindKeymapBridge(bridge)

                        val savedOffline = state.saveKeymapOverridesNow(offlineSensitiveJson)
                        assertNotNull(savedOffline)
                        assertNull(state.uiState.value.pendingRemoteKeymapOverrides)
                        assertTrue(state.uiState.value.isActiveKeymapOverridesLocallyApproved)
                        assertEquals(savedOffline?.valueJson, state.uiState.value.keymapOverridesJson)

                        state.configureSync(server.baseUrl, "pat_offline_local_approval", "android-offline-test")
                        assertNull(state.uiState.value.pendingRemoteKeymapOverrides)
                        assertTrue(state.uiState.value.isActiveKeymapOverridesLocallyApproved)

                        val syncReport = state.triggerSyncBlocking()
                        assertNotNull(syncReport)
                        assertNull(state.uiState.value.pendingRemoteKeymapOverrides)
                        assertTrue(state.uiState.value.isActiveKeymapOverridesLocallyApproved)
                        assertEquals(savedOffline?.valueJson, state.uiState.value.keymapOverridesJson)
                    }
                }
            }
        } finally {
            bridge.close()
        }
    }

    @Test
    fun mismatchedRemotePutResponsesForKeymapOverridesAreNotLocallyApproved() = runBlocking {
        val dir = tempFolder.newFolder("keymap-mismatched-put-response")
        val dbPath = File(dir, "typica.db").absolutePath
        val blobsDir = File(dir, "blobs").absolutePath

        val bridge = AndroidKeymapBridge()
        try {
            val baselineJson =
                "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+b\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"Base\",\"url\":\"https://base.example\"}}]}"
            val baselineReorderedJson =
                "{\n  \"global\": [\n    {\n      \"args\": {\"url\": \"https://base.example\", \"text\": \"Base\"},\n      \"command\": \"editor.insert_link\",\n      \"keys\": \"Ctrl+Alt+b\"\n    }\n  ],\n  \"version\": 1\n}"
            val submittedSafeJson =
                "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+k\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"Safe\",\"url\":\"https://safe.example\"}}]}"
            val mismatchedSensitiveJson =
                "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+d\",\"command\":\"item.delete\"},{\"keys\":\"Ctrl+Alt+l\",\"command\":\"app.lock_vault\"}]}"
            val mismatchedExportJson =
                "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+e\",\"command\":\"item.export\"}]}"
            val submittedSensitiveJson =
                "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+n\",\"command\":\"item.new\"}]}"
            val submittedSensitiveReorderedJson =
                "{\"global\":[{\"command\":\"item.new\",\"keys\":\"Ctrl+Alt+n\"}],\"version\":1}"

            var nextResponseJson = baselineReorderedJson
            var nextRevision = 1uL
            TypicaRepository.open(dbPath, blobsDir).use { repo ->
                TypicaWorkspaceState(
                    repository = repo,
                    remoteConfigPutExecutor = { key, _, _ ->
                        FfiConfigEntry(
                            key = key,
                            valueJson = nextResponseJson,
                            revision = nextRevision,
                            updatedAt = nextRevision.toLong() * 1_000L,
                        )
                    },
                ).use { state ->
                    state.bootstrapColdStart()
                    state.bindKeymapBridge(bridge)
                    state.configureSync("https://sync.example.test", "pat_mismatch_put", "android-mismatch-test")

                    val savedBaseline = state.saveKeymapOverridesNow(baselineJson)
                    assertNotNull(savedBaseline)
                    assertNull(state.uiState.value.pendingRemoteKeymapOverrides)
                    assertTrue(state.uiState.value.isActiveKeymapOverridesLocallyApproved)
                    assertEquals(baselineReorderedJson.trim(), state.uiState.value.keymapOverridesJson)
                    assertEquals(baselineReorderedJson.trim(), bridge.overridesJson)

                    nextResponseJson = mismatchedSensitiveJson
                    nextRevision = 2uL
                    val saveResult = state.saveKeymapOverridesNow(submittedSafeJson)
                    assertNotNull(saveResult)
                    assertEquals(2uL, state.uiState.value.pendingRemoteKeymapOverrides?.revision)
                    assertEquals(
                        listOf("item.delete", "app.lock_vault"),
                        state.uiState.value.pendingRemoteKeymapOverrides?.sensitiveCommands,
                    )
                    assertEquals(baselineReorderedJson.trim(), state.uiState.value.keymapOverridesJson)
                    assertEquals(baselineReorderedJson.trim(), bridge.overridesJson)
                    assertTrue(state.uiState.value.isActiveKeymapOverridesLocallyApproved)
                    assertEquals(
                        "Remote keymap.overrides (rev 2) requires local approval.",
                        state.uiState.value.keymapConfigStatusMessage,
                    )

                    val blockedDelete = bridge.processKey(HardwareKeyInput("d", ctrl = true, alt = true), hasActiveComposition = false)
                    assertFalse(blockedDelete.commands.contains("item.delete"))

                    val baselineStillActive = bridge.processKey(HardwareKeyInput("b", ctrl = true, alt = true), hasActiveComposition = false)
                    assertTrue(baselineStillActive.consumed)
                    assertEquals(
                        "[Base](https://base.example)",
                        KeymapInvocationDispatcher.dispatch(TextBufferState("", 0), baselineStillActive).text,
                    )

                    nextResponseJson = mismatchedExportJson
                    nextRevision = 3uL
                    val genericPutResult = state.putRemoteConfigNow(
                        TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY,
                        submittedSafeJson,
                    )
                    assertNotNull(genericPutResult)
                    assertEquals(3uL, state.uiState.value.pendingRemoteKeymapOverrides?.revision)
                    assertEquals(
                        listOf("item.export"),
                        state.uiState.value.pendingRemoteKeymapOverrides?.sensitiveCommands,
                    )
                    assertEquals(baselineReorderedJson.trim(), state.uiState.value.keymapOverridesJson)
                    assertEquals(baselineReorderedJson.trim(), bridge.overridesJson)
                    assertEquals(
                        "Saved 'keymap.overrides' (rev 3); remote keymap.overrides requires local approval.",
                        state.uiState.value.configStatusMessage,
                    )
                    assertEquals(
                        "Remote keymap.overrides (rev 3) requires local approval.",
                        state.uiState.value.keymapConfigStatusMessage,
                    )

                    val blockedExport = bridge.processKey(HardwareKeyInput("e", ctrl = true, alt = true), hasActiveComposition = false)
                    assertFalse(blockedExport.commands.contains("item.export"))

                    nextResponseJson = submittedSensitiveReorderedJson
                    nextRevision = 4uL
                    val matchedGenericPut = state.putRemoteConfigNow(
                        TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY,
                        submittedSensitiveJson,
                    )
                    assertNotNull(matchedGenericPut)
                    assertNull(state.uiState.value.pendingRemoteKeymapOverrides)
                    assertTrue(state.uiState.value.isActiveKeymapOverridesLocallyApproved)
                    assertEquals(submittedSensitiveReorderedJson, state.uiState.value.keymapOverridesJson)
                    assertEquals(submittedSensitiveReorderedJson, bridge.overridesJson)
                    assertEquals("Saved 'keymap.overrides' (rev 4).", state.uiState.value.configStatusMessage)

                    val approvedNew = bridge.processKey(HardwareKeyInput("n", ctrl = true, alt = true), hasActiveComposition = false)
                    assertTrue(approvedNew.consumed)
                    assertEquals(listOf("item.new"), approvedNew.commands)
                }
            }
        } finally {
            bridge.close()
        }
    }
}

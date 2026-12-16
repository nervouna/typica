package io.damao.typica.data

import uniffi.typica_ffi.FfiColdStartSnapshot
import uniffi.typica_ffi.FfiCommandDescriptor
import uniffi.typica_ffi.FfiFolder
import uniffi.typica_ffi.FfiItem
import uniffi.typica_ffi.FfiItemCreate
import uniffi.typica_ffi.FfiItemDetail
import uniffi.typica_ffi.FfiItemFilter
import uniffi.typica_ffi.FfiItemKind
import uniffi.typica_ffi.FfiItemPatch
import uniffi.typica_ffi.FfiKeymapMode
import uniffi.typica_ffi.FfiResolvedTheme
import uniffi.typica_ffi.FfiSearchHit
import uniffi.typica_ffi.FfiSyncConfig
import uniffi.typica_ffi.FfiSyncReport
import uniffi.typica_ffi.FfiTag
import uniffi.typica_ffi.TypicaWorkspace
import uniffi.typica_ffi.builtinThemePresets
import uniffi.typica_ffi.listKeymapCommands
import uniffi.typica_ffi.resolveTheme
import io.damao.typica.share.EndpointValidator

data class ColdStartLoadResult(
    val snapshot: FfiColdStartSnapshot,
    val elapsedMs: Double,
)

class TypicaRepository(
    private val workspace: TypicaWorkspace,
) : AutoCloseable {

    companion object {
        const val SYNC_ENDPOINT_CONFIG_KEY = "sync.endpoint"
        val DEFAULT_BLOB_CACHE_BYTES: ULong = 128UL * 1024UL * 1024UL

        fun open(
            dbPath: String,
            blobsDir: String,
            blobMaxBytes: ULong = DEFAULT_BLOB_CACHE_BYTES,
        ): TypicaRepository {
            return TypicaRepository(TypicaWorkspace.open(dbPath, blobsDir, blobMaxBytes))
        }

        fun openInMemory(blobsDir: String): TypicaRepository {
            return TypicaRepository(TypicaWorkspace.openInMemory(blobsDir))
        }
    }

    fun loadColdStartSnapshot(recentLimit: UInt = 50u): ColdStartLoadResult {
        val startedNs = System.nanoTime()
        val snapshot = workspace.coldStartSnapshot(recentLimit)
        val elapsedMs = (System.nanoTime() - startedNs) / 1_000_000.0
        return ColdStartLoadResult(snapshot = snapshot, elapsedMs = elapsedMs)
    }

    fun listFolders(
        parentId: String? = null,
        includeDeleted: Boolean = false,
    ): List<FfiFolder> {
        return workspace.listFolders(parentId, includeDeleted)
    }

    fun createFolder(
        name: String,
        parentId: String? = null,
        isVault: Boolean = false,
    ): FfiFolder {
        return workspace.createFolder(name, parentId, isVault)
    }

    fun listTags(
        query: String? = null,
        includeDeleted: Boolean = false,
    ): List<FfiTag> {
        return workspace.listTags(query, includeDeleted)
    }

    fun createTag(
        name: String,
        color: String? = null,
    ): FfiTag {
        return workspace.createTag(name, color)
    }

    fun listItems(
        folderId: String? = null,
        kind: FfiItemKind? = null,
        pinnedOnly: Boolean = false,
        includeDeleted: Boolean = false,
        limit: UInt = 100u,
        offset: UInt = 0u,
    ): List<FfiItem> {
        return workspace.listItems(
            FfiItemFilter(
                folderId = folderId,
                kind = kind,
                pinnedOnly = pinnedOnly,
                archived = null,
                includeDeleted = includeDeleted,
                limit = limit,
                offset = offset,
            )
        )
    }

    fun listItemsByTag(
        tagName: String,
        kind: FfiItemKind? = null,
        limit: UInt = 100u,
        pageSize: UInt = 100u,
    ): List<FfiItem> {
        val target = limit.toInt()
        if (target <= 0) {
            return emptyList()
        }
        val batchSize = pageSize.coerceAtLeast(1u)
        val matches = mutableListOf<FfiItem>()
        var offset = 0u
        while (matches.size < target) {
            val page = listItems(
                kind = kind,
                limit = batchSize,
                offset = offset,
            )
            if (page.isEmpty()) {
                break
            }
            for (item in page) {
                val detail = workspace.getItem(item.id) ?: continue
                if (detail.tags.any { tag -> tag.name == tagName }) {
                    matches.add(item)
                    if (matches.size >= target) {
                        break
                    }
                }
            }
            if (page.size < batchSize.toInt()) {
                break
            }
            offset += batchSize
        }
        return matches
    }

    fun getItem(id: String): FfiItemDetail? {
        return workspace.getItem(id)
    }

    fun createItem(
        title: String,
        content: String?,
        kind: FfiItemKind = FfiItemKind.MARKDOWN,
        folderId: String? = null,
        tagNames: List<String> = emptyList(),
        pinned: Boolean = false,
        encrypt: Boolean = false,
        id: String? = null,
        actor: String = "android",
    ): FfiItemDetail {
        return workspace.createItem(
            FfiItemCreate(
                id = id,
                kind = kind,
                title = title,
                contentInline = content,
                folderId = folderId,
                tagNames = tagNames,
                pinned = pinned,
                encrypt = encrypt,
            ),
            actor,
        )
    }

    fun createItemWithBlob(
        title: String,
        content: String?,
        kind: FfiItemKind,
        blobSha256: String?,
        mimeType: String?,
        folderId: String? = null,
        tagNames: List<String> = emptyList(),
        pinned: Boolean = false,
        encrypt: Boolean = false,
        id: String? = null,
        actor: String = "android",
    ): FfiItemDetail {
        return workspace.createItemWithBlob(
            FfiItemCreate(
                id = id,
                kind = kind,
                title = title,
                contentInline = content,
                folderId = folderId,
                tagNames = tagNames,
                pinned = pinned,
                encrypt = encrypt,
            ),
            blobSha256,
            mimeType,
            actor,
        )
    }

    fun registerLocalBlob(
        mimeType: String,
        bytes: ByteArray,
        pinned: Boolean = true,
    ): String {
        return workspace.registerLocalBlob(mimeType, bytes, pinned)
    }

    fun getCachedBlob(sha256: String): ByteArray? {
        return workspace.getCachedBlob(sha256)
    }

    fun putCachedBlob(
        expectedSha256: String,
        bytes: ByteArray,
        pinned: Boolean = false,
    ) {
        workspace.putCachedBlob(expectedSha256, bytes, pinned)
    }

    fun patchItem(
        id: String,
        baseRevision: ULong,
        title: String? = null,
        contentInline: String? = null,
        clearContent: Boolean = false,
        folderId: String? = null,
        clearFolder: Boolean = false,
        pinned: Boolean? = null,
        tagNames: List<String>? = null,
        actor: String = "android",
    ): FfiItemDetail {
        return workspace.patchItem(
            id,
            FfiItemPatch(
                title = title,
                contentInline = contentInline,
                clearContent = clearContent,
                folderId = folderId,
                clearFolder = clearFolder,
                pinned = pinned,
                archived = null,
                tagNames = tagNames,
                baseRevision = baseRevision,
            ),
            actor,
        )
    }

    fun deleteItem(
        id: String,
        permanent: Boolean = false,
        actor: String = "android",
    ) {
        workspace.deleteItem(id, permanent, actor)
    }

    fun setLastOpenItemId(itemId: String?) {
        workspace.setLastOpenItemId(itemId)
    }

    fun search(
        query: String,
        kind: FfiItemKind? = null,
        folderId: String? = null,
        tagName: String? = null,
        pinnedOnly: Boolean = false,
        limit: UInt = 50u,
        offset: UInt = 0u,
    ): List<FfiSearchHit> {
        if (tagName == null && !pinnedOnly) {
            return workspace.search(query, kind, folderId, limit, offset)
        }
        val target = limit.toInt()
        if (target <= 0) {
            return emptyList()
        }
        val batchSize = 100u
        val matches = mutableListOf<FfiSearchHit>()
        var pageOffset = offset
        while (matches.size < target) {
            val page = workspace.search(query, kind, folderId, batchSize, pageOffset)
            if (page.isEmpty()) {
                break
            }
            for (hit in page) {
                val detail = workspace.getItem(hit.itemId) ?: continue
                if (pinnedOnly && !detail.item.pinned) {
                    continue
                }
                if (tagName != null && detail.tags.none { tag -> tag.name == tagName }) {
                    continue
                }
                matches.add(hit)
                if (matches.size >= target) {
                    break
                }
            }
            if (page.size < batchSize.toInt()) {
                break
            }
            pageOffset += batchSize
        }
        return matches
    }

    fun outboxPendingCount(): ULong {
        return workspace.outboxPendingCount()
    }

    fun listThemePresets(): List<FfiResolvedTheme> {
        return builtinThemePresets()
    }

    fun resolveThemeById(id: String): FfiResolvedTheme {
        return resolveTheme(id)
    }

    fun setActiveTheme(id: String): FfiResolvedTheme {
        workspace.setConfig("theme.active", encodeJsonString(id), null)
        return resolveTheme(id)
    }

    fun listCommands(): List<FfiCommandDescriptor> {
        return listKeymapCommands()
    }

    fun setKeymapMode(mode: FfiKeymapMode): FfiKeymapMode {
        val raw = when (mode) {
            FfiKeymapMode.DEFAULT -> "\"default\""
            FfiKeymapMode.VIM -> "\"vim\""
            FfiKeymapMode.EMACS -> "\"emacs\""
        }
        workspace.setConfig("editor.keymap_mode", raw, null)
        return mode
    }

    fun getPersistedSyncEndpoint(): String? {
        val raw = workspace.getConfig(SYNC_ENDPOINT_CONFIG_KEY) ?: return null
        val parsed = runCatching { TypicaJsonCodec.parse(raw) }.getOrNull()
        val endpoint = TypicaJsonCodec.asString(parsed) ?: return null
        return EndpointValidator.normalizedEndpointUrl(endpoint)?.toString()
    }

    fun configureSync(
        baseUrl: String,
        bearerToken: String?,
        deviceId: String? = "android",
    ) {
        val normalized = EndpointValidator.normalizedEndpointUrl(baseUrl)
            ?: throw IllegalArgumentException("Remote cleartext http:// endpoints are not permitted for sync")
        val normalizedStr = normalized.toString()
        workspace.configureSync(
            FfiSyncConfig(
                baseUrl = normalizedStr,
                bearerToken = bearerToken,
                deviceId = deviceId,
            )
        )
        if (getPersistedSyncEndpoint() != normalizedStr) {
            workspace.setConfig(SYNC_ENDPOINT_CONFIG_KEY, encodeJsonString(normalizedStr), null)
        }
    }

    private fun encodeJsonString(value: String): String {
        return buildString {
            append('"')
            for (ch in value) {
                when (ch) {
                    '"' -> append("\\\"")
                    '\\' -> append("\\\\")
                    else -> append(ch)
                }
            }
            append('"')
        }
    }

    fun syncNow(): FfiSyncReport {
        return workspace.syncNow()
    }

    fun pushNow(): FfiSyncReport {
        return workspace.pushNow()
    }

    fun pullNow(): FfiSyncReport {
        return workspace.pullNow()
    }

    override fun close() {
        workspace.close()
    }
}

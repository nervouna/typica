package io.damao.typica.data

import io.damao.typica.auth.InMemoryPinRateLimitStore
import io.damao.typica.auth.LocalPinGate
import io.damao.typica.auth.PinRateLimitStore
import io.damao.typica.share.EndpointValidator
import uniffi.typica_ffi.FfiAiGlobalPolicy
import uniffi.typica_ffi.FfiColdStartSnapshot
import uniffi.typica_ffi.FfiCommandDescriptor
import uniffi.typica_ffi.FfiConfigEntry
import uniffi.typica_ffi.FfiEncryptionMode
import uniffi.typica_ffi.FfiException
import uniffi.typica_ffi.FfiExportFormat
import uniffi.typica_ffi.FfiExportedItem
import uniffi.typica_ffi.FfiFolder
import uniffi.typica_ffi.FfiFolderPatch
import uniffi.typica_ffi.FfiGraphSnapshot
import uniffi.typica_ffi.FfiItem
import uniffi.typica_ffi.FfiItemCreate
import uniffi.typica_ffi.FfiItemDetail
import uniffi.typica_ffi.FfiItemFilter
import uniffi.typica_ffi.FfiItemKind
import uniffi.typica_ffi.FfiItemPatch
import uniffi.typica_ffi.FfiItemRevision
import uniffi.typica_ffi.FfiKeymapMode
import uniffi.typica_ffi.FfiRemoteSearchHit
import uniffi.typica_ffi.FfiRemoteSearchMode
import uniffi.typica_ffi.FfiRemoteSearchResult
import uniffi.typica_ffi.FfiResolvedTheme
import uniffi.typica_ffi.FfiSearchHit
import uniffi.typica_ffi.FfiSyncConfig
import uniffi.typica_ffi.FfiSyncReport
import uniffi.typica_ffi.FfiTag
import uniffi.typica_ffi.FfiVaultRotationResult
import uniffi.typica_ffi.FfiVaultSetupResult
import uniffi.typica_ffi.FfiWatchReport
import uniffi.typica_ffi.TypicaWorkspace
import uniffi.typica_ffi.builtinThemePresets
import uniffi.typica_ffi.listKeymapCommands
import uniffi.typica_ffi.listSensitiveRemoteKeymapCommands as ffiListSensitiveRemoteKeymapCommands
import uniffi.typica_ffi.resolveCustomThemeJson
import uniffi.typica_ffi.resolveTheme
import uniffi.typica_ffi.validateKeymapOverridesJson as ffiValidateKeymapOverridesJson
import uniffi.typica_ffi.validateRemoteKeymapOverridesJson as ffiValidateRemoteKeymapOverridesJson
import java.io.File
import java.security.MessageDigest
import java.util.Locale
import java.util.concurrent.atomic.AtomicLong

data class ColdStartLoadResult(
    val snapshot: FfiColdStartSnapshot,
    val elapsedMs: Double,
)

data class KeymapApprovalRecord(
    val revision: ULong,
    val payloadDigest: String,
)

data class PersistedKeymapApprovalState(
    val approved: KeymapApprovalRecord? = null,
    val rejected: KeymapApprovalRecord? = null,
    val approvedOverridesJson: String? = null,
    val activeOverridesLocallyApproved: Boolean = false,
    val pendingLocalSavePayloadDigest: String? = null,
)

data class BlobThumbnailLoadResult(
    val bytes: ByteArray,
    val fromCache: Boolean,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is BlobThumbnailLoadResult) return false
        return fromCache == other.fromCache && bytes.contentEquals(other.bytes)
    }

    override fun hashCode(): Int {
        var result = bytes.contentHashCode()
        result = 31 * result + fromCache.hashCode()
        return result
    }
}

enum class ExportFormat(
    val displayTitle: String,
    val ffiValue: FfiExportFormat,
) {
    MARKDOWN("Markdown", FfiExportFormat.MARKDOWN),
    RAW("Original File", FfiExportFormat.RAW),
    JSON("JSON", FfiExportFormat.JSON),
}

data class ExportedItem(
    val filename: String,
    val mimeType: String,
    val bytes: ByteArray,
    val textPreview: String? = null,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is ExportedItem) return false
        return filename == other.filename &&
            mimeType == other.mimeType &&
            bytes.contentEquals(other.bytes) &&
            textPreview == other.textPreview
    }

    override fun hashCode(): Int {
        var result = filename.hashCode()
        result = 31 * result + mimeType.hashCode()
        result = 31 * result + bytes.contentHashCode()
        result = 31 * result + (textPreview?.hashCode() ?: 0)
        return result
    }
}

class TypicaRepository(
    private val workspace: TypicaWorkspace,
    val workspaceIdentifier: String = "in-memory",
    pinRateLimitStore: PinRateLimitStore = InMemoryPinRateLimitStore(),
    private val nowMs: () -> Long = { System.currentTimeMillis() },
    val blobsDir: String? = null,
) : AutoCloseable {

    private val pinGate = LocalPinGate(
        workspaceIdentifier = workspaceIdentifier,
        rateLimitStore = pinRateLimitStore,
        nowMs = nowMs,
    )
    private val syncTransportConfigLock = Any()
    private val configCacheLock = Any()
    private var syncTransportConfigured: Boolean = false
    private var activeEndpointKey: String? = null
    private var persistedSyncEndpoint: String? = null
    private val endpointConfigCaches = linkedMapOf<String, MutableMap<String, FfiConfigEntry>>()
    private val pendingEndpointConfigMutations = linkedMapOf<String, MutableMap<String, PendingConfigMutation>>()
    private val nextPendingMutationId = AtomicLong(1L)
    private val configEndpointGeneration = AtomicLong(0L)
    private val staleConfigMutationEpoch = AtomicLong(0L)
    private val endpointConfigCacheFile: File? = resolveEndpointConfigCacheFile(workspaceIdentifier)
    private val keymapApprovalStateFile: File? = resolveKeymapApprovalStateFile(workspaceIdentifier)
    private val keymapApprovalStateLock = Any()
    private var inMemoryKeymapApprovalState: PersistedKeymapApprovalState = PersistedKeymapApprovalState()

    init {
        synchronized(configCacheLock) {
            loadPersistedEndpointConfigCachesLocked()
        }
    }

    companion object {
        const val SYNC_ENDPOINT_CONFIG_KEY = "sync.endpoint"
        const val ACTIVE_THEME_CONFIG_KEY = "theme.active"
        const val CUSTOM_THEME_INDEX_CONFIG_KEY = "theme.custom.index"
        const val KEYMAP_MODE_CONFIG_KEY = "editor.keymap_mode"
        const val KEYMAP_MODE_REMOTE_CONFIG_KEY = "keymap.mode"
        const val KEYMAP_OVERRIDES_CONFIG_KEY = "keymap.overrides"
        const val AI_GLOBAL_ENABLED_CONFIG_KEY = "ai.global_enabled"
        const val MAX_CONFIG_KEY_LENGTH = 128
        val BUILTIN_THEME_IDS = setOf("light", "dark", "high-contrast")
        val DEFAULT_BLOB_CACHE_BYTES: ULong = 128UL * 1024UL * 1024UL

        fun customThemeConfigKey(id: String): String = "theme.custom.$id"

        fun canonicalKeymapPayloadDigest(rawJson: String): String {
            val trimmed = rawJson.trim()
            val canonicalBytes = runCatching {
                val parsed = TypicaJsonCodec.parse(trimmed)
                val canonical = canonicalizeJsonValue(parsed)
                TypicaJsonCodec.encode(canonical, pretty = false).toByteArray(Charsets.UTF_8)
            }.getOrElse {
                trimmed.toByteArray(Charsets.UTF_8)
            }
            val digest = MessageDigest.getInstance("SHA-256").digest(canonicalBytes)
            return digest.joinToString(separator = "") { byte ->
                String.format(Locale.US, "%02x", byte.toInt() and 0xff)
            }
        }

        private fun canonicalizeJsonValue(value: JsonValue): JsonValue {
            return when (value) {
                is JsonValue.Object -> {
                    val sorted = linkedMapOf<String, JsonValue>()
                    for (key in value.entries.keys.sorted()) {
                        val child = value.entries[key] ?: continue
                        sorted[key] = canonicalizeJsonValue(child)
                    }
                    JsonValue.Object(sorted)
                }
                is JsonValue.Array -> JsonValue.Array(value.elements.map { canonicalizeJsonValue(it) })
                else -> value
            }
        }

        fun normalizeEndpointCacheKey(raw: String): String? {
            val uri = EndpointValidator.normalizedEndpointUrl(raw) ?: return null
            val scheme = uri.scheme?.lowercase() ?: return null
            val host = uri.host?.lowercase()?.takeIf { it.isNotBlank() } ?: return null
            return buildString {
                append(scheme)
                append("://")
                val userInfo = uri.rawUserInfo
                if (!userInfo.isNullOrEmpty()) {
                    append(userInfo)
                    append('@')
                }
                append(host)
                if (uri.port != -1) {
                    append(':')
                    append(uri.port)
                }
                val path = uri.rawPath?.trimEnd('/') ?: ""
                if (path.isNotEmpty()) {
                    append(path)
                }
                val query = uri.rawQuery
                if (!query.isNullOrEmpty()) {
                    append('?')
                    append(query)
                }
                val fragment = uri.rawFragment
                if (!fragment.isNullOrEmpty()) {
                    append('#')
                    append(fragment)
                }
            }
        }

        fun open(
            dbPath: String,
            blobsDir: String,
            blobMaxBytes: ULong = DEFAULT_BLOB_CACHE_BYTES,
            pinRateLimitStore: PinRateLimitStore = InMemoryPinRateLimitStore(),
            nowMs: () -> Long = { System.currentTimeMillis() },
        ): TypicaRepository {
            return TypicaRepository(
                workspace = TypicaWorkspace.open(dbPath, blobsDir, blobMaxBytes),
                workspaceIdentifier = dbPath,
                pinRateLimitStore = pinRateLimitStore,
                nowMs = nowMs,
                blobsDir = blobsDir,
            )
        }

        fun openInMemory(
            blobsDir: String,
            pinRateLimitStore: PinRateLimitStore = InMemoryPinRateLimitStore(),
            nowMs: () -> Long = { System.currentTimeMillis() },
        ): TypicaRepository {
            return TypicaRepository(
                workspace = TypicaWorkspace.openInMemory(blobsDir),
                workspaceIdentifier = "in-memory:$blobsDir",
                pinRateLimitStore = pinRateLimitStore,
                nowMs = nowMs,
                blobsDir = blobsDir,
            )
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

    fun updateFolder(
        id: String,
        patch: FfiFolderPatch,
    ): FfiFolder {
        return workspace.updateFolder(id, patch)
    }

    fun deleteFolder(
        id: String,
        permanent: Boolean = false,
    ) {
        workspace.deleteFolder(id, permanent)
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

    fun deleteTag(
        id: String,
        permanent: Boolean = false,
    ) {
        workspace.deleteTag(id, permanent)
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

    fun listTrashedItems(
        kind: FfiItemKind? = null,
        limit: UInt = 200u,
        pageSize: UInt = 200u,
    ): List<FfiItem> {
        val target = limit.toInt()
        if (target <= 0) {
            return emptyList()
        }
        val batchSize = pageSize.coerceAtLeast(1u)
        val trashed = mutableListOf<FfiItem>()
        var offset = 0u
        while (trashed.size < target) {
            val page = listItems(
                kind = kind,
                includeDeleted = true,
                limit = batchSize,
                offset = offset,
            )
            if (page.isEmpty()) {
                break
            }
            for (item in page) {
                if (item.deletedAt != null) {
                    trashed.add(item)
                    if (trashed.size >= target) {
                        break
                    }
                }
            }
            if (page.size < batchSize.toInt()) {
                break
            }
            offset += batchSize
        }
        return trashed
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

    fun uploadBlob(sha256: String) {
        workspace.uploadBlob(sha256)
    }

    fun fetchBlob(sha256: String, pinned: Boolean = false): ByteArray {
        return workspace.fetchBlob(sha256, pinned)
    }

    fun uploadBlobThumbnail(
        sha256: String,
        bytes: ByteArray,
        mimeType: String = "image/webp",
    ) {
        workspace.uploadBlobThumbnail(sha256, bytes, mimeType)
        runCatching { putCachedBlobThumbnail(sha256, bytes) }
    }

    fun fetchBlobThumbnail(sha256: String): ByteArray? {
        val fetched = workspace.fetchBlobThumbnail(sha256)
        if (fetched != null && fetched.isNotEmpty()) {
            runCatching { putCachedBlobThumbnail(sha256, fetched) }
        }
        return fetched
    }

    fun getCachedBlobThumbnail(sha256: String): ByteArray? {
        val file = cachedThumbnailFile(sha256) ?: return null
        if (!file.isFile) {
            return null
        }
        return runCatching { file.readBytes() }.getOrNull()?.takeIf { it.isNotEmpty() }
    }

    fun putCachedBlobThumbnail(sha256: String, bytes: ByteArray) {
        require(isValidSha256(sha256)) { "Invalid sha256: $sha256" }
        require(bytes.isNotEmpty()) { "Thumbnail payload must not be empty" }
        val file = cachedThumbnailFile(sha256) ?: return
        file.parentFile?.let { parent ->
            if (!parent.exists()) {
                parent.mkdirs()
            }
        }
        val tmp = File(file.parentFile, "${file.name}.tmp")
        tmp.writeBytes(bytes)
        if (!tmp.renameTo(file)) {
            file.writeBytes(bytes)
            tmp.delete()
        }
    }

    fun loadBlobThumbnail(sha256: String): BlobThumbnailLoadResult? {
        val cached = runCatching { getCachedBlobThumbnail(sha256) }.getOrNull()
        if (cached != null && cached.isNotEmpty()) {
            return BlobThumbnailLoadResult(bytes = cached, fromCache = true)
        }
        val fetched = fetchBlobThumbnail(sha256)
        if (fetched != null && fetched.isNotEmpty()) {
            return BlobThumbnailLoadResult(bytes = fetched, fromCache = false)
        }
        return null
    }

    private fun cachedThumbnailFile(sha256: String): File? {
        if (!isValidSha256(sha256)) {
            throw IllegalArgumentException("Invalid sha256: $sha256")
        }
        val root = blobsDir ?: return null
        val p1 = sha256.substring(0, 2)
        val p2 = sha256.substring(2, 4)
        return File(File(File(File(root, "thumbs"), p1), p2), sha256)
    }

    private fun isValidSha256(value: String): Boolean {
        return value.length == 64 && value.all { it in '0'..'9' || it in 'a'..'f' }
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

    fun exportItem(
        itemId: String,
        format: ExportFormat,
    ): ExportedItem {
        val exported = workspace.exportItem(itemId, format.ffiValue)
        return ExportedItem(
            filename = exported.filename,
            mimeType = exported.mimeType,
            bytes = exported.bytes,
            textPreview = exported.textPreview,
        )
    }

    fun exportItem(
        itemId: String,
        format: FfiExportFormat,
    ): FfiExportedItem {
        return workspace.exportItem(itemId, format)
    }

    fun listItemRevisions(itemId: String): List<FfiItemRevision> {
        return workspace.listItemRevisions(itemId)
    }

    fun verifyLocalRevisionMatchesItem(itemId: String, revision: ULong): Boolean {
        return workspace.verifyLocalRevisionMatchesItem(itemId, revision)
    }

    fun restoreItemRevision(
        itemId: String,
        revision: ULong,
        actor: String = "android",
    ): FfiItemDetail {
        return workspace.restoreItemRevision(itemId, revision, actor)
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

    fun isVaultFolder(folderId: String?): Boolean {
        val trimmed = folderId?.trim()?.takeIf { it.isNotEmpty() } ?: return false
        val foldersById = runCatching { workspace.listFolders(null, true) }
            .getOrDefault(emptyList())
            .associateBy { it.id }
        val visited = mutableSetOf<String>()
        var currentId: String? = trimmed
        while (currentId != null && visited.add(currentId)) {
            val folder = foldersById[currentId] ?: break
            if (folder.isVault) {
                return true
            }
            currentId = folder.parentId
        }
        return false
    }

    fun isItemVaultIsolated(itemId: String): Boolean {
        val trimmed = itemId.trim()
        if (trimmed.isEmpty()) {
            return false
        }
        val detail = runCatching { workspace.getItem(trimmed) }.getOrNull() ?: return false
        return detail.item.encryptionMode == FfiEncryptionMode.E2EE_V1 || isVaultFolder(detail.item.folderId)
    }

    fun remoteSearch(
        query: String,
        mode: FfiRemoteSearchMode = FfiRemoteSearchMode.HYBRID,
        folderId: String? = null,
        kind: FfiItemKind? = null,
        tagName: String? = null,
        pinnedOnly: Boolean = false,
        limit: UInt = 50u,
        offset: UInt = 0u,
    ): FfiRemoteSearchResult {
        if (isVaultFolder(folderId)) {
            throw VaultIsolationException("Privacy Vault folders are excluded from remote search")
        }
        val targetLimit = limit.toInt().coerceIn(1, 100)
        if (tagName == null && !pinnedOnly) {
            val raw = workspace.remoteSearch(query, mode, folderId, kind, targetLimit.toUInt(), offset)
            val filtered = filterRemoteSearchHits(raw.results)
            return raw.copy(
                results = filtered,
                total = if (filtered.size == raw.results.size) raw.total else filtered.size.toULong(),
            )
        }
        val matches = mutableListOf<FfiRemoteSearchHit>()
        var pageOffset = offset
        var template: FfiRemoteSearchResult? = null
        val seenIds = mutableSetOf<String>()
        val batchSize = 100u
        for (pageIndex in 0 until 5) {
            val page = workspace.remoteSearch(query, mode, folderId, kind, batchSize, pageOffset)
            if (template == null) {
                template = page
            }
            val safeHits = filterRemoteSearchHits(page.results)
            for (hit in safeHits) {
                if (!seenIds.add(hit.itemId)) {
                    continue
                }
                if (tagName != null && !hit.tags.contains(tagName)) {
                    continue
                }
                if (pinnedOnly) {
                    val detail = runCatching { workspace.getItem(hit.itemId) }.getOrNull()
                    if (detail?.item?.pinned != true) {
                        continue
                    }
                }
                matches.add(hit)
                if (matches.size >= targetLimit) {
                    break
                }
            }
            if (matches.size >= targetLimit || page.results.size < batchSize.toInt()) {
                break
            }
            pageOffset += page.results.size.toUInt()
        }
        val base = template ?: return FfiRemoteSearchResult(
            query = query,
            modeRequested = mode,
            modeUsed = "hybrid",
            degraded = false,
            total = 0uL,
            limit = targetLimit.toUInt(),
            offset = offset,
            results = emptyList(),
        )
        return base.copy(
            total = matches.size.toULong(),
            limit = targetLimit.toUInt(),
            offset = offset,
            results = matches,
        )
    }

    fun searchWithMode(
        query: String,
        mode: SearchMode,
        kind: FfiItemKind? = null,
        folderId: String? = null,
        tagName: String? = null,
        pinnedOnly: Boolean = false,
        limit: UInt = 50u,
        offset: UInt = 0u,
    ): WorkspaceSearchResult {
        if (mode == SearchMode.LOCAL) {
            val localHits = search(
                query = query,
                kind = kind,
                folderId = folderId,
                tagName = tagName,
                pinnedOnly = pinnedOnly,
                limit = limit,
                offset = offset,
            )
            return WorkspaceSearchResult(
                modeRequested = mode,
                modeUsed = "local_fts5",
                hits = localHits,
                total = localHits.size.toULong(),
            )
        }
        if (isVaultFolder(folderId)) {
            val localHits = search(
                query = query,
                kind = kind,
                folderId = folderId,
                tagName = tagName,
                pinnedOnly = pinnedOnly,
                limit = limit,
                offset = offset,
            )
            return WorkspaceSearchResult(
                modeRequested = mode,
                modeUsed = "local_vault_fts5",
                hits = localHits,
                total = localHits.size.toULong(),
                degraded = true,
                fellBackToLocal = true,
                fallbackReason = "Privacy Vault folders are excluded from cloud AI search; using local search.",
            )
        }
        val remoteMode = when (mode) {
            SearchMode.HYBRID -> FfiRemoteSearchMode.HYBRID
            SearchMode.SEMANTIC -> FfiRemoteSearchMode.SEMANTIC
            SearchMode.LOCAL -> FfiRemoteSearchMode.FTS
        }
        return try {
            val remote = remoteSearch(
                query = query,
                mode = remoteMode,
                folderId = folderId,
                kind = kind,
                tagName = tagName,
                pinnedOnly = pinnedOnly,
                limit = limit,
                offset = offset,
            )
            val mappedHits = remote.results.map { hit ->
                FfiSearchHit(
                    itemId = hit.itemId,
                    title = hit.title,
                    kind = hit.kind,
                    folderId = hit.folderId,
                    snippet = hit.snippet,
                    score = hit.score,
                    fromVault = false,
                )
            }
            WorkspaceSearchResult(
                modeRequested = mode,
                modeUsed = remote.modeUsed,
                hits = mappedHits,
                remoteHitsByItemId = remote.results.associateBy { it.itemId },
                total = remote.total,
                degraded = remote.degraded,
                fellBackToLocal = false,
            )
        } catch (err: Throwable) {
            val localHits = search(
                query = query,
                kind = kind,
                folderId = folderId,
                tagName = tagName,
                pinnedOnly = pinnedOnly,
                limit = limit,
                offset = offset,
            )
            WorkspaceSearchResult(
                modeRequested = mode,
                modeUsed = "local_fts5_fallback",
                hits = localHits,
                total = localHits.size.toULong(),
                degraded = true,
                fellBackToLocal = true,
                fallbackReason = err.message ?: "Remote search unavailable; using offline local FTS5 search.",
            )
        }
    }

    fun queryGraph(
        folderId: String? = null,
        includeVault: Boolean = false,
    ): FfiGraphSnapshot {
        val allowVault = includeVault && isVaultUnlocked()
        val raw = workspace.queryGraph(folderId, allowVault)
        return sanitizeGraphSnapshot(raw, allowVault = allowVault)
    }

    fun fetchRemoteGraph(folderId: String? = null): FfiGraphSnapshot {
        if (isVaultFolder(folderId)) {
            throw VaultIsolationException("Privacy Vault folders are excluded from remote graph")
        }
        val raw = workspace.fetchRemoteGraph(folderId)
        return sanitizeGraphSnapshot(raw, allowVault = false)
    }

    fun loadGraph(
        folderId: String? = null,
        source: GraphSource = GraphSource.LOCAL,
        includeVault: Boolean = false,
    ): GraphLoadResult {
        if (source == GraphSource.LOCAL) {
            return GraphLoadResult(
                snapshot = queryGraph(folderId = folderId, includeVault = includeVault),
                isRemote = false,
            )
        }
        if (isVaultFolder(folderId)) {
            return GraphLoadResult(
                snapshot = queryGraph(folderId = folderId, includeVault = false),
                isRemote = false,
                fellBackToLocal = true,
                fallbackReason = "Privacy Vault folders are excluded from remote graph.",
            )
        }
        return try {
            GraphLoadResult(
                snapshot = fetchRemoteGraph(folderId = folderId),
                isRemote = true,
            )
        } catch (err: Throwable) {
            GraphLoadResult(
                snapshot = queryGraph(folderId = folderId, includeVault = false),
                isRemote = false,
                fellBackToLocal = true,
                fallbackReason = err.message ?: "Remote graph unavailable; showing local SQLite graph.",
            )
        }
    }

    fun getAiIndexStatus(itemId: String): AiIndexStatusLoadResult {
        val trimmed = itemId.trim()
        if (trimmed.isEmpty()) {
            return AiIndexStatusLoadResult(
                status = null,
                excludedByVault = false,
                offlineFallback = false,
                message = "Item ID must not be empty.",
            )
        }
        if (isItemVaultIsolated(trimmed)) {
            return AiIndexStatusLoadResult(
                status = null,
                excludedByVault = true,
                offlineFallback = false,
                message = "Privacy Vault (e2ee_v1) items are strictly excluded from AI indexing.",
            )
        }
        return try {
            val status = workspace.getAiIndexStatus(trimmed)
            AiIndexStatusLoadResult(
                status = status,
                excludedByVault = false,
                offlineFallback = false,
            )
        } catch (err: Throwable) {
            val msg = err.message.orEmpty()
            if (msg.contains("vault", ignoreCase = true) || msg.contains("e2ee_v1", ignoreCase = true)) {
                AiIndexStatusLoadResult(
                    status = null,
                    excludedByVault = true,
                    offlineFallback = false,
                    message = msg,
                )
            } else {
                AiIndexStatusLoadResult(
                    status = null,
                    excludedByVault = false,
                    offlineFallback = true,
                    message = msg.ifBlank { "Offline: AI index status unavailable." },
                )
            }
        }
    }

    fun triggerAiReindex(itemId: String): AiReindexActionResult {
        val trimmed = itemId.trim()
        if (trimmed.isEmpty()) {
            return AiReindexActionResult(
                result = null,
                excludedByVault = false,
                offlineFallback = false,
                message = "Item ID must not be empty.",
            )
        }
        if (isItemVaultIsolated(trimmed)) {
            return AiReindexActionResult(
                result = null,
                excludedByVault = true,
                offlineFallback = false,
                message = "Privacy Vault (e2ee_v1) items are strictly excluded from AI indexing.",
            )
        }
        return try {
            val res = workspace.triggerAiReindex(trimmed)
            AiReindexActionResult(
                result = res,
                excludedByVault = false,
                offlineFallback = false,
                message = res.reason,
            )
        } catch (err: Throwable) {
            val msg = err.message.orEmpty()
            if (msg.contains("vault", ignoreCase = true) || msg.contains("e2ee_v1", ignoreCase = true)) {
                AiReindexActionResult(
                    result = null,
                    excludedByVault = true,
                    offlineFallback = false,
                    message = msg,
                )
            } else {
                AiReindexActionResult(
                    result = null,
                    excludedByVault = false,
                    offlineFallback = true,
                    message = msg.ifBlank { "Offline: AI reindex requires sync connection." },
                )
            }
        }
    }

    private fun filterRemoteSearchHits(hits: List<FfiRemoteSearchHit>): List<FfiRemoteSearchHit> {
        return hits.filter { hit ->
            !hit.fromVault &&
                !isVaultFolder(hit.folderId) &&
                !isItemVaultIsolated(hit.itemId)
        }
    }

    private fun sanitizeGraphSnapshot(
        snapshot: FfiGraphSnapshot,
        allowVault: Boolean,
    ): FfiGraphSnapshot {
        if (allowVault) {
            val keptIds = snapshot.nodes.mapTo(mutableSetOf()) { it.id }
            val validEdges = snapshot.edges.filter { it.source in keptIds && it.target in keptIds }
            return FfiGraphSnapshot(nodes = snapshot.nodes, edges = validEdges)
        }
        val safeNodes = snapshot.nodes.filter { node ->
            !node.fromVault &&
                !isVaultFolder(node.folderId) &&
                !isItemVaultIsolated(node.id)
        }
        val keptIds = safeNodes.mapTo(mutableSetOf()) { it.id }
        val safeEdges = snapshot.edges.filter { it.source in keptIds && it.target in keptIds }
        return FfiGraphSnapshot(nodes = safeNodes, edges = safeEdges)
    }

    fun outboxPendingCount(): ULong {
        val endpointPending = synchronized(configCacheLock) {
            activeEndpointPendingMutationCountLocked()
        }
        return workspace.outboxPendingCount() + endpointPending
    }

    fun currentConfigEndpointGeneration(): Long = configEndpointGeneration.get()

    fun currentConfigMutationEpoch(): Long = staleConfigMutationEpoch.get()

    fun currentActiveEndpointKey(): String? = synchronized(configCacheLock) { activeEndpointKey }

    fun invalidateInFlightConfigOperations() {
        synchronized(configCacheLock) {
            configEndpointGeneration.incrementAndGet()
        }
    }

    fun getConfig(key: String): String? {
        val trimmed = key.trim()
        if (isInternalLocalConfigKey(trimmed)) {
            return null
        }
        synchronized(configCacheLock) {
            val endpointKey = activeEndpointKey
            if (endpointKey != null) {
                val cache = endpointConfigCaches[endpointKey]
                if (cache != null) {
                    return cache[trimmed]?.valueJson
                }
            }
        }
        return workspace.getConfig(key)
    }

    fun setConfig(
        key: String,
        valueJson: String,
        baseRevision: ULong? = null,
    ): ULong {
        synchronized(configCacheLock) {
            val trimmed = key.trim()
            val revision = workspace.setConfig(key, valueJson, baseRevision)
            val endpointKey = activeEndpointKey
            if (endpointKey != null && !isInternalLocalConfigKey(trimmed)) {
                commitConfigKeyFromStorageLocked(endpointKey, trimmed)
                persistEndpointConfigCachesLocked()
            }
            return revision
        }
    }

    fun getCachedConfig(key: String): FfiConfigEntry? {
        val trimmed = validateConfigKey(key)
        if (isInternalLocalConfigKey(trimmed)) {
            return null
        }
        synchronized(configCacheLock) {
            val endpointKey = activeEndpointKey
            if (endpointKey != null) {
                val cache = endpointConfigCaches[endpointKey]
                if (cache != null) {
                    return cache[trimmed]
                }
            }
        }
        return workspace.getCachedConfig(trimmed)
    }

    fun listCachedConfigs(prefix: String? = null): List<FfiConfigEntry> {
        synchronized(configCacheLock) {
            val endpointKey = activeEndpointKey
            if (endpointKey != null) {
                val cache = endpointConfigCaches[endpointKey]
                if (cache != null) {
                    val values = cache.values.filter { entry ->
                        !isInternalLocalConfigKey(entry.key) &&
                            (prefix.isNullOrEmpty() || entry.key.startsWith(prefix))
                    }
                    return values.sortedBy { it.key }
                }
            }
        }
        return workspace.listCachedConfigs(prefix).filter { !isInternalLocalConfigKey(it.key) }
    }

    fun getCachedAiGlobalEnabled(): FfiAiGlobalPolicy {
        synchronized(configCacheLock) {
            val endpointKey = activeEndpointKey
            if (endpointKey != null) {
                val cache = endpointConfigCaches[endpointKey]
                if (cache != null) {
                    return parseAiGlobalPolicyFromEntry(cache[AI_GLOBAL_ENABLED_CONFIG_KEY])
                }
            }
        }
        return workspace.getCachedAiGlobalEnabled()
    }

    fun setLocalAiGlobalEnabled(
        enabled: Boolean,
        baseRevision: ULong? = null,
        expectedEndpointGeneration: Long? = null,
        expectedMutationEpoch: Long? = null,
    ): FfiAiGlobalPolicy {
        synchronized(configCacheLock) {
            if (expectedEndpointGeneration != null && expectedEndpointGeneration != configEndpointGeneration.get()) {
                throw IllegalStateException("Stale endpoint generation for local AI policy write")
            }
            if (expectedMutationEpoch != null && expectedMutationEpoch != staleConfigMutationEpoch.get()) {
                throw IllegalStateException("Stale mutation epoch for local AI policy write")
            }
            val endpointKey = activeEndpointKey
            if (endpointKey == null) {
                return workspace.setLocalAiGlobalEnabled(enabled, baseRevision)
            }
            val cache = endpointConfigCaches.getOrPut(endpointKey) { linkedMapOf() }
            val existing = cache[AI_GLOBAL_ENABLED_CONFIG_KEY]
            if (baseRevision != null) {
                val actual = existing?.revision ?: 0uL
                if (existing == null || existing.revision != baseRevision) {
                    throw FfiException.Conflict(
                        "Config revision conflict for $AI_GLOBAL_ENABLED_CONFIG_KEY: expected $baseRevision, actual $actual"
                    )
                }
            }
            val effectiveBaseRevision = baseRevision ?: existing?.revision
            val nextRevision = (existing?.revision ?: 0uL) + 1uL
            val updatedAt = nowMs()
            val valueJson = if (enabled) "true" else "false"
            val updatedEntry = FfiConfigEntry(
                key = AI_GLOBAL_ENABLED_CONFIG_KEY,
                valueJson = valueJson,
                revision = nextRevision,
                updatedAt = updatedAt,
            )
            cache[AI_GLOBAL_ENABLED_CONFIG_KEY] = updatedEntry
            val endpointPending = pendingEndpointConfigMutations.getOrPut(endpointKey) { linkedMapOf() }
            val priorPending = endpointPending[AI_GLOBAL_ENABLED_CONFIG_KEY]
            val preservedBaseRevision = if (priorPending != null) {
                priorPending.baseRevision
            } else {
                effectiveBaseRevision
            }
            endpointPending[AI_GLOBAL_ENABLED_CONFIG_KEY] = PendingConfigMutation(
                key = AI_GLOBAL_ENABLED_CONFIG_KEY,
                valueJson = valueJson,
                baseRevision = preservedBaseRevision,
                updatedAt = updatedAt,
                mutationId = nextPendingMutationId.getAndIncrement(),
            )
            persistEndpointConfigCachesLocked()
            return parseAiGlobalPolicyFromEntry(updatedEntry)
        }
    }

    fun getRemoteConfig(key: String): FfiConfigEntry? {
        val trimmed = validateConfigKey(key)
        val ctx = captureConfigOpContext()
        val entry = workspace.getRemoteConfig(trimmed)
        commitRemoteConfigEntryIfCurrent(
            ctx = ctx,
            trimmedKey = trimmed,
            directEntry = entry,
            trustReturnedEntryDirectly = false,
        )
        return entry
    }

    fun putRemoteConfig(
        key: String,
        valueJson: String,
        baseRevision: ULong? = null,
    ): FfiConfigEntry {
        val trimmed = validateConfigKey(key)
        val ctx = captureConfigOpContext()
        val entry = workspace.putRemoteConfig(trimmed, valueJson, baseRevision)
        commitRemoteConfigEntryIfCurrent(
            ctx = ctx,
            trimmedKey = entry.key,
            directEntry = entry,
            trustReturnedEntryDirectly = true,
        )
        return entry
    }

    fun getAiGlobalEnabled(): FfiAiGlobalPolicy {
        val ctx = captureConfigOpContext()
        val policy = workspace.getAiGlobalEnabled()
        val fallbackEntry = if (policy.configured) {
            FfiConfigEntry(
                key = policy.key,
                valueJson = if (policy.enabled) "true" else "false",
                revision = policy.revision ?: 0uL,
                updatedAt = policy.updatedAt ?: 0L,
            )
        } else {
            null
        }
        commitRemoteConfigEntryIfCurrent(
            ctx = ctx,
            trimmedKey = AI_GLOBAL_ENABLED_CONFIG_KEY,
            directEntry = fallbackEntry,
            trustReturnedEntryDirectly = false,
        )
        return policy
    }

    fun setAiGlobalEnabled(
        enabled: Boolean,
        baseRevision: ULong? = null,
    ): FfiAiGlobalPolicy {
        val ctx = captureConfigOpContext()
        val policy = workspace.setAiGlobalEnabled(enabled, baseRevision)
        val entry = FfiConfigEntry(
            key = policy.key,
            valueJson = if (policy.enabled) "true" else "false",
            revision = policy.revision ?: 0uL,
            updatedAt = policy.updatedAt ?: 0L,
        )
        commitRemoteConfigEntryIfCurrent(
            ctx = ctx,
            trimmedKey = AI_GLOBAL_ENABLED_CONFIG_KEY,
            directEntry = entry,
            trustReturnedEntryDirectly = true,
        )
        return policy
    }

    fun listThemePresets(): List<FfiResolvedTheme> {
        return builtinThemePresets()
    }

    fun resolveThemeById(id: String): FfiResolvedTheme {
        return resolveTheme(id)
    }

    fun resolveCustomTheme(json: String): FfiResolvedTheme {
        return resolveCustomThemeJson(json)
    }

    fun listCustomThemeIds(): List<String> {
        val raw = getConfig(CUSTOM_THEME_INDEX_CONFIG_KEY) ?: return emptyList()
        val parsed = runCatching { TypicaJsonCodec.parse(raw) }.getOrNull() as? JsonValue.Array ?: return emptyList()
        return parsed.elements.mapNotNull { TypicaJsonCodec.asString(it) }
    }

    fun loadCustomThemeJson(id: String): String? {
        return getConfig(customThemeConfigKey(id))
    }

    fun loadCustomThemes(): List<FfiResolvedTheme> {
        val resolved = mutableListOf<FfiResolvedTheme>()
        for (id in listCustomThemeIds()) {
            val json = loadCustomThemeJson(id) ?: continue
            val theme = runCatching { resolveCustomThemeJson(json) }.getOrNull() ?: continue
            resolved.add(theme)
        }
        return resolved
    }

    fun resolveConfiguredActiveTheme(fallback: FfiResolvedTheme): FfiResolvedTheme {
        val rawActive = getConfig(ACTIVE_THEME_CONFIG_KEY) ?: return fallback
        val parsed = runCatching { TypicaJsonCodec.parse(rawActive) }.getOrNull()
        val activeId = TypicaJsonCodec.asString(parsed) ?: return fallback
        if (activeId in BUILTIN_THEME_IDS) {
            return if (activeId == fallback.id) {
                fallback
            } else {
                runCatching { resolveTheme(activeId) }.getOrDefault(fallback)
            }
        }
        val customJson = loadCustomThemeJson(activeId) ?: return fallback
        return runCatching { resolveCustomThemeJson(customJson) }.getOrDefault(fallback)
    }

    fun saveCustomThemeJson(
        id: String,
        json: String,
        activate: Boolean = true,
    ): FfiResolvedTheme {
        val resolved = resolveCustomThemeJson(json)
        val canonicalId = resolved.id
        require(canonicalId == id) { "Custom theme id mismatch: expected $id, got $canonicalId" }
        require(canonicalId !in BUILTIN_THEME_IDS) { "Cannot overwrite built-in theme preset $canonicalId" }
        setConfig(customThemeConfigKey(canonicalId), json, null)
        val ids = listCustomThemeIds().toMutableList()
        if (!ids.contains(canonicalId)) {
            ids.add(canonicalId)
            val indexJson = TypicaJsonCodec.encode(
                JsonValue.Array(ids.map { JsonValue.Str(it) }),
                pretty = false,
            )
            setConfig(CUSTOM_THEME_INDEX_CONFIG_KEY, indexJson, null)
        }
        if (activate) {
            setConfig(ACTIVE_THEME_CONFIG_KEY, encodeJsonString(canonicalId), null)
        }
        return resolved
    }

    fun setActiveTheme(id: String): FfiResolvedTheme {
        val resolved = if (id in BUILTIN_THEME_IDS) {
            resolveTheme(id)
        } else {
            val customJson = loadCustomThemeJson(id)
            if (customJson != null) {
                resolveCustomThemeJson(customJson)
            } else {
                resolveTheme(id)
            }
        }
        setConfig(ACTIVE_THEME_CONFIG_KEY, encodeJsonString(resolved.id), null)
        return resolved
    }

    fun listCommands(): List<FfiCommandDescriptor> {
        return listKeymapCommands()
    }

    fun validateKeymapOverridesJson(json: String) {
        ffiValidateKeymapOverridesJson(json)
    }

    fun validateRemoteKeymapOverridesJson(json: String, locallyApproved: Boolean) {
        ffiValidateRemoteKeymapOverridesJson(json, locallyApproved)
    }

    fun listSensitiveRemoteKeymapCommands(json: String): List<String> {
        return ffiListSensitiveRemoteKeymapCommands(json)
    }

    fun loadKeymapApprovalState(): PersistedKeymapApprovalState {
        synchronized(keymapApprovalStateLock) {
            val file = keymapApprovalStateFile ?: return inMemoryKeymapApprovalState
            if (!file.isFile) {
                return inMemoryKeymapApprovalState
            }
            val parsed = runCatching {
                TypicaJsonCodec.parse(file.readText(Charsets.UTF_8)) as? JsonValue.Object
            }.getOrNull() ?: return PersistedKeymapApprovalState()
            val loaded = decodeKeymapApprovalState(parsed)
            inMemoryKeymapApprovalState = loaded
            return loaded
        }
    }

    fun saveKeymapApprovalState(state: PersistedKeymapApprovalState) {
        synchronized(keymapApprovalStateLock) {
            inMemoryKeymapApprovalState = state
            val file = keymapApprovalStateFile ?: return
            val payload = encodeKeymapApprovalState(state)
            runCatching {
                val parent = file.parentFile
                if (parent != null && !parent.exists()) {
                    parent.mkdirs()
                }
                val tmp = File(parent, "${file.name}.tmp")
                tmp.writeText(payload, Charsets.UTF_8)
                if (!tmp.renameTo(file)) {
                    file.writeText(payload, Charsets.UTF_8)
                    tmp.delete()
                }
            }
        }
    }

    fun encodeKeymapModeJson(mode: FfiKeymapMode): String {
        return when (mode) {
            FfiKeymapMode.DEFAULT -> "\"default\""
            FfiKeymapMode.VIM -> "\"vim\""
            FfiKeymapMode.EMACS -> "\"emacs\""
        }
    }

    fun parseKeymapModeJson(rawJson: String?): FfiKeymapMode? {
        val raw = rawJson?.trim()?.takeIf { it.isNotEmpty() } ?: return null
        val parsed = runCatching { TypicaJsonCodec.parse(raw) }.getOrNull()
        val str = TypicaJsonCodec.asString(parsed)?.trim()?.lowercase() ?: return null
        return when (str) {
            "default" -> FfiKeymapMode.DEFAULT
            "vim" -> FfiKeymapMode.VIM
            "emacs" -> FfiKeymapMode.EMACS
            else -> null
        }
    }

    fun resolveConfiguredKeymapMode(fallback: FfiKeymapMode): FfiKeymapMode {
        for (key in listOf(KEYMAP_MODE_REMOTE_CONFIG_KEY, KEYMAP_MODE_CONFIG_KEY)) {
            val rawJson = runCatching { getCachedConfig(key)?.valueJson }.getOrNull()
                ?: runCatching { getConfig(key) }.getOrNull()
            val mode = parseKeymapModeJson(rawJson)
            if (mode != null) {
                return mode
            }
        }
        return fallback
    }

    fun resolveConfiguredKeymapOverridesJson(): String? {
        val rawJson = runCatching { getCachedConfig(KEYMAP_OVERRIDES_CONFIG_KEY)?.valueJson }.getOrNull()
            ?: runCatching { getConfig(KEYMAP_OVERRIDES_CONFIG_KEY) }.getOrNull()
            ?: return null
        val trimmed = rawJson.trim()
        if (trimmed.isEmpty() || trimmed == "null") {
            return null
        }
        return if (runCatching { validateKeymapOverridesJson(trimmed) }.isSuccess) {
            trimmed
        } else {
            null
        }
    }

    fun setKeymapMode(mode: FfiKeymapMode): FfiKeymapMode {
        val raw = encodeKeymapModeJson(mode)
        setConfig(KEYMAP_MODE_CONFIG_KEY, raw, null)
        setConfig(KEYMAP_MODE_REMOTE_CONFIG_KEY, raw, null)
        return mode
    }

    fun setLocalPin(pin: String) {
        val trimmed = pin.trim()
        require(trimmed.length >= 4) { "Local PIN must be at least 4 characters" }
        workspace.setLocalPin(trimmed)
        pinGate.reset()
    }

    fun verifyLocalPin(pin: String): Boolean {
        pinGate.ensureNotLockedOut()
        val trimmed = pin.trim()
        if (trimmed.isEmpty()) {
            return false
        }
        val verified = workspace.verifyLocalPin(trimmed)
        return if (verified) {
            pinGate.reset()
            true
        } else {
            pinGate.recordFailedAttempt()
            false
        }
    }

    fun resetPinRateLimit() {
        pinGate.reset()
    }

    fun pinFailedAttempts(): Int {
        return pinGate.failedAttempts()
    }

    fun pinLockoutRemainingSeconds(): Int {
        return pinGate.lockoutRemainingSeconds()
    }

    fun setupVault(passphrase: String): FfiVaultSetupResult {
        return workspace.setupVault(passphrase)
    }

    fun importVaultParams(vaultKdfSalt: String, vaultKeyCheck: String) {
        workspace.importVaultParams(vaultKdfSalt, vaultKeyCheck)
    }

    fun unlockVault(passphrase: String): Boolean {
        return workspace.unlockVault(passphrase)
    }

    fun unlockVaultWithRecoveryKey(recoveryInput: String): Boolean {
        return workspace.unlockVaultWithRecoveryKey(recoveryInput)
    }

    fun recoverVaultWithRecoveryKey(
        recoveryInput: String,
        newPassphrase: String,
    ): FfiVaultSetupResult {
        return workspace.recoverVaultWithRecoveryKey(recoveryInput, newPassphrase)
    }

    fun recoverVaultWithRemoteSync(
        recoveryInput: String,
        newPassphrase: String,
        actor: String = "android",
    ): FfiVaultRotationResult {
        if (isSyncConfigured()) {
            return workspace.recoverVaultWithRemoteSync(recoveryInput, newPassphrase, actor)
        }
        val local = workspace.recoverVaultWithRecoveryKey(recoveryInput, newPassphrase)
        return FfiVaultRotationResult(
            vaultKdfSalt = local.vaultKdfSalt,
            vaultKeyCheck = local.vaultKeyCheck,
            recoveryKeyMnemonic = local.recoveryKeyMnemonic,
            recoveryKeyBase32 = local.recoveryKeyBase32,
            rekeyedItems = 0uL,
            rekeyedRevisionsCount = 0uL,
            syncedRemote = false,
            pushedAcked = 0uL,
            pendingOutbox = outboxPendingCount(),
            incompleteRemoteRotation = false,
            pushError = null,
        )
    }

    fun isSyncConfigured(): Boolean = synchronized(syncTransportConfigLock) { syncTransportConfigured }

    fun lockVault() {
        workspace.lockVault()
    }

    fun isVaultUnlocked(): Boolean {
        return workspace.isVaultUnlocked()
    }

    fun getPersistedSyncEndpoint(): String? {
        synchronized(configCacheLock) {
            return getPersistedSyncEndpointLocked()
        }
    }

    private fun getPersistedSyncEndpointLocked(): String? {
        persistedSyncEndpoint?.let { return it }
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
        val normalizedKey = normalizeEndpointCacheKey(normalizedStr)
            ?: throw IllegalArgumentException("Remote cleartext http:// endpoints are not permitted for sync")
        synchronized(syncTransportConfigLock) {
            synchronized(configCacheLock) {
                val previousKey = activeEndpointKey
                if (previousKey == null) {
                    if (endpointConfigCaches.isEmpty()) {
                        val storageEntries = workspace.listCachedConfigs(null)
                            .filter { !isInternalLocalConfigKey(it.key) }
                        val legacyEndpoint = getPersistedSyncEndpointLocked()
                            ?.let { normalizeEndpointCacheKey(it) }
                        if (legacyEndpoint == null || legacyEndpoint == normalizedKey) {
                            val seeded = linkedMapOf<String, FfiConfigEntry>()
                            for (entry in storageEntries) {
                                seeded[entry.key] = entry
                            }
                            endpointConfigCaches[normalizedKey] = seeded
                        } else {
                            val legacyCache = linkedMapOf<String, FfiConfigEntry>()
                            for (entry in storageEntries) {
                                legacyCache[entry.key] = entry
                            }
                            endpointConfigCaches[legacyEndpoint] = legacyCache
                            endpointConfigCaches.getOrPut(normalizedKey) { linkedMapOf() }
                        }
                    } else {
                        endpointConfigCaches.getOrPut(normalizedKey) { linkedMapOf() }
                    }
                    activeEndpointKey = normalizedKey
                } else if (previousKey != normalizedKey) {
                    configEndpointGeneration.incrementAndGet()
                    staleConfigMutationEpoch.incrementAndGet()
                    activeEndpointKey = normalizedKey
                    endpointConfigCaches.getOrPut(normalizedKey) { linkedMapOf() }
                }
                workspace.configureSync(
                    FfiSyncConfig(
                        baseUrl = normalizedStr,
                        bearerToken = bearerToken,
                        deviceId = deviceId,
                    )
                )
                syncTransportConfigured = !bearerToken.isNullOrBlank()
                persistedSyncEndpoint = normalizedStr
                persistEndpointConfigCachesLocked()
            }
        }
    }

    fun clearSyncConfiguration() {
        synchronized(syncTransportConfigLock) {
            synchronized(configCacheLock) {
                configEndpointGeneration.incrementAndGet()
                staleConfigMutationEpoch.incrementAndGet()
                syncTransportConfigured = false
                workspace.configureSync(
                    FfiSyncConfig(
                        baseUrl = "http://127.0.0.1:9",
                        bearerToken = null,
                        deviceId = null,
                    )
                )
            }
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

    private fun hasPendingMutationsForActiveEndpoint(): Boolean {
        synchronized(configCacheLock) {
            val endpointKey = activeEndpointKey ?: return false
            return !pendingEndpointConfigMutations[endpointKey].isNullOrEmpty()
        }
    }

    private fun pushPreExistingOutboxIfNeeded(): FfiSyncReport? {
        if (!hasPendingMutationsForActiveEndpoint()) {
            return null
        }
        if (workspace.outboxPendingCount() == 0uL) {
            return null
        }
        return workspace.pushNow()
    }

    fun syncNow(): FfiSyncReport {
        val (ctx, beforeByKey) = captureSyncConfigDiffContext()
        val prePush = pushPreExistingOutboxIfNeeded()
        val flushed = flushPendingEndpointConfigMutations()
        val report = workspace.syncNow()
        reconcileConfigDiffAfterSync(ctx, beforeByKey)
        return report.copy(
            pushedAcked = report.pushedAcked + (prePush?.pushedAcked ?: 0uL) + flushed.acked,
            pushedRejected = report.pushedRejected + (prePush?.pushedRejected ?: 0uL) + flushed.rejected,
            outboxPending = outboxPendingCount(),
        )
    }

    fun pushNow(): FfiSyncReport {
        val (ctx, beforeByKey) = captureSyncConfigDiffContext()
        val prePush = pushPreExistingOutboxIfNeeded()
        val flushed = flushPendingEndpointConfigMutations()
        val report = if (prePush == null || workspace.outboxPendingCount() > 0uL) {
            workspace.pushNow()
        } else {
            prePush
        }
        val extraAcked = if (prePush != null && report !== prePush) prePush.pushedAcked else 0uL
        val extraRejected = if (prePush != null && report !== prePush) prePush.pushedRejected else 0uL
        reconcileConfigDiffAfterSync(ctx, beforeByKey)
        return report.copy(
            pushedAcked = report.pushedAcked + extraAcked + flushed.acked,
            pushedRejected = report.pushedRejected + extraRejected + flushed.rejected,
            outboxPending = outboxPendingCount(),
        )
    }

    fun pullNow(): FfiSyncReport {
        val (ctx, beforeByKey) = captureSyncConfigDiffContext()
        val report = workspace.pullNow()
        reconcileConfigDiffAfterSync(ctx, beforeByKey)
        return report.copy(outboxPending = outboxPendingCount())
    }

    fun watchSyncOnce(
        maxEvents: ULong? = null,
        timeoutSecs: ULong? = null,
        pullOnly: Boolean = false,
    ): FfiWatchReport {
        val (ctx, beforeByKey) = captureSyncConfigDiffContext()
        val prePush = if (pullOnly) null else pushPreExistingOutboxIfNeeded()
        val flushed = if (pullOnly) {
            PendingFlushResult(acked = 0uL, rejected = 0uL)
        } else {
            flushPendingEndpointConfigMutations()
        }
        val report = workspace.watchSyncOnce(maxEvents, timeoutSecs, pullOnly)
        reconcileConfigDiffAfterSync(ctx, beforeByKey)
        val pushedExtra = if (
            flushed.acked > 0uL ||
            flushed.rejected > 0uL ||
            (prePush != null && (prePush.pushedAcked > 0uL || prePush.pushedRejected > 0uL))
        ) {
            1uL
        } else {
            0uL
        }
        return report.copy(pushesRun = report.pushesRun + pushedExtra)
    }

    private data class ConfigOpContext(
        val endpointGen: Long,
        val endpointKey: String?,
        val staleEpochBefore: Long,
    )

    private data class PendingConfigMutation(
        val key: String,
        val valueJson: String,
        val baseRevision: ULong?,
        val updatedAt: Long,
        val mutationId: Long,
    )

    private data class PendingFlushResult(
        val acked: ULong,
        val rejected: ULong,
    )

    private fun validateConfigKey(key: String): String {
        val trimmed = key.trim()
        require(trimmed.isNotEmpty() && trimmed.length <= MAX_CONFIG_KEY_LENGTH) {
            "Config key must be between 1 and $MAX_CONFIG_KEY_LENGTH characters"
        }
        return trimmed
    }

    private fun captureConfigOpContext(): ConfigOpContext {
        synchronized(configCacheLock) {
            return ConfigOpContext(
                endpointGen = configEndpointGeneration.get(),
                endpointKey = activeEndpointKey,
                staleEpochBefore = staleConfigMutationEpoch.get(),
            )
        }
    }

    private fun isInternalLocalConfigKey(key: String): Boolean {
        return key.trim() == SYNC_ENDPOINT_CONFIG_KEY
    }

    private fun activeEndpointPendingMutationCountLocked(): ULong {
        val endpointKey = activeEndpointKey ?: return 0uL
        return (pendingEndpointConfigMutations[endpointKey]?.size ?: 0).toULong()
    }

    private fun hasPendingConfigMutationLocked(endpointKey: String, trimmedKey: String): Boolean {
        return pendingEndpointConfigMutations[endpointKey]?.containsKey(trimmedKey) == true
    }

    private fun resolveEndpointConfigCacheFile(workspaceId: String): File? {
        return resolveWorkspaceSidecarFile(workspaceId, "endpoint-config-cache.json")
    }

    private fun resolveKeymapApprovalStateFile(workspaceId: String): File? {
        return resolveWorkspaceSidecarFile(workspaceId, "keymap-approval.json")
    }

    private fun resolveWorkspaceSidecarFile(workspaceId: String, suffix: String): File? {
        val trimmed = workspaceId.trim()
        if (trimmed.isEmpty() || trimmed == "in-memory" || trimmed.startsWith("in-memory:")) {
            return null
        }
        val dbFile = runCatching { File(trimmed).canonicalFile }.getOrElse { File(trimmed).absoluteFile }
        val parent = dbFile.parentFile ?: return null
        return File(parent, "${dbFile.name}.$suffix")
    }

    private fun encodeKeymapApprovalRecord(record: KeymapApprovalRecord?): JsonValue {
        if (record == null) {
            return JsonValue.Null
        }
        return JsonValue.Object(
            linkedMapOf(
                "revision" to JsonValue.Num(record.revision.toString()),
                "payload_digest" to JsonValue.Str(record.payloadDigest),
            )
        )
    }

    private fun decodeKeymapApprovalRecord(raw: JsonValue?): KeymapApprovalRecord? {
        val obj = raw as? JsonValue.Object ?: return null
        val revision = (obj.entries["revision"] as? JsonValue.Num)?.raw?.toULongOrNull() ?: return null
        val digest = TypicaJsonCodec.asString(obj.entries["payload_digest"])?.takeIf { it.isNotEmpty() } ?: return null
        return KeymapApprovalRecord(revision = revision, payloadDigest = digest)
    }

    private fun encodeKeymapApprovalState(state: PersistedKeymapApprovalState): String {
        val root = linkedMapOf<String, JsonValue>(
            "version" to JsonValue.Num("1"),
            "approved" to encodeKeymapApprovalRecord(state.approved),
            "rejected" to encodeKeymapApprovalRecord(state.rejected),
            "approved_overrides_json" to (state.approvedOverridesJson?.let { JsonValue.Str(it) } ?: JsonValue.Null),
            "active_overrides_locally_approved" to JsonValue.Bool(state.activeOverridesLocallyApproved),
            "pending_local_save_payload_digest" to (
                state.pendingLocalSavePayloadDigest?.let { JsonValue.Str(it) } ?: JsonValue.Null
            ),
        )
        return TypicaJsonCodec.encode(JsonValue.Object(root), pretty = false)
    }

    private fun decodeKeymapApprovalState(obj: JsonValue.Object): PersistedKeymapApprovalState {
        return PersistedKeymapApprovalState(
            approved = decodeKeymapApprovalRecord(obj.entries["approved"]),
            rejected = decodeKeymapApprovalRecord(obj.entries["rejected"]),
            approvedOverridesJson = TypicaJsonCodec.asString(obj.entries["approved_overrides_json"]),
            activeOverridesLocallyApproved = TypicaJsonCodec.asBoolean(obj.entries["active_overrides_locally_approved"]) ?: false,
            pendingLocalSavePayloadDigest = TypicaJsonCodec.asString(obj.entries["pending_local_save_payload_digest"]),
        )
    }

    private fun loadPersistedEndpointConfigCachesLocked() {
        val file = endpointConfigCacheFile ?: return
        if (!file.isFile) {
            return
        }
        val parsed = runCatching {
            TypicaJsonCodec.parse(file.readText(Charsets.UTF_8)) as? JsonValue.Object
        }.getOrNull() ?: return
        val endpointsObj = parsed.entries["endpoints"] as? JsonValue.Object
        if (endpointsObj != null) {
            for ((endpointKey, rawMap) in endpointsObj.entries) {
                val normalizedEndpoint = normalizeEndpointCacheKey(endpointKey)
                    ?: continue
                val mapObj = rawMap as? JsonValue.Object ?: continue
                val restored = endpointConfigCaches.getOrPut(normalizedEndpoint) { linkedMapOf() }
                for ((configKey, rawEntry) in mapObj.entries) {
                    if (isInternalLocalConfigKey(configKey)) {
                        continue
                    }
                    val entryObj = rawEntry as? JsonValue.Object ?: continue
                    val key = TypicaJsonCodec.asString(entryObj.entries["key"]) ?: configKey
                    if (isInternalLocalConfigKey(key)) {
                        continue
                    }
                    val valueJson = TypicaJsonCodec.asString(entryObj.entries["value_json"]) ?: continue
                    val revision = (entryObj.entries["revision"] as? JsonValue.Num)?.raw?.toULongOrNull() ?: continue
                    val updatedAt = TypicaJsonCodec.asLong(entryObj.entries["updated_at"]) ?: continue
                    restored[key] = FfiConfigEntry(
                        key = key,
                        valueJson = valueJson,
                        revision = revision,
                        updatedAt = updatedAt,
                    )
                }
            }
        }
        val pendingRoot = parsed.entries["pending_mutations"] as? JsonValue.Object
        if (pendingRoot != null) {
            for ((endpointKey, rawMap) in pendingRoot.entries) {
                val normalizedEndpoint = normalizeEndpointCacheKey(endpointKey)
                    ?: continue
                val mapObj = rawMap as? JsonValue.Object ?: continue
                val restored = pendingEndpointConfigMutations.getOrPut(normalizedEndpoint) { linkedMapOf() }
                for ((configKey, rawMutation) in mapObj.entries) {
                    if (isInternalLocalConfigKey(configKey)) {
                        continue
                    }
                    val mutObj = rawMutation as? JsonValue.Object ?: continue
                    val key = TypicaJsonCodec.asString(mutObj.entries["key"]) ?: configKey
                    if (isInternalLocalConfigKey(key)) {
                        continue
                    }
                    val valueJson = TypicaJsonCodec.asString(mutObj.entries["value_json"]) ?: continue
                    val baseRevision = (mutObj.entries["base_revision"] as? JsonValue.Num)?.raw?.toULongOrNull()
                    val updatedAt = TypicaJsonCodec.asLong(mutObj.entries["updated_at"]) ?: continue
                    restored[key] = PendingConfigMutation(
                        key = key,
                        valueJson = valueJson,
                        baseRevision = baseRevision,
                        updatedAt = updatedAt,
                        mutationId = nextPendingMutationId.getAndIncrement(),
                    )
                }
                if (restored.isEmpty()) {
                    pendingEndpointConfigMutations.remove(normalizedEndpoint)
                }
            }
        }
        val savedActive = TypicaJsonCodec.asString(parsed.entries["active_endpoint"])
            ?.let { normalizeEndpointCacheKey(it) }
        if (savedActive != null) {
            endpointConfigCaches.getOrPut(savedActive) { linkedMapOf() }
            activeEndpointKey = savedActive
        }
        val savedPersistedEndpoint = TypicaJsonCodec.asString(parsed.entries["persisted_sync_endpoint"])
            ?.let { EndpointValidator.normalizedEndpointUrl(it)?.toString() }
        if (savedPersistedEndpoint != null) {
            persistedSyncEndpoint = savedPersistedEndpoint
        }
    }

    private fun persistEndpointConfigCachesLocked() {
        val file = endpointConfigCacheFile ?: return
        val endpointsObj = linkedMapOf<String, JsonValue>()
        for ((endpointKey, entries) in endpointConfigCaches) {
            val entriesObj = linkedMapOf<String, JsonValue>()
            for ((key, entry) in entries) {
                if (isInternalLocalConfigKey(key)) {
                    continue
                }
                entriesObj[key] = JsonValue.Object(
                    linkedMapOf(
                        "key" to JsonValue.Str(entry.key),
                        "value_json" to JsonValue.Str(entry.valueJson),
                        "revision" to JsonValue.Num(entry.revision.toString()),
                        "updated_at" to JsonValue.Num(entry.updatedAt.toString()),
                    )
                )
            }
            endpointsObj[endpointKey] = JsonValue.Object(entriesObj)
        }
        val pendingObj = linkedMapOf<String, JsonValue>()
        for ((endpointKey, mutations) in pendingEndpointConfigMutations) {
            if (mutations.isEmpty()) {
                continue
            }
            val mutationsObj = linkedMapOf<String, JsonValue>()
            for ((key, mutation) in mutations) {
                if (isInternalLocalConfigKey(key)) {
                    continue
                }
                mutationsObj[key] = JsonValue.Object(
                    linkedMapOf(
                        "key" to JsonValue.Str(mutation.key),
                        "value_json" to JsonValue.Str(mutation.valueJson),
                        "base_revision" to (mutation.baseRevision?.let { JsonValue.Num(it.toString()) } ?: JsonValue.Null),
                        "updated_at" to JsonValue.Num(mutation.updatedAt.toString()),
                    )
                )
            }
            if (mutationsObj.isNotEmpty()) {
                pendingObj[endpointKey] = JsonValue.Object(mutationsObj)
            }
        }
        val rootObj = linkedMapOf<String, JsonValue>(
            "version" to JsonValue.Num("1"),
            "active_endpoint" to (activeEndpointKey?.let { JsonValue.Str(it) } ?: JsonValue.Null),
            "persisted_sync_endpoint" to (persistedSyncEndpoint?.let { JsonValue.Str(it) } ?: JsonValue.Null),
            "endpoints" to JsonValue.Object(endpointsObj),
            "pending_mutations" to JsonValue.Object(pendingObj),
        )
        val payload = TypicaJsonCodec.encode(JsonValue.Object(rootObj), pretty = false)
        runCatching {
            val parent = file.parentFile
            if (parent != null && !parent.exists()) {
                parent.mkdirs()
            }
            val tmp = File(parent, "${file.name}.tmp")
            tmp.writeText(payload, Charsets.UTF_8)
            if (!tmp.renameTo(file)) {
                file.writeText(payload, Charsets.UTF_8)
                tmp.delete()
            }
        }
    }

    private fun commitConfigKeyFromStorageLocked(endpointKey: String, trimmedKey: String) {
        if (isInternalLocalConfigKey(trimmedKey)) {
            return
        }
        val cache = endpointConfigCaches.getOrPut(endpointKey) { linkedMapOf() }
        val stored = workspace.getCachedConfig(trimmedKey)
        if (stored != null) {
            cache[trimmedKey] = stored
        } else {
            cache.remove(trimmedKey)
        }
    }

    private fun commitRemoteConfigEntryIfCurrent(
        ctx: ConfigOpContext,
        trimmedKey: String,
        directEntry: FfiConfigEntry?,
        trustReturnedEntryDirectly: Boolean,
    ) {
        synchronized(configCacheLock) {
            if (ctx.endpointGen != configEndpointGeneration.get() || ctx.endpointKey == null) {
                staleConfigMutationEpoch.incrementAndGet()
                return
            }
            if (isInternalLocalConfigKey(trimmedKey)) {
                return
            }
            val cache = endpointConfigCaches.getOrPut(ctx.endpointKey) { linkedMapOf() }
            if (trustReturnedEntryDirectly) {
                val endpointPending = pendingEndpointConfigMutations[ctx.endpointKey]
                if (endpointPending != null && endpointPending.remove(trimmedKey) != null && endpointPending.isEmpty()) {
                    pendingEndpointConfigMutations.remove(ctx.endpointKey)
                }
            } else if (hasPendingConfigMutationLocked(ctx.endpointKey, trimmedKey)) {
                return
            }
            if (!trustReturnedEntryDirectly && ctx.staleEpochBefore == staleConfigMutationEpoch.get()) {
                commitConfigKeyFromStorageLocked(ctx.endpointKey, trimmedKey)
                persistEndpointConfigCachesLocked()
                return
            }
            if (directEntry != null) {
                cache[trimmedKey] = directEntry
            } else {
                cache.remove(trimmedKey)
            }
            persistEndpointConfigCachesLocked()
        }
    }

    private sealed interface PendingFlushOutcome {
        data class Applied(val entry: FfiConfigEntry) : PendingFlushOutcome
        data class Conflict(val latestResult: Result<FfiConfigEntry?>) : PendingFlushOutcome
    }

    private fun flushPendingEndpointConfigMutations(): PendingFlushResult {
        val (ctx, pendingList) = synchronized(configCacheLock) {
            val endpointKey = activeEndpointKey
            val captured = ConfigOpContext(
                endpointGen = configEndpointGeneration.get(),
                endpointKey = endpointKey,
                staleEpochBefore = staleConfigMutationEpoch.get(),
            )
            val snapshot = if (endpointKey == null) {
                emptyList()
            } else {
                pendingEndpointConfigMutations[endpointKey]
                    ?.values
                    ?.sortedBy { it.key }
                    ?.toList()
                    .orEmpty()
            }
            captured to snapshot
        }
        val targetEndpointKey = ctx.endpointKey ?: return PendingFlushResult(acked = 0uL, rejected = 0uL)
        if (pendingList.isEmpty()) {
            return PendingFlushResult(acked = 0uL, rejected = 0uL)
        }
        var acked = 0uL
        var rejected = 0uL
        for (pending in pendingList) {
            var abortedForEndpointChange = false
            synchronized(syncTransportConfigLock) {
                val stillMatchesActiveEndpoint = synchronized(configCacheLock) {
                    ctx.endpointGen == configEndpointGeneration.get() && activeEndpointKey == targetEndpointKey
                }
                if (!stillMatchesActiveEndpoint) {
                    abortedForEndpointChange = true
                    return@synchronized
                }
                val outcome = try {
                    PendingFlushOutcome.Applied(
                        workspace.putRemoteConfig(pending.key, pending.valueJson, pending.baseRevision)
                    )
                } catch (_: FfiException.Conflict) {
                    PendingFlushOutcome.Conflict(
                        runCatching { workspace.getRemoteConfig(pending.key) }
                    )
                }
                synchronized(configCacheLock) {
                    val endpointPending = pendingEndpointConfigMutations[targetEndpointKey]
                    val currentPending = endpointPending?.get(pending.key)
                    when (outcome) {
                        is PendingFlushOutcome.Applied -> {
                            val remoteEntry = outcome.entry
                            if (currentPending != null && currentPending.mutationId == pending.mutationId) {
                                endpointPending.remove(pending.key)
                                if (endpointPending.isEmpty()) {
                                    pendingEndpointConfigMutations.remove(targetEndpointKey)
                                }
                                endpointConfigCaches.getOrPut(targetEndpointKey) { linkedMapOf() }[pending.key] = remoteEntry
                                persistEndpointConfigCachesLocked()
                            } else if (currentPending != null) {
                                endpointPending[pending.key] = currentPending.copy(baseRevision = remoteEntry.revision)
                                persistEndpointConfigCachesLocked()
                            } else {
                                endpointConfigCaches.getOrPut(targetEndpointKey) { linkedMapOf() }[pending.key] = remoteEntry
                                persistEndpointConfigCachesLocked()
                            }
                            acked += 1uL
                        }
                        is PendingFlushOutcome.Conflict -> {
                            val remoteResult = outcome.latestResult
                            if (currentPending != null && currentPending.mutationId == pending.mutationId) {
                                endpointPending.remove(pending.key)
                                if (endpointPending.isEmpty()) {
                                    pendingEndpointConfigMutations.remove(targetEndpointKey)
                                }
                                if (remoteResult.isSuccess) {
                                    val cache = endpointConfigCaches.getOrPut(targetEndpointKey) { linkedMapOf() }
                                    val latest = remoteResult.getOrNull()
                                    if (latest != null) {
                                        cache[pending.key] = latest
                                    } else {
                                        cache.remove(pending.key)
                                    }
                                }
                                persistEndpointConfigCachesLocked()
                            } else if (currentPending != null && remoteResult.isSuccess) {
                                endpointPending[pending.key] = currentPending.copy(
                                    baseRevision = remoteResult.getOrNull()?.revision
                                )
                                persistEndpointConfigCachesLocked()
                            }
                            rejected += 1uL
                        }
                    }
                }
            }
            if (abortedForEndpointChange) {
                break
            }
        }
        return PendingFlushResult(acked = acked, rejected = rejected)
    }

    private fun captureSyncConfigDiffContext(): Pair<ConfigOpContext, Map<String, FfiConfigEntry>> {
        synchronized(configCacheLock) {
            val ctx = ConfigOpContext(
                endpointGen = configEndpointGeneration.get(),
                endpointKey = activeEndpointKey,
                staleEpochBefore = staleConfigMutationEpoch.get(),
            )
            val before = workspace.listCachedConfigs(null)
                .filter { !isInternalLocalConfigKey(it.key) }
                .associateBy { it.key }
            return ctx to before
        }
    }

    private fun reconcileConfigDiffAfterSync(
        ctx: ConfigOpContext,
        beforeByKey: Map<String, FfiConfigEntry>,
    ) {
        synchronized(configCacheLock) {
            if (ctx.endpointGen != configEndpointGeneration.get() ||
                ctx.endpointKey == null ||
                ctx.staleEpochBefore != staleConfigMutationEpoch.get()
            ) {
                return
            }
            val cache = endpointConfigCaches.getOrPut(ctx.endpointKey) { linkedMapOf() }
            val afterByKey = workspace.listCachedConfigs(null)
                .filter { !isInternalLocalConfigKey(it.key) }
                .associateBy { it.key }
            var changed = false
            for ((key, afterEntry) in afterByKey) {
                if (hasPendingConfigMutationLocked(ctx.endpointKey, key)) {
                    continue
                }
                val prev = beforeByKey[key]
                if (prev == null || prev != afterEntry) {
                    cache[key] = afterEntry
                    changed = true
                }
            }
            for (prevKey in beforeByKey.keys) {
                if (hasPendingConfigMutationLocked(ctx.endpointKey, prevKey)) {
                    continue
                }
                if (!afterByKey.containsKey(prevKey)) {
                    if (cache.remove(prevKey) != null) {
                        changed = true
                    }
                }
            }
            if (changed) {
                persistEndpointConfigCachesLocked()
            }
        }
    }

    private fun parseAiGlobalPolicyFromEntry(entry: FfiConfigEntry?): FfiAiGlobalPolicy {
        if (entry == null) {
            return defaultAiGlobalPolicy()
        }
        val parsed = runCatching { TypicaJsonCodec.parse(entry.valueJson) }.getOrNull()
        val enabled = when (parsed) {
            is JsonValue.Bool -> parsed.value
            is JsonValue.Object -> TypicaJsonCodec.asBoolean(parsed.entries["enabled"]) ?: true
            else -> true
        }
        return FfiAiGlobalPolicy(
            key = AI_GLOBAL_ENABLED_CONFIG_KEY,
            enabled = enabled,
            configured = true,
            revision = entry.revision,
            updatedAt = entry.updatedAt,
        )
    }

    override fun close() {
        workspace.close()
    }
}

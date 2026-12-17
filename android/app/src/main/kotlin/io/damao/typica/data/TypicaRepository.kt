package io.damao.typica.data

import io.damao.typica.auth.InMemoryPinRateLimitStore
import io.damao.typica.auth.LocalPinGate
import io.damao.typica.auth.PinRateLimitStore
import io.damao.typica.share.EndpointValidator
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
import uniffi.typica_ffi.FfiVaultSetupResult
import uniffi.typica_ffi.FfiWatchReport
import uniffi.typica_ffi.TypicaWorkspace
import uniffi.typica_ffi.builtinThemePresets
import uniffi.typica_ffi.listKeymapCommands
import uniffi.typica_ffi.resolveCustomThemeJson
import uniffi.typica_ffi.resolveTheme
import java.io.File

data class ColdStartLoadResult(
    val snapshot: FfiColdStartSnapshot,
    val elapsedMs: Double,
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

class TypicaRepository(
    private val workspace: TypicaWorkspace,
    val workspaceIdentifier: String = "in-memory",
    pinRateLimitStore: PinRateLimitStore = InMemoryPinRateLimitStore(),
    nowMs: () -> Long = { System.currentTimeMillis() },
    val blobsDir: String? = null,
) : AutoCloseable {

    private val pinGate = LocalPinGate(
        workspaceIdentifier = workspaceIdentifier,
        rateLimitStore = pinRateLimitStore,
        nowMs = nowMs,
    )

    companion object {
        const val SYNC_ENDPOINT_CONFIG_KEY = "sync.endpoint"
        const val ACTIVE_THEME_CONFIG_KEY = "theme.active"
        const val CUSTOM_THEME_INDEX_CONFIG_KEY = "theme.custom.index"
        const val KEYMAP_MODE_CONFIG_KEY = "editor.keymap_mode"
        val BUILTIN_THEME_IDS = setOf("light", "dark", "high-contrast")
        val DEFAULT_BLOB_CACHE_BYTES: ULong = 128UL * 1024UL * 1024UL

        fun customThemeConfigKey(id: String): String = "theme.custom.$id"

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

    fun getConfig(key: String): String? {
        return workspace.getConfig(key)
    }

    fun setConfig(
        key: String,
        valueJson: String,
        baseRevision: ULong? = null,
    ): ULong {
        return workspace.setConfig(key, valueJson, baseRevision)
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
        val raw = workspace.getConfig(CUSTOM_THEME_INDEX_CONFIG_KEY) ?: return emptyList()
        val parsed = runCatching { TypicaJsonCodec.parse(raw) }.getOrNull() as? JsonValue.Array ?: return emptyList()
        return parsed.elements.mapNotNull { TypicaJsonCodec.asString(it) }
    }

    fun loadCustomThemeJson(id: String): String? {
        return workspace.getConfig(customThemeConfigKey(id))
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
        val rawActive = workspace.getConfig(ACTIVE_THEME_CONFIG_KEY) ?: return fallback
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
        workspace.setConfig(customThemeConfigKey(canonicalId), json, null)
        val ids = listCustomThemeIds().toMutableList()
        if (!ids.contains(canonicalId)) {
            ids.add(canonicalId)
            val indexJson = TypicaJsonCodec.encode(
                JsonValue.Array(ids.map { JsonValue.Str(it) }),
                pretty = false,
            )
            workspace.setConfig(CUSTOM_THEME_INDEX_CONFIG_KEY, indexJson, null)
        }
        if (activate) {
            workspace.setConfig(ACTIVE_THEME_CONFIG_KEY, encodeJsonString(canonicalId), null)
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
        workspace.setConfig(ACTIVE_THEME_CONFIG_KEY, encodeJsonString(resolved.id), null)
        return resolved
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
        workspace.setConfig(KEYMAP_MODE_CONFIG_KEY, raw, null)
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

    fun lockVault() {
        workspace.lockVault()
    }

    fun isVaultUnlocked(): Boolean {
        return workspace.isVaultUnlocked()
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

    fun clearSyncConfiguration() {
        workspace.configureSync(
            FfiSyncConfig(
                baseUrl = "http://127.0.0.1:9",
                bearerToken = null,
                deviceId = null,
            )
        )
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

    fun watchSyncOnce(
        maxEvents: ULong? = null,
        timeoutSecs: ULong? = null,
        pullOnly: Boolean = false,
    ): FfiWatchReport {
        return workspace.watchSyncOnce(maxEvents, timeoutSecs, pullOnly)
    }

    override fun close() {
        workspace.close()
    }
}

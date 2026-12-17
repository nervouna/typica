package io.damao.typica.share

import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import uniffi.typica_ffi.FfiFolder
import uniffi.typica_ffi.FfiItemKind
import java.io.File
import java.net.URI
import java.util.UUID

class ShareIngestionCoordinator(
    internal val repository: TypicaRepository,
    val storageBaseDir: File,
    private val thumbnailGenerator: MediaThumbnailGenerator = AndroidMediaThumbnailGenerator(),
) {
    val stagedBlobsDir: File = File(storageBaseDir, "staged-blobs").apply {
        if (!exists()) {
            mkdirs()
        }
    }

    fun listFolders(): List<FfiFolder> = repository.listFolders()

    fun ingest(
        payload: ShareIngestionPayload,
        titleOverride: String? = null,
        folderId: String? = null,
        tagNames: List<String> = emptyList(),
        pinned: Boolean = false,
        encrypt: Boolean = false,
    ): ShareIngestionResult {
        val startNs = System.nanoTime()
        val itemId = UUID.randomUUID().toString().lowercase()
        val effectiveTitle = titleOverride?.trim()?.takeIf { it.isNotEmpty() } ?: payload.defaultTitle
        val isVaultTarget = encrypt || isVaultFolder(folderId)

        var kind: FfiItemKind
        var contentInline: String?
        var stagedBlob: StagedShareBlobDescriptor? = null

        when (payload) {
            is ShareIngestionPayload.Url -> {
                kind = FfiItemKind.LINK
                val dict = linkedMapOf<String, Any?>("url" to payload.url)
                val host = runCatching { URI(payload.url).host }.getOrNull()
                if (!host.isNullOrBlank()) {
                    dict["site_name"] = host
                }
                payload.notes?.trim()?.takeIf { it.isNotEmpty() }?.let { dict["notes"] = it }
                contentInline = TypicaJsonCodec.encodeObject(dict, pretty = false)
            }
            is ShareIngestionPayload.Markdown -> {
                kind = FfiItemKind.MARKDOWN
                contentInline = payload.body
            }
            is ShareIngestionPayload.Text -> {
                kind = FfiItemKind.PLAINTEXT
                contentInline = payload.body
            }
            is ShareIngestionPayload.Image -> {
                require(!isVaultTarget) {
                    "Cannot ingest unencrypted blob or thumbnail into E2EE Privacy Vault"
                }
                kind = FfiItemKind.IMAGE
                val staged = stageBlobWithOptionalThumb(
                    bytes = payload.bytes,
                    filename = payload.filename,
                    mimeType = payload.mimeType,
                    itemId = itemId,
                    extraFieldKey = "caption",
                    extraFieldValue = payload.caption,
                    generateThumb = { _ ->
                        thumbnailGenerator.generateImageThumbnail(payload.bytes, payload.mimeType)
                    },
                )
                stagedBlob = staged.first
                contentInline = staged.second
            }
            is ShareIngestionPayload.Audio -> {
                require(!isVaultTarget) {
                    "Cannot ingest unencrypted blob into E2EE Privacy Vault"
                }
                kind = FfiItemKind.AUDIO
                val staged = stageBlobWithOptionalThumb(
                    bytes = payload.bytes,
                    filename = payload.filename,
                    mimeType = payload.mimeType,
                    itemId = itemId,
                    extraFieldKey = "notes",
                    extraFieldValue = payload.notes,
                    generateThumb = null,
                )
                stagedBlob = staged.first
                contentInline = staged.second
            }
            is ShareIngestionPayload.Video -> {
                require(!isVaultTarget) {
                    "Cannot ingest unencrypted blob or poster into E2EE Privacy Vault"
                }
                kind = FfiItemKind.VIDEO
                val staged = stageBlobWithOptionalThumb(
                    bytes = payload.bytes,
                    filename = payload.filename,
                    mimeType = payload.mimeType,
                    itemId = itemId,
                    extraFieldKey = "notes",
                    extraFieldValue = payload.notes,
                    generateThumb = { stagedFile ->
                        thumbnailGenerator.generateVideoPoster(stagedFile, payload.mimeType)
                    },
                )
                stagedBlob = staged.first
                contentInline = staged.second
            }
            is ShareIngestionPayload.FilePayload -> {
                val classified = SharePayloadClassifier.classifyKind(payload.mimeType, payload.filename)
                val inlineFormat = classified == FfiItemKind.JSON ||
                    classified == FfiItemKind.JSONL ||
                    classified == FfiItemKind.XML ||
                    classified == FfiItemKind.HTML ||
                    classified == FfiItemKind.MARKDOWN ||
                    classified == FfiItemKind.PLAINTEXT
                val decodedUtf8 = if (inlineFormat && payload.bytes.size <= 256 * 1024) {
                    val str = payload.bytes.toString(Charsets.UTF_8)
                    if (!str.contains('\u0000')) str else null
                } else {
                    null
                }
                if (decodedUtf8 != null) {
                    kind = classified
                    contentInline = decodedUtf8
                } else {
                    require(!isVaultTarget) {
                        "Cannot ingest unencrypted blob into E2EE Privacy Vault"
                    }
                    kind = FfiItemKind.FILE
                    val staged = stageBlobWithOptionalThumb(
                        bytes = payload.bytes,
                        filename = payload.filename,
                        mimeType = payload.mimeType,
                        itemId = itemId,
                        extraFieldKey = "notes",
                        extraFieldValue = payload.notes,
                        generateThumb = null,
                    )
                    stagedBlob = staged.first
                    contentInline = staged.second
                }
            }
        }

        val created = repository.createItemWithBlob(
            title = effectiveTitle,
            content = contentInline,
            kind = kind,
            blobSha256 = stagedBlob?.sha256,
            mimeType = stagedBlob?.mimeType,
            folderId = folderId,
            tagNames = tagNames,
            pinned = pinned,
            encrypt = encrypt,
            id = itemId,
            actor = "share_intent",
        )
        stagedBlob?.let { persistStagedManifest(it) }
        val pendingCount = repository.outboxPendingCount()
        val elapsedMs = (System.nanoTime() - startNs) / 1_000_000.0
        return ShareIngestionResult(
            item = created,
            stagedBlob = stagedBlob,
            elapsedMilliseconds = elapsedMs,
            outboxPendingCount = pendingCount,
        )
    }

    fun ingestAll(
        payloads: List<ShareIngestionPayload>,
        titleOverride: String? = null,
        folderId: String? = null,
        tagNames: List<String> = emptyList(),
        pinned: Boolean = false,
        encrypt: Boolean = false,
    ): List<ShareIngestionResult> {
        return payloads.mapIndexed { idx, payload ->
            val title = if (idx == 0) titleOverride else null
            ingest(
                payload = payload,
                titleOverride = title,
                folderId = folderId,
                tagNames = tagNames,
                pinned = pinned,
                encrypt = encrypt,
            )
        }
    }

    fun pendingStagedBlobs(): List<StagedShareBlobDescriptor> {
        val files = stagedBlobsDir.listFiles { file -> file.extension == "json" } ?: return emptyList()
        return files.mapNotNull { file ->
            runCatching { decodeManifest(file.readText()) }.getOrNull()
        }.sortedBy { it.createdAtMs }
    }

    fun stagedBlobBytes(descriptor: StagedShareBlobDescriptor): ByteArray {
        val blobFile = File(storageBaseDir, descriptor.relativePath)
        return blobFile.readBytes()
    }

    fun stagedThumbnail(descriptor: StagedShareBlobDescriptor): Pair<ByteArray, String>? {
        if (descriptor.isEncrypted) {
            return null
        }
        val rel = descriptor.thumbRelativePath?.takeIf { it.isNotBlank() } ?: return null
        val thumbFile = File(storageBaseDir, rel)
        if (!thumbFile.isFile) {
            return null
        }
        val bytes = runCatching { thumbFile.readBytes() }.getOrNull()?.takeIf { it.isNotEmpty() } ?: return null
        val mime = descriptor.thumbMimeType?.takeIf { it.isNotBlank() } ?: "image/webp"
        return bytes to mime
    }

    fun markStagedBlobUploaded(sha256: String) {
        if (!isValidSha256(sha256)) {
            throw IllegalArgumentException("Invalid SHA-256 digest")
        }
        File(stagedBlobsDir, "$sha256.json").takeIf { it.exists() }?.delete()
        File(stagedBlobsDir, "$sha256.blob").takeIf { it.exists() }?.delete()
        File(stagedBlobsDir, "$sha256.thumb").takeIf { it.exists() }?.delete()
    }

    private fun isVaultFolder(folderId: String?): Boolean {
        if (folderId.isNullOrBlank()) {
            return false
        }
        val byId = repository.listFolders(includeDeleted = true).associateBy { it.id }
        var current: String? = folderId
        val visited = mutableSetOf<String>()
        while (current != null && visited.add(current)) {
            val folder = byId[current] ?: break
            if (folder.isVault) {
                return true
            }
            current = folder.parentId
        }
        return false
    }

    private fun stageBlobWithOptionalThumb(
        bytes: ByteArray,
        filename: String,
        mimeType: String,
        itemId: String,
        extraFieldKey: String,
        extraFieldValue: String?,
        generateThumb: ((File) -> GeneratedThumbnail?)?,
    ): Pair<StagedShareBlobDescriptor, String> {
        val sha256 = repository.registerLocalBlob(mimeType = mimeType, bytes = bytes, pinned = true)
        val relativePath = "staged-blobs/$sha256.blob"
        val blobFile = File(stagedBlobsDir, "$sha256.blob")
        if (!blobFile.exists()) {
            blobFile.writeBytes(bytes)
        }

        var thumbRelativePath: String? = null
        var thumbMimeType: String? = null
        val generated = generateThumb?.invoke(blobFile)
        if (generated != null && generated.bytes.isNotEmpty()) {
            val relThumb = "staged-blobs/$sha256.thumb"
            val thumbFile = File(stagedBlobsDir, "$sha256.thumb")
            thumbFile.writeBytes(generated.bytes)
            runCatching { repository.putCachedBlobThumbnail(sha256, generated.bytes) }
            thumbRelativePath = relThumb
            thumbMimeType = generated.mimeType
        }

        val descriptor = StagedShareBlobDescriptor(
            sha256 = sha256,
            mimeType = mimeType,
            byteSize = bytes.size,
            relativePath = relativePath,
            filename = filename,
            itemId = itemId,
            createdAtMs = System.currentTimeMillis(),
            thumbRelativePath = thumbRelativePath,
            thumbMimeType = thumbMimeType,
            isEncrypted = false,
        )

        val dict = linkedMapOf<String, Any?>(
            "filename" to filename,
            "mime_type" to mimeType,
            "byte_size" to bytes.size,
            "blob_sha256" to descriptor.sha256,
            "staged_blob_path" to descriptor.relativePath,
        )
        extraFieldValue?.takeIf { it.isNotEmpty() }?.let { dict[extraFieldKey] = it }
        return descriptor to TypicaJsonCodec.encodeObject(dict, pretty = false)
    }

    private fun persistStagedManifest(descriptor: StagedShareBlobDescriptor) {
        val manifestFile = File(stagedBlobsDir, "${descriptor.sha256}.json")
        val payload = linkedMapOf<String, Any?>(
            "sha256" to descriptor.sha256,
            "mimeType" to descriptor.mimeType,
            "byteSize" to descriptor.byteSize,
            "relativePath" to descriptor.relativePath,
            "filename" to descriptor.filename,
            "itemId" to descriptor.itemId,
            "createdAtMs" to descriptor.createdAtMs,
            "isEncrypted" to descriptor.isEncrypted,
        )
        descriptor.thumbRelativePath?.let { payload["thumbRelativePath"] = it }
        descriptor.thumbMimeType?.let { payload["thumbMimeType"] = it }
        val json = TypicaJsonCodec.encodeObject(payload, pretty = false)
        manifestFile.writeText(json)
    }

    private fun decodeManifest(jsonText: String): StagedShareBlobDescriptor? {
        val obj = TypicaJsonCodec.parseObjectOrNull(jsonText) ?: return null
        val sha256 = TypicaJsonCodec.asString(obj["sha256"]) ?: return null
        val mimeType = TypicaJsonCodec.asString(obj["mimeType"]) ?: return null
        val byteSize = TypicaJsonCodec.asLong(obj["byteSize"])?.toInt() ?: return null
        val relativePath = TypicaJsonCodec.asString(obj["relativePath"]) ?: return null
        val filename = TypicaJsonCodec.asString(obj["filename"]) ?: ""
        val itemId = TypicaJsonCodec.asString(obj["itemId"]) ?: return null
        val createdAtMs = TypicaJsonCodec.asLong(obj["createdAtMs"]) ?: 0L
        val thumbRelativePath = TypicaJsonCodec.asString(obj["thumbRelativePath"])
        val thumbMimeType = TypicaJsonCodec.asString(obj["thumbMimeType"])
        val isEncrypted = TypicaJsonCodec.asBoolean(obj["isEncrypted"]) ?: false
        return StagedShareBlobDescriptor(
            sha256 = sha256,
            mimeType = mimeType,
            byteSize = byteSize,
            relativePath = relativePath,
            filename = filename,
            itemId = itemId,
            createdAtMs = createdAtMs,
            thumbRelativePath = thumbRelativePath,
            thumbMimeType = thumbMimeType,
            isEncrypted = isEncrypted,
        )
    }

    private fun isValidSha256(value: String): Boolean {
        if (value.length != 64) return false
        return value.all { it in '0'..'9' || it in 'a'..'f' }
    }
}

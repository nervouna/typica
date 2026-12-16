package io.damao.typica.share

import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import uniffi.typica_ffi.FfiFolder
import uniffi.typica_ffi.FfiItemKind
import java.io.File
import java.net.URI
import java.util.UUID

class ShareIngestionCoordinator(
    private val repository: TypicaRepository,
    val storageBaseDir: File,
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
                kind = FfiItemKind.IMAGE
                val descriptor = stageBlob(payload.bytes, payload.filename, payload.mimeType, itemId)
                stagedBlob = descriptor
                val dict = linkedMapOf<String, Any?>(
                    "filename" to payload.filename,
                    "mime_type" to payload.mimeType,
                    "byte_size" to payload.bytes.size,
                    "blob_sha256" to descriptor.sha256,
                    "staged_blob_path" to descriptor.relativePath,
                )
                payload.caption?.takeIf { it.isNotEmpty() }?.let { dict["caption"] = it }
                contentInline = TypicaJsonCodec.encodeObject(dict, pretty = false)
            }
            is ShareIngestionPayload.Audio -> {
                kind = FfiItemKind.AUDIO
                val descriptor = stageBlob(payload.bytes, payload.filename, payload.mimeType, itemId)
                stagedBlob = descriptor
                val dict = linkedMapOf<String, Any?>(
                    "filename" to payload.filename,
                    "mime_type" to payload.mimeType,
                    "byte_size" to payload.bytes.size,
                    "blob_sha256" to descriptor.sha256,
                    "staged_blob_path" to descriptor.relativePath,
                )
                payload.notes?.takeIf { it.isNotEmpty() }?.let { dict["notes"] = it }
                contentInline = TypicaJsonCodec.encodeObject(dict, pretty = false)
            }
            is ShareIngestionPayload.Video -> {
                kind = FfiItemKind.VIDEO
                val descriptor = stageBlob(payload.bytes, payload.filename, payload.mimeType, itemId)
                stagedBlob = descriptor
                val dict = linkedMapOf<String, Any?>(
                    "filename" to payload.filename,
                    "mime_type" to payload.mimeType,
                    "byte_size" to payload.bytes.size,
                    "blob_sha256" to descriptor.sha256,
                    "staged_blob_path" to descriptor.relativePath,
                )
                payload.notes?.takeIf { it.isNotEmpty() }?.let { dict["notes"] = it }
                contentInline = TypicaJsonCodec.encodeObject(dict, pretty = false)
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
                    kind = FfiItemKind.FILE
                    val descriptor = stageBlob(payload.bytes, payload.filename, payload.mimeType, itemId)
                    stagedBlob = descriptor
                    val dict = linkedMapOf<String, Any?>(
                        "filename" to payload.filename,
                        "mime_type" to payload.mimeType,
                        "byte_size" to payload.bytes.size,
                        "blob_sha256" to descriptor.sha256,
                        "staged_blob_path" to descriptor.relativePath,
                    )
                    payload.notes?.takeIf { it.isNotEmpty() }?.let { dict["notes"] = it }
                    contentInline = TypicaJsonCodec.encodeObject(dict, pretty = false)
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

    fun markStagedBlobUploaded(sha256: String) {
        if (!isValidSha256(sha256)) {
            throw IllegalArgumentException("Invalid SHA-256 digest")
        }
        File(stagedBlobsDir, "$sha256.json").takeIf { it.exists() }?.delete()
        File(stagedBlobsDir, "$sha256.blob").takeIf { it.exists() }?.delete()
    }

    private fun stageBlob(
        bytes: ByteArray,
        filename: String,
        mimeType: String,
        itemId: String,
    ): StagedShareBlobDescriptor {
        val sha256 = repository.registerLocalBlob(mimeType = mimeType, bytes = bytes, pinned = true)
        val relativePath = "staged-blobs/$sha256.blob"
        val blobFile = File(stagedBlobsDir, "$sha256.blob")
        if (!blobFile.exists()) {
            blobFile.writeBytes(bytes)
        }
        return StagedShareBlobDescriptor(
            sha256 = sha256,
            mimeType = mimeType,
            byteSize = bytes.size,
            relativePath = relativePath,
            filename = filename,
            itemId = itemId,
            createdAtMs = System.currentTimeMillis(),
        )
    }

    private fun persistStagedManifest(descriptor: StagedShareBlobDescriptor) {
        val manifestFile = File(stagedBlobsDir, "${descriptor.sha256}.json")
        val json = TypicaJsonCodec.encodeObject(
            mapOf(
                "sha256" to descriptor.sha256,
                "mimeType" to descriptor.mimeType,
                "byteSize" to descriptor.byteSize,
                "relativePath" to descriptor.relativePath,
                "filename" to descriptor.filename,
                "itemId" to descriptor.itemId,
                "createdAtMs" to descriptor.createdAtMs,
            ),
            pretty = false,
        )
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
        return StagedShareBlobDescriptor(
            sha256 = sha256,
            mimeType = mimeType,
            byteSize = byteSize,
            relativePath = relativePath,
            filename = filename,
            itemId = itemId,
            createdAtMs = createdAtMs,
        )
    }

    private fun isValidSha256(value: String): Boolean {
        if (value.length != 64) return false
        return value.all { it in '0'..'9' || it in 'a'..'f' }
    }
}

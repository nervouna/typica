package io.damao.typica.share

import uniffi.typica_ffi.FfiItemDetail
import uniffi.typica_ffi.FfiItemKind
import java.io.File
import java.util.Locale

sealed class ShareIngestionPayload {
    data class Url(val url: String, val title: String?, val notes: String?) : ShareIngestionPayload()
    data class Markdown(val body: String, val title: String?) : ShareIngestionPayload()
    data class Text(val body: String, val title: String?) : ShareIngestionPayload()
    data class Image(val bytes: ByteArray, val filename: String, val mimeType: String, val caption: String?) : ShareIngestionPayload()
    data class Audio(val bytes: ByteArray, val filename: String, val mimeType: String, val notes: String?) : ShareIngestionPayload()
    data class Video(val bytes: ByteArray, val filename: String, val mimeType: String, val notes: String?) : ShareIngestionPayload()
    data class FilePayload(val bytes: ByteArray, val filename: String, val mimeType: String, val notes: String?) : ShareIngestionPayload()

    val defaultTitle: String
        get() = when (this) {
            is Url -> title?.trim()?.takeIf { it.isNotEmpty() } ?: runCatching { java.net.URI(url).host }.getOrNull() ?: url
            is Markdown -> title?.trim()?.takeIf { it.isNotEmpty() } ?: firstNonEmptyLine(body, "Shared Markdown")
            is Text -> title?.trim()?.takeIf { it.isNotEmpty() } ?: firstNonEmptyLine(body, "Shared Note")
            is Image -> filename.ifBlank { "Shared Image" }
            is Audio -> filename.ifBlank { "Shared Audio" }
            is Video -> filename.ifBlank { "Shared Video" }
            is FilePayload -> filename.ifBlank { "Shared File" }
        }

    val previewKind: FfiItemKind
        get() = when (this) {
            is Url -> FfiItemKind.LINK
            is Markdown -> FfiItemKind.MARKDOWN
            is Text -> FfiItemKind.PLAINTEXT
            is Image -> FfiItemKind.IMAGE
            is Audio -> FfiItemKind.AUDIO
            is Video -> FfiItemKind.VIDEO
            is FilePayload -> SharePayloadClassifier.classifyKind(mimeType, filename)
        }

    private fun firstNonEmptyLine(text: String, fallback: String): String {
        val line = text.lineSequence()
            .map { it.trim() }
            .firstOrNull { it.isNotEmpty() }
            ?.trimStart('#', ' ')
            ?.trim()
        return if (!line.isNullOrEmpty()) line.take(80) else fallback
    }
}

data class StagedShareBlobDescriptor(
    val sha256: String,
    val mimeType: String,
    val byteSize: Int,
    val relativePath: String,
    val filename: String,
    val itemId: String,
    val createdAtMs: Long,
    val thumbRelativePath: String? = null,
    val thumbMimeType: String? = null,
    val isEncrypted: Boolean = false,
)

data class ShareIngestionResult(
    val item: FfiItemDetail,
    val stagedBlob: StagedShareBlobDescriptor?,
    val elapsedMilliseconds: Double,
    val outboxPendingCount: ULong,
)

object SharePayloadClassifier {
    private val jsonlExtensions = setOf("jsonl", "ndjson")

    fun classifyKind(mimeType: String?, filename: String?): FfiItemKind {
        val ext = filename?.let { File(it).extension.lowercase(Locale.ROOT) }.orEmpty()
        when (ext) {
            "md", "markdown" -> return FfiItemKind.MARKDOWN
            "json" -> return FfiItemKind.JSON
            "xml", "svg" -> return FfiItemKind.XML
            "html", "htm" -> return FfiItemKind.HTML
            "txt" -> return FfiItemKind.PLAINTEXT
        }
        if (ext in jsonlExtensions) {
            return FfiItemKind.JSONL
        }

        val mime = mimeType?.lowercase(Locale.ROOT).orEmpty()
        when {
            mime == "text/markdown" || mime == "text/x-markdown" -> return FfiItemKind.MARKDOWN
            mime == "application/x-ndjson" || mime == "application/jsonl" -> return FfiItemKind.JSONL
            mime == "application/json" || mime.endsWith("+json") -> return FfiItemKind.JSON
            mime == "application/xml" || mime == "text/xml" || mime == "image/svg+xml" -> return FfiItemKind.XML
            mime == "text/html" -> return FfiItemKind.HTML
            mime.startsWith("image/") -> return FfiItemKind.IMAGE
            mime.startsWith("audio/") -> return FfiItemKind.AUDIO
            mime.startsWith("video/") -> return FfiItemKind.VIDEO
            mime.startsWith("text/") -> return FfiItemKind.PLAINTEXT
        }

        return when (ext) {
            "png", "jpg", "jpeg", "webp", "heic", "gif" -> FfiItemKind.IMAGE
            "m4a", "mp3", "wav", "ogg", "aac" -> FfiItemKind.AUDIO
            "mp4", "mov", "webm", "mkv" -> FfiItemKind.VIDEO
            else -> FfiItemKind.FILE
        }
    }

    fun looksLikeMarkdown(text: String): Boolean {
        val trimmed = text.trimStart()
        return trimmed.startsWith("# ") ||
            trimmed.startsWith("## ") ||
            trimmed.contains("\n# ") ||
            trimmed.contains("```") ||
            trimmed.contains("[[") ||
            trimmed.contains("**")
    }

    fun extractHttpUrlIfSoleLink(text: String): String? {
        val trimmed = text.trim()
        if (trimmed.isEmpty() || trimmed.contains('\n') || trimmed.any { it.isWhitespace() }) {
            return null
        }
        val lower = trimmed.lowercase(Locale.ROOT)
        if (!lower.startsWith("http://") && !lower.startsWith("https://")) {
            return null
        }
        return runCatching {
            val uri = java.net.URI(trimmed)
            if (!uri.host.isNullOrBlank()) trimmed else null
        }.getOrNull()
    }
}

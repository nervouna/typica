package io.damao.typica.viewers

import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.share.EndpointValidator
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import uniffi.typica_ffi.FfiItem
import uniffi.typica_ffi.FfiItemKind
import java.io.File
import java.util.Locale

object BlobTempFileStore {
    fun fileExtension(mimeType: String, filename: String? = null): String {
        if (!filename.isNullOrBlank()) {
            val ext = File(filename).extension
            if (ext.isNotEmpty()) {
                return ext
            }
        }
        return when (mimeType.lowercase(Locale.ROOT)) {
            "image/png" -> "png"
            "image/jpeg" -> "jpg"
            "image/webp" -> "webp"
            "image/heic" -> "heic"
            "image/gif" -> "gif"
            "image/svg+xml" -> "svg"
            "audio/m4a", "audio/mp4" -> "m4a"
            "audio/mpeg" -> "mp3"
            "audio/wav" -> "wav"
            "audio/ogg" -> "ogg"
            "video/mp4" -> "mp4"
            "video/quicktime" -> "mov"
            "video/webm" -> "webm"
            "application/pdf" -> "pdf"
            "text/csv" -> "csv"
            "text/tab-separated-values" -> "tsv"
            "application/x-ndjson", "application/jsonl" -> "jsonl"
            "application/json" -> "json"
            "application/xml", "text/xml" -> "xml"
            "text/html" -> "html"
            else -> "bin"
        }
    }

    fun writeCachedFile(
        bytes: ByteArray,
        itemId: String,
        preferredExtension: String,
        cacheRootDir: File,
    ): File? {
        return runCatching {
            val dir = File(cacheRootDir, "typica-blob-preview")
            if (!dir.exists()) {
                dir.mkdirs()
            }
            val safeId = itemId.replace("/", "_")
            val ext = preferredExtension.ifBlank { "bin" }
            val target = File(dir, "$safeId.$ext")
            target.writeBytes(bytes)
            target
        }.getOrNull()
    }
}

class ImageViewerModel {
    var zoomScale: Float = 1.0f
    var caption: String = ""
    var altText: String = ""
    var ocrText: String = ""
    var sourceUrl: String? = null
    var imageBytes: ByteArray? = null
        private set
    var mimeType: String = "image/png"
        private set
    var blobSha256: String? = null
        private set

    private val extraFields = linkedMapOf<String, JsonValue>()

    fun load(item: FfiItem, cachedBlobBytes: ByteArray?, contentOverride: String? = null) {
        mimeType = item.mimeType
        blobSha256 = item.blobSha256
        imageBytes = cachedBlobBytes
        extraFields.clear()

        val raw = contentOverride ?: item.contentInline.orEmpty()
        val entries = TypicaJsonCodec.parseObjectOrNull(raw)
        if (entries != null) {
            caption = TypicaJsonCodec.asString(entries["caption"]) ?: ""
            altText = TypicaJsonCodec.asString(entries["alt"])
                ?: TypicaJsonCodec.asString(entries["alt_text"])
                ?: ""
            ocrText = TypicaJsonCodec.asString(entries["ocr_text"])
                ?: TypicaJsonCodec.asString(entries["ocr"])
                ?: ""
            val candidateUrl = TypicaJsonCodec.asString(entries["url"])
                ?: TypicaJsonCodec.asString(entries["blob_url"])
            sourceUrl = candidateUrl?.takeIf { EndpointValidator.isAllowed(it) }
            val known = setOf("caption", "alt", "alt_text", "ocr_text", "ocr", "url", "blob_url")
            for ((k, v) in entries) {
                if (k !in known) {
                    extraFields[k] = v
                }
            }
        } else {
            val trimmed = raw.trim()
            if (EndpointValidator.isAllowed(trimmed)) {
                sourceUrl = trimmed
                caption = ""
            } else {
                sourceUrl = null
                caption = raw
            }
            altText = ""
            ocrText = ""
        }
    }

    fun zoomIn() {
        zoomScale = (zoomScale * 1.25f).coerceAtMost(8.0f)
    }

    fun zoomOut() {
        zoomScale = (zoomScale / 1.25f).coerceAtLeast(0.25f)
    }

    fun resetZoom() {
        zoomScale = 1.0f
    }

    fun serializedContentInline(): String {
        val payload = linkedMapOf<String, Any?>()
        for ((k, v) in extraFields) {
            payload[k] = v
        }
        if (caption.isNotEmpty()) payload["caption"] = caption
        if (altText.isNotEmpty()) payload["alt"] = altText
        if (ocrText.isNotEmpty()) payload["ocr_text"] = ocrText
        sourceUrl?.let { payload["url"] = it }
        return TypicaJsonCodec.encodeObject(payload, pretty = true)
    }
}

data class MediaTranscriptSegment(
    val id: Int,
    val timestampSeconds: Double,
    val formattedTimestamp: String,
    val text: String,
)

data class MediaLoadState(
    val isLoaded: Boolean = false,
    val playbackUriString: String? = null,
    val isUsingLocalCache: Boolean = false,
    val playbackError: String? = null,
    val segments: List<MediaTranscriptSegment> = emptyList(),
)

class MediaViewerModel(
    val kind: FfiItemKind,
) {
    private val _loadState = MutableStateFlow(MediaLoadState())
    val loadState: StateFlow<MediaLoadState> = _loadState.asStateFlow()

    var sourceUrl: String? = null
    var playbackUriString: String? = null
    var isUsingLocalCache: Boolean = false
        private set
    var playbackError: String? = null
        private set
    var currentTimeSeconds: Double = 0.0
    var durationSeconds: Double = 0.0
    var isPlaying: Boolean = false
    var playbackRate: Float = 1.0f
    var transcriptText: String = ""
        set(value) {
            field = value
            segments = parseTranscriptSegments(value)
            publishLoadState(isLoaded = _loadState.value.isLoaded)
        }
    var notesText: String = ""
    var segments: List<MediaTranscriptSegment> = emptyList()
        private set

    private val extraFields = linkedMapOf<String, JsonValue>()
    private var sourceUrlFieldKey: String = "url"

    private fun publishLoadState(isLoaded: Boolean) {
        _loadState.value = MediaLoadState(
            isLoaded = isLoaded,
            playbackUriString = playbackUriString,
            isUsingLocalCache = isUsingLocalCache,
            playbackError = playbackError,
            segments = segments,
        )
    }

    fun load(
        item: FfiItem,
        cachedBlobBytes: ByteArray?,
        cacheDir: File?,
        contentOverride: String? = null,
    ) {
        playbackError = null
        extraFields.clear()
        sourceUrl = null
        playbackUriString = null
        sourceUrlFieldKey = "url"
        durationSeconds = 0.0
        isUsingLocalCache = false

        val raw = contentOverride ?: item.contentInline.orEmpty()
        val entries = TypicaJsonCodec.parseObjectOrNull(raw)
        if (entries != null) {
            transcriptText = TypicaJsonCodec.asString(entries["transcript"]) ?: ""
            notesText = TypicaJsonCodec.asString(entries["notes"]) ?: ""
            durationSeconds = TypicaJsonCodec.asDouble(entries["duration"]) ?: 0.0

            val rawUrl = TypicaJsonCodec.asString(entries["url"])
            val rawStream = TypicaJsonCodec.asString(entries["stream_url"])
            val candidate = when {
                !rawUrl.isNullOrBlank() -> {
                    sourceUrlFieldKey = "url"
                    rawUrl
                }
                !rawStream.isNullOrBlank() -> {
                    sourceUrlFieldKey = "stream_url"
                    rawStream
                }
                else -> null
            }
            if (candidate != null) {
                if (EndpointValidator.isAllowed(candidate)) {
                    sourceUrl = candidate
                    playbackUriString = candidate
                } else if (cachedBlobBytes == null) {
                    playbackError = "Blocked non-HTTPS remote media URL"
                }
            }

            val known = setOf("transcript", "notes", "duration", sourceUrlFieldKey)
            for ((k, v) in entries) {
                if (k !in known) {
                    extraFields[k] = v
                }
            }
        } else {
            val trimmed = raw.trim()
            if (trimmed.lowercase(Locale.ROOT).startsWith("http://") ||
                trimmed.lowercase(Locale.ROOT).startsWith("https://")
            ) {
                if (EndpointValidator.isAllowed(trimmed)) {
                    sourceUrl = trimmed
                    playbackUriString = trimmed
                } else if (cachedBlobBytes == null) {
                    playbackError = "Blocked non-HTTPS remote media URL"
                }
                transcriptText = ""
                notesText = ""
            } else {
                transcriptText = raw
                notesText = ""
            }
        }

        if (cachedBlobBytes != null && cacheDir != null) {
            val ext = BlobTempFileStore.fileExtension(item.mimeType)
            val cachedFile = BlobTempFileStore.writeCachedFile(
                bytes = cachedBlobBytes,
                itemId = item.id,
                preferredExtension = ext,
                cacheRootDir = cacheDir,
            )
            if (cachedFile != null) {
                playbackUriString = cachedFile.toURI().toString()
                isUsingLocalCache = true
                playbackError = null
            }
        }

        segments = parseTranscriptSegments(transcriptText)
        publishLoadState(isLoaded = true)
    }

    fun seek(seconds: Double) {
        currentTimeSeconds = seconds.coerceAtLeast(0.0)
    }

    fun insertTimestampAtCurrentTime() {
        val stamp = formatTimestamp(currentTimeSeconds)
        transcriptText = if (transcriptText.trim().isEmpty()) {
            "[$stamp] "
        } else {
            val suffix = if (transcriptText.endsWith("\n")) "" else "\n"
            "$transcriptText$suffix[$stamp] "
        }
    }

    fun serializedContentInline(): String {
        val payload = linkedMapOf<String, Any?>()
        for ((k, v) in extraFields) {
            payload[k] = v
        }
        sourceUrl?.let { payload[sourceUrlFieldKey] = it }
        if (transcriptText.isNotEmpty()) payload["transcript"] = transcriptText
        if (notesText.isNotEmpty()) payload["notes"] = notesText
        if (durationSeconds > 0.0) payload["duration"] = durationSeconds
        return TypicaJsonCodec.encodeObject(payload, pretty = true)
    }

    companion object {
        fun formatTimestamp(seconds: Double): String {
            val total = kotlin.math.floor(seconds.coerceAtLeast(0.0)).toInt()
            val hrs = total / 3600
            val mins = (total % 3600) / 60
            val secs = total % 60
            return if (hrs > 0) {
                String.format(Locale.US, "%02d:%02d:%02d", hrs, mins, secs)
            } else {
                String.format(Locale.US, "%02d:%02d", mins, secs)
            }
        }

        fun parseTranscriptSegments(text: String): List<MediaTranscriptSegment> {
            val parsed = mutableListOf<MediaTranscriptSegment>()
            text.lines().forEachIndexed { idx, line ->
                val trimmed = line.trim()
                if (!trimmed.startsWith("[")) return@forEachIndexed
                val close = trimmed.indexOf(']')
                if (close <= 1) return@forEachIndexed
                val stamp = trimmed.substring(1, close)
                val secs = parseTimestampSeconds(stamp) ?: return@forEachIndexed
                val body = trimmed.substring(close + 1).trim()
                parsed.add(
                    MediaTranscriptSegment(
                        id = idx,
                        timestampSeconds = secs,
                        formattedTimestamp = stamp,
                        text = body,
                    )
                )
            }
            return parsed
        }

        private fun parseTimestampSeconds(raw: String): Double? {
            val parts = raw.split(":").map { it.toDoubleOrNull() ?: return null }
            return when (parts.size) {
                2 -> parts[0] * 60.0 + parts[1]
                3 -> parts[0] * 3600.0 + parts[1] * 60.0 + parts[2]
                else -> null
            }
        }
    }
}

data class CsvTableData(
    val headers: List<String>,
    val rows: List<List<String>>,
)

object CsvTableParser {
    fun parse(text: String, delimiter: Char = ','): CsvTableData {
        val normalized = text.replace("\r\n", "\n").replace("\r", "\n")
        val allRows = mutableListOf<List<String>>()
        var currentRow = mutableListOf<String>()
        val field = StringBuilder()
        var inQuotes = false
        var i = 0
        while (i < normalized.length) {
            val ch = normalized[i]
            if (inQuotes) {
                if (ch == '"') {
                    if (i + 1 < normalized.length && normalized[i + 1] == '"') {
                        field.append('"')
                        i += 2
                        continue
                    } else {
                        inQuotes = false
                    }
                } else {
                    field.append(ch)
                }
            } else {
                when (ch) {
                    '"' -> inQuotes = true
                    delimiter -> {
                        currentRow.add(field.toString())
                        field.setLength(0)
                    }
                    '\n' -> {
                        currentRow.add(field.toString())
                        field.setLength(0)
                        if (!(currentRow.size == 1 && currentRow[0].isEmpty())) {
                            allRows.add(currentRow)
                        }
                        currentRow = mutableListOf()
                    }
                    else -> field.append(ch)
                }
            }
            i += 1
        }
        if (field.isNotEmpty() || currentRow.isNotEmpty()) {
            currentRow.add(field.toString())
            allRows.add(currentRow)
        }
        if (allRows.isEmpty()) {
            return CsvTableData(emptyList(), emptyList())
        }
        return CsvTableData(headers = allRows.first(), rows = allRows.drop(1))
    }
}

enum class FilePreviewKind {
    PDF,
    CSV,
    TEXT,
    BINARY,
}

class FileViewerModel {
    var previewKind: FilePreviewKind = FilePreviewKind.BINARY
        private set
    var filename: String = ""
    var mimeType: String = "application/octet-stream"
        private set
    var byteSize: Int = 0
        private set
    var notesText: String = ""
    var csvData: CsvTableData? = null
        private set
    var textPreview: String? = null
        private set
    var localFile: File? = null
        private set

    private val extraFields = linkedMapOf<String, JsonValue>()

    fun load(
        item: FfiItem,
        cachedBlobBytes: ByteArray?,
        cacheDir: File? = null,
        mimeTypeOverride: String? = null,
        contentOverride: String? = null,
    ) {
        val effectiveMime = (mimeTypeOverride ?: item.mimeType).lowercase(Locale.ROOT)
        mimeType = effectiveMime
        extraFields.clear()
        csvData = null
        textPreview = null
        localFile = null

        val raw = contentOverride ?: item.contentInline.orEmpty()
        val entries = TypicaJsonCodec.parseObjectOrNull(raw)
        if (entries != null) {
            filename = TypicaJsonCodec.asString(entries["filename"]) ?: item.title
            notesText = TypicaJsonCodec.asString(entries["notes"]) ?: ""
            val known = setOf("filename", "notes")
            for ((k, v) in entries) {
                if (k !in known) {
                    extraFields[k] = v
                }
            }
        } else {
            filename = item.title
            notesText = raw
        }

        val effectiveBytes = cachedBlobBytes ?: if (raw.isEmpty() || entries != null) null else raw.toByteArray()
        byteSize = effectiveBytes?.size ?: 0
        if (effectiveBytes != null && cacheDir != null) {
            val ext = BlobTempFileStore.fileExtension(effectiveMime, filename)
            localFile = BlobTempFileStore.writeCachedFile(effectiveBytes, item.id, ext, cacheDir)
        }

        val loweredName = filename.lowercase(Locale.ROOT)
        when {
            effectiveMime == "application/pdf" || loweredName.endsWith(".pdf") -> {
                previewKind = FilePreviewKind.PDF
            }
            effectiveMime.contains("csv") || effectiveMime.contains("tab-separated") ||
                loweredName.endsWith(".csv") || loweredName.endsWith(".tsv") -> {
                previewKind = FilePreviewKind.CSV
                if (effectiveBytes != null) {
                    val delim = if (effectiveMime.contains("tab-separated") || loweredName.endsWith(".tsv")) '\t' else ','
                    csvData = CsvTableParser.parse(effectiveBytes.toString(Charsets.UTF_8), delimiter = delim)
                }
            }
            effectiveMime.startsWith("text/") || effectiveMime.contains("json") || effectiveMime.contains("xml") -> {
                previewKind = FilePreviewKind.TEXT
                textPreview = effectiveBytes?.toString(Charsets.UTF_8)
            }
            effectiveBytes != null -> {
                val utf8 = effectiveBytes.toString(Charsets.UTF_8)
                if (!utf8.contains('\u0000')) {
                    previewKind = FilePreviewKind.TEXT
                    textPreview = utf8
                } else {
                    previewKind = FilePreviewKind.BINARY
                }
            }
            else -> {
                previewKind = FilePreviewKind.BINARY
            }
        }
    }

    fun serializedContentInline(): String {
        val payload = linkedMapOf<String, Any?>()
        for ((k, v) in extraFields) {
            payload[k] = v
        }
        if (filename.isNotEmpty()) payload["filename"] = filename
        if (notesText.isNotEmpty()) payload["notes"] = notesText
        return TypicaJsonCodec.encodeObject(payload, pretty = true)
    }
}

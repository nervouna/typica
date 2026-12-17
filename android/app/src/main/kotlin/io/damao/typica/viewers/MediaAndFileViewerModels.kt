package io.damao.typica.viewers

import io.damao.typica.data.BlobThumbnailLoadResult
import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.share.EndpointValidator
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import uniffi.typica_ffi.FfiEncryptionMode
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

data class ImageViewerLoadState(
    val imageBytes: ByteArray? = null,
    val thumbnailBytes: ByteArray? = null,
    val isThumbnailFromLocalCache: Boolean = false,
    val isLoadingThumbnail: Boolean = false,
    val isFetchingFullImage: Boolean = false,
    val fetchError: String? = null,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is ImageViewerLoadState) return false
        return nullableBytesEqual(imageBytes, other.imageBytes) &&
            nullableBytesEqual(thumbnailBytes, other.thumbnailBytes) &&
            isThumbnailFromLocalCache == other.isThumbnailFromLocalCache &&
            isLoadingThumbnail == other.isLoadingThumbnail &&
            isFetchingFullImage == other.isFetchingFullImage &&
            fetchError == other.fetchError
    }

    override fun hashCode(): Int {
        var result = imageBytes?.contentHashCode() ?: 0
        result = 31 * result + (thumbnailBytes?.contentHashCode() ?: 0)
        result = 31 * result + isThumbnailFromLocalCache.hashCode()
        result = 31 * result + isLoadingThumbnail.hashCode()
        result = 31 * result + isFetchingFullImage.hashCode()
        result = 31 * result + (fetchError?.hashCode() ?: 0)
        return result
    }
}

private fun nullableBytesEqual(a: ByteArray?, b: ByteArray?): Boolean {
    if (a === b) return true
    if (a == null || b == null) return false
    return a.contentEquals(b)
}

class ImageViewerModel {
    private val _loadState = MutableStateFlow(ImageViewerLoadState())
    val loadState: StateFlow<ImageViewerLoadState> = _loadState.asStateFlow()

    var zoomScale: Float = 1.0f
    var caption: String = ""
    var altText: String = ""
    var ocrText: String = ""
    var sourceUrl: String? = null
    var imageBytes: ByteArray? = null
        private set
    var thumbnailBytes: ByteArray? = null
        private set
    var isThumbnailFromLocalCache: Boolean = false
        private set
    var isLoadingThumbnail: Boolean = false
        private set
    var isFetchingFullImage: Boolean = false
        private set
    var fetchError: String? = null
        private set
    var mimeType: String = "image/png"
        private set
    var blobSha256: String? = null
        private set

    private val extraFields = linkedMapOf<String, JsonValue>()
    private var activeItemId: String? = null
    private var activeBlobSha256: String? = null

    private fun publishLoadState() {
        _loadState.value = ImageViewerLoadState(
            imageBytes = imageBytes,
            thumbnailBytes = thumbnailBytes,
            isThumbnailFromLocalCache = isThumbnailFromLocalCache,
            isLoadingThumbnail = isLoadingThumbnail,
            isFetchingFullImage = isFetchingFullImage,
            fetchError = fetchError,
        )
    }

    fun load(item: FfiItem, cachedBlobBytes: ByteArray?, contentOverride: String? = null) {
        val isRestricted = item.encryptionMode == FfiEncryptionMode.E2EE_V1 || item.decryptionLocked
        val sameMediaTarget = activeItemId == item.id &&
            activeBlobSha256 == item.blobSha256 &&
            !isRestricted
        activeItemId = item.id
        activeBlobSha256 = item.blobSha256
        mimeType = item.mimeType
        blobSha256 = item.blobSha256
        if (cachedBlobBytes != null) {
            imageBytes = cachedBlobBytes
        } else if (!sameMediaTarget) {
            imageBytes = null
        }
        if (!sameMediaTarget) {
            thumbnailBytes = null
            isThumbnailFromLocalCache = false
            isLoadingThumbnail = false
            isFetchingFullImage = false
            fetchError = null
        }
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
        publishLoadState()
    }

    suspend fun loadThumbnail(
        item: FfiItem,
        thumbnailLoader: suspend (String) -> BlobThumbnailLoadResult?,
    ) {
        activeItemId = item.id
        activeBlobSha256 = item.blobSha256
        if (item.encryptionMode == FfiEncryptionMode.E2EE_V1 || item.decryptionLocked) {
            thumbnailBytes = null
            isThumbnailFromLocalCache = false
            isLoadingThumbnail = false
            publishLoadState()
            return
        }
        val sha = item.blobSha256?.takeIf { it.isNotBlank() } ?: return
        isLoadingThumbnail = true
        publishLoadState()
        try {
            val result = runCatching { thumbnailLoader(sha) }.getOrNull()
            if (activeItemId == item.id && activeBlobSha256 == item.blobSha256 && result != null && result.bytes.isNotEmpty()) {
                thumbnailBytes = result.bytes
                isThumbnailFromLocalCache = result.fromCache
            }
        } finally {
            if (activeItemId == item.id && activeBlobSha256 == item.blobSha256) {
                isLoadingThumbnail = false
                publishLoadState()
            }
        }
    }

    suspend fun fetchFullImage(
        item: FfiItem,
        blobFetcher: suspend (String, Boolean) -> ByteArray,
        pinned: Boolean = false,
    ) {
        activeItemId = item.id
        activeBlobSha256 = item.blobSha256
        if (item.encryptionMode == FfiEncryptionMode.E2EE_V1 || item.decryptionLocked) {
            fetchError = "Cannot fetch unencrypted blob for E2EE Privacy Vault item"
            isFetchingFullImage = false
            publishLoadState()
            return
        }
        val sha = item.blobSha256?.takeIf { it.isNotBlank() } ?: return
        isFetchingFullImage = true
        fetchError = null
        publishLoadState()
        try {
            val bytes = blobFetcher(sha, pinned)
            if (activeItemId == item.id && activeBlobSha256 == item.blobSha256) {
                imageBytes = bytes
            }
        } catch (err: CancellationException) {
            throw err
        } catch (err: Throwable) {
            if (activeItemId == item.id && activeBlobSha256 == item.blobSha256) {
                fetchError = err.message ?: "Failed to fetch image"
            }
        } finally {
            if (activeItemId == item.id && activeBlobSha256 == item.blobSha256) {
                isFetchingFullImage = false
                publishLoadState()
            }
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
    val posterBytes: ByteArray? = null,
    val isPosterFromLocalCache: Boolean = false,
    val isLoadingPoster: Boolean = false,
    val isFetchingMediaBlob: Boolean = false,
    val posterUrl: String? = null,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is MediaLoadState) return false
        return isLoaded == other.isLoaded &&
            playbackUriString == other.playbackUriString &&
            isUsingLocalCache == other.isUsingLocalCache &&
            playbackError == other.playbackError &&
            segments == other.segments &&
            nullableBytesEqual(posterBytes, other.posterBytes) &&
            isPosterFromLocalCache == other.isPosterFromLocalCache &&
            isLoadingPoster == other.isLoadingPoster &&
            isFetchingMediaBlob == other.isFetchingMediaBlob &&
            posterUrl == other.posterUrl
    }

    override fun hashCode(): Int {
        var result = isLoaded.hashCode()
        result = 31 * result + (playbackUriString?.hashCode() ?: 0)
        result = 31 * result + isUsingLocalCache.hashCode()
        result = 31 * result + (playbackError?.hashCode() ?: 0)
        result = 31 * result + segments.hashCode()
        result = 31 * result + (posterBytes?.contentHashCode() ?: 0)
        result = 31 * result + isPosterFromLocalCache.hashCode()
        result = 31 * result + isLoadingPoster.hashCode()
        result = 31 * result + isFetchingMediaBlob.hashCode()
        result = 31 * result + (posterUrl?.hashCode() ?: 0)
        return result
    }
}

class MediaViewerModel(
    val kind: FfiItemKind,
) {
    private val _loadState = MutableStateFlow(MediaLoadState())
    val loadState: StateFlow<MediaLoadState> = _loadState.asStateFlow()

    var sourceUrl: String? = null
    var playbackUriString: String? = null
    var posterUrl: String? = null
    var isUsingLocalCache: Boolean = false
        private set
    var posterBytes: ByteArray? = null
        private set
    var isPosterFromLocalCache: Boolean = false
        private set
    var isLoadingPoster: Boolean = false
        private set
    var isFetchingMediaBlob: Boolean = false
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
    private var posterUrlFieldKey: String? = null
    private var activeItemId: String? = null
    private var activeBlobSha256: String? = null
    private var fetchedPlaybackUriString: String? = null

    private fun publishLoadState(isLoaded: Boolean) {
        _loadState.value = MediaLoadState(
            isLoaded = isLoaded,
            playbackUriString = playbackUriString,
            isUsingLocalCache = isUsingLocalCache,
            playbackError = playbackError,
            segments = segments,
            posterBytes = posterBytes,
            isPosterFromLocalCache = isPosterFromLocalCache,
            isLoadingPoster = isLoadingPoster,
            isFetchingMediaBlob = isFetchingMediaBlob,
            posterUrl = posterUrl,
        )
    }

    fun load(
        item: FfiItem,
        cachedBlobBytes: ByteArray?,
        cacheDir: File?,
        contentOverride: String? = null,
    ) {
        val isRestricted = item.encryptionMode == FfiEncryptionMode.E2EE_V1 || item.decryptionLocked
        val sameMediaTarget = activeItemId == item.id &&
            activeBlobSha256 == item.blobSha256 &&
            !isRestricted
        activeItemId = item.id
        activeBlobSha256 = item.blobSha256

        playbackError = null
        extraFields.clear()
        sourceUrl = null
        playbackUriString = null
        posterUrl = null
        sourceUrlFieldKey = "url"
        posterUrlFieldKey = null
        durationSeconds = 0.0
        isUsingLocalCache = false
        if (!sameMediaTarget) {
            posterBytes = null
            isPosterFromLocalCache = false
            isLoadingPoster = false
            isFetchingMediaBlob = false
            fetchedPlaybackUriString = null
        }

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
                } else if (cachedBlobBytes == null && fetchedPlaybackUriString == null) {
                    playbackError = "Blocked non-HTTPS remote media URL"
                }
            }

            val rawPoster = TypicaJsonCodec.asString(entries["poster_url"])
            val rawThumb = TypicaJsonCodec.asString(entries["thumb_url"])
            val posterCandidate = when {
                !rawPoster.isNullOrBlank() -> {
                    posterUrlFieldKey = "poster_url"
                    rawPoster
                }
                !rawThumb.isNullOrBlank() -> {
                    posterUrlFieldKey = "thumb_url"
                    rawThumb
                }
                else -> null
            }
            if (posterCandidate != null && EndpointValidator.isAllowed(posterCandidate)) {
                posterUrl = posterCandidate
            }

            val known = mutableSetOf("transcript", "notes", "duration", sourceUrlFieldKey)
            posterUrlFieldKey?.let { known.add(it) }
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
                } else if (cachedBlobBytes == null && fetchedPlaybackUriString == null) {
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
                fetchedPlaybackUriString = playbackUriString
                isUsingLocalCache = true
                playbackError = null
            }
        } else if (sameMediaTarget && fetchedPlaybackUriString != null) {
            playbackUriString = fetchedPlaybackUriString
            isUsingLocalCache = true
            playbackError = null
        }

        segments = parseTranscriptSegments(transcriptText)
        publishLoadState(isLoaded = true)
    }

    suspend fun loadPosterThumbnail(
        item: FfiItem,
        thumbnailLoader: suspend (String) -> BlobThumbnailLoadResult?,
    ) {
        activeItemId = item.id
        activeBlobSha256 = item.blobSha256
        if (item.encryptionMode == FfiEncryptionMode.E2EE_V1 || item.decryptionLocked) {
            posterBytes = null
            isPosterFromLocalCache = false
            isLoadingPoster = false
            publishLoadState(isLoaded = _loadState.value.isLoaded)
            return
        }
        val sha = item.blobSha256?.takeIf { it.isNotBlank() } ?: return
        isLoadingPoster = true
        publishLoadState(isLoaded = _loadState.value.isLoaded)
        try {
            val result = runCatching { thumbnailLoader(sha) }.getOrNull()
            if (activeItemId == item.id && activeBlobSha256 == item.blobSha256 && result != null && result.bytes.isNotEmpty()) {
                posterBytes = result.bytes
                isPosterFromLocalCache = result.fromCache
            }
        } finally {
            if (activeItemId == item.id && activeBlobSha256 == item.blobSha256) {
                isLoadingPoster = false
                publishLoadState(isLoaded = _loadState.value.isLoaded)
            }
        }
    }

    suspend fun fetchMediaBlob(
        item: FfiItem,
        cacheDir: File?,
        blobFetcher: suspend (String, Boolean) -> ByteArray,
        pinned: Boolean = true,
    ) {
        activeItemId = item.id
        activeBlobSha256 = item.blobSha256
        if (item.encryptionMode == FfiEncryptionMode.E2EE_V1 || item.decryptionLocked) {
            playbackError = "Cannot fetch unencrypted blob for E2EE Privacy Vault item"
            isFetchingMediaBlob = false
            publishLoadState(isLoaded = _loadState.value.isLoaded)
            return
        }
        val sha = item.blobSha256?.takeIf { it.isNotBlank() } ?: return
        isFetchingMediaBlob = true
        playbackError = null
        publishLoadState(isLoaded = _loadState.value.isLoaded)
        try {
            val bytes = blobFetcher(sha, pinned)
            if (activeItemId == item.id && activeBlobSha256 == item.blobSha256 && cacheDir != null) {
                val ext = BlobTempFileStore.fileExtension(item.mimeType)
                val cachedFile = BlobTempFileStore.writeCachedFile(
                    bytes = bytes,
                    itemId = item.id,
                    preferredExtension = ext,
                    cacheRootDir = cacheDir,
                )
                if (cachedFile != null) {
                    playbackUriString = cachedFile.toURI().toString()
                    fetchedPlaybackUriString = playbackUriString
                    isUsingLocalCache = true
                    playbackError = null
                }
            }
        } catch (err: CancellationException) {
            throw err
        } catch (err: Throwable) {
            if (activeItemId == item.id && activeBlobSha256 == item.blobSha256) {
                playbackError = err.message ?: "Failed to fetch media blob"
            }
        } finally {
            if (activeItemId == item.id && activeBlobSha256 == item.blobSha256) {
                isFetchingMediaBlob = false
                publishLoadState(isLoaded = _loadState.value.isLoaded)
            }
        }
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
        posterUrl?.let { url ->
            posterUrlFieldKey?.let { key -> payload[key] = url }
        }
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

data class FileLoadState(
    val isLoaded: Boolean = false,
    val previewKind: FilePreviewKind = FilePreviewKind.BINARY,
    val filename: String = "",
    val mimeType: String = "application/octet-stream",
    val byteSize: Int = 0,
    val csvData: CsvTableData? = null,
    val textPreview: String? = null,
    val localFile: File? = null,
    val isFetchingBlob: Boolean = false,
    val fetchError: String? = null,
)

class FileViewerModel {
    private val _loadState = MutableStateFlow(FileLoadState())
    val loadState: StateFlow<FileLoadState> = _loadState.asStateFlow()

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
    var isFetchingBlob: Boolean = false
        private set
    var fetchError: String? = null
        private set

    private val extraFields = linkedMapOf<String, JsonValue>()
    private var activeItemId: String? = null
    private var activeBlobSha256: String? = null
    private var fetchedBytes: ByteArray? = null

    private fun publishLoadState(isLoaded: Boolean) {
        _loadState.value = FileLoadState(
            isLoaded = isLoaded,
            previewKind = previewKind,
            filename = filename,
            mimeType = mimeType,
            byteSize = byteSize,
            csvData = csvData,
            textPreview = textPreview,
            localFile = localFile,
            isFetchingBlob = isFetchingBlob,
            fetchError = fetchError,
        )
    }

    fun load(
        item: FfiItem,
        cachedBlobBytes: ByteArray?,
        cacheDir: File? = null,
        mimeTypeOverride: String? = null,
        contentOverride: String? = null,
    ) {
        val isRestricted = item.encryptionMode == FfiEncryptionMode.E2EE_V1 || item.decryptionLocked
        val sameMediaTarget = activeItemId == item.id &&
            activeBlobSha256 == item.blobSha256 &&
            !isRestricted
        activeItemId = item.id
        activeBlobSha256 = item.blobSha256
        if (!sameMediaTarget) {
            fetchedBytes = null
            isFetchingBlob = false
            fetchError = null
        }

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

        val preservedFetched = if (sameMediaTarget) fetchedBytes else null
        val effectiveBytes = cachedBlobBytes ?: preservedFetched ?: if (raw.isEmpty() || entries != null) null else raw.toByteArray()
        hydrateFileBytes(item.id, effectiveMime, effectiveBytes, cacheDir)
        publishLoadState(isLoaded = true)
    }

    suspend fun fetchFileBlob(
        item: FfiItem,
        cacheDir: File?,
        blobFetcher: suspend (String, Boolean) -> ByteArray,
        pinned: Boolean = false,
    ) {
        activeItemId = item.id
        activeBlobSha256 = item.blobSha256
        if (item.encryptionMode == FfiEncryptionMode.E2EE_V1 || item.decryptionLocked) {
            fetchError = "Cannot fetch unencrypted blob for E2EE Privacy Vault item"
            isFetchingBlob = false
            publishLoadState(isLoaded = _loadState.value.isLoaded)
            return
        }
        val sha = item.blobSha256?.takeIf { it.isNotBlank() } ?: return
        isFetchingBlob = true
        fetchError = null
        publishLoadState(isLoaded = _loadState.value.isLoaded)
        try {
            val bytes = blobFetcher(sha, pinned)
            if (activeItemId == item.id && activeBlobSha256 == item.blobSha256) {
                fetchedBytes = bytes
                hydrateFileBytes(item.id, mimeType, bytes, cacheDir)
            }
        } catch (err: CancellationException) {
            throw err
        } catch (err: Throwable) {
            if (activeItemId == item.id && activeBlobSha256 == item.blobSha256) {
                fetchError = err.message ?: "Failed to fetch file blob"
            }
        } finally {
            if (activeItemId == item.id && activeBlobSha256 == item.blobSha256) {
                isFetchingBlob = false
                publishLoadState(isLoaded = _loadState.value.isLoaded)
            }
        }
    }

    private fun hydrateFileBytes(
        itemId: String,
        effectiveMime: String,
        effectiveBytes: ByteArray?,
        cacheDir: File?,
    ) {
        csvData = null
        textPreview = null
        localFile = null
        byteSize = effectiveBytes?.size ?: 0
        if (effectiveBytes != null && cacheDir != null) {
            val ext = BlobTempFileStore.fileExtension(effectiveMime, filename)
            localFile = BlobTempFileStore.writeCachedFile(effectiveBytes, itemId, ext, cacheDir)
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

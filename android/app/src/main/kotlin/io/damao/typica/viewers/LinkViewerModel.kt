package io.damao.typica.viewers

import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
import uniffi.typica_ffi.FfiExtractedLink
import uniffi.typica_ffi.extractLinks
import java.net.URI

enum class LinkViewerMode(val title: String) {
    CARD("Card"),
    READER_SNAPSHOT("Reader Snapshot"),
    RAW("Raw"),
}

class LinkViewerModel {
    var mode: LinkViewerMode = LinkViewerMode.CARD
    var urlString: String = ""
    var finalUrlString: String? = null
    var siteName: String = ""
    var descriptionText: String = ""
    var notesText: String = ""
        set(value) {
            field = value
            extractedLinks = extractLinks(value)
        }
    var tags: List<String> = emptyList()
    var snapshotHtml: String? = null
    var snapshotMarkdown: String? = null
    var extractedLinks: List<FfiExtractedLink> = emptyList()
        private set

    private val extraFields = linkedMapOf<String, JsonValue>()

    val hasOfflineSnapshot: Boolean
        get() = !snapshotHtml.isNullOrBlank() || !snapshotMarkdown.isNullOrBlank()

    val openableUrl: String?
        get() {
            val candidate = finalUrlString?.takeIf { it.isNotBlank() } ?: urlString
            val trimmed = candidate.trim()
            val uri = runCatching { URI(trimmed) }.getOrNull() ?: return null
            val scheme = uri.scheme?.lowercase() ?: return null
            if ((scheme == "http" || scheme == "https") && !uri.host.isNullOrBlank()) {
                return trimmed
            }
            return null
        }

    fun load(contentInline: String, tags: List<String>) {
        this.tags = tags
        extraFields.clear()
        val entries = TypicaJsonCodec.parseObjectOrNull(contentInline)
        if (entries != null) {
            urlString = TypicaJsonCodec.asString(entries["url"]) ?: ""
            finalUrlString = TypicaJsonCodec.asString(entries["final_url"])
            siteName = TypicaJsonCodec.asString(entries["site_name"]) ?: ""
            descriptionText = TypicaJsonCodec.asString(entries["description"]) ?: ""
            notesText = TypicaJsonCodec.asString(entries["notes"]) ?: ""
            snapshotHtml = TypicaJsonCodec.asString(entries["snapshot_html"])
            snapshotMarkdown = TypicaJsonCodec.asString(entries["snapshot_markdown"])

            val known = setOf(
                "url", "final_url", "site_name", "description", "notes", "snapshot_html", "snapshot_markdown"
            )
            for ((k, v) in entries) {
                if (k !in known) {
                    extraFields[k] = v
                }
            }
        } else {
            val lines = contentInline.lines()
            val firstLine = lines.firstOrNull()?.trim().orEmpty()
            val lower = firstLine.lowercase()
            if (lower.startsWith("http://") || lower.startsWith("https://")) {
                urlString = firstLine
                notesText = lines.drop(1).joinToString("\n").trim()
            } else {
                urlString = ""
                notesText = contentInline
            }
            finalUrlString = null
            siteName = ""
            descriptionText = ""
            snapshotHtml = null
            snapshotMarkdown = null
        }
        extractedLinks = extractLinks(notesText)
    }

    fun addTag(tag: String) {
        val trimmed = tag.trim()
        if (trimmed.isNotEmpty() && trimmed !in tags) {
            tags = tags + trimmed
        }
    }

    fun removeTag(tag: String) {
        tags = tags.filterNot { it == tag }
    }

    fun serializedContentInline(): String {
        val payload = linkedMapOf<String, Any?>()
        for ((k, v) in extraFields) {
            payload[k] = v
        }
        payload["url"] = urlString
        finalUrlString?.takeIf { it.isNotEmpty() }?.let { payload["final_url"] = it }
        if (siteName.isNotEmpty()) payload["site_name"] = siteName
        if (descriptionText.isNotEmpty()) payload["description"] = descriptionText
        if (notesText.isNotEmpty()) payload["notes"] = notesText
        snapshotHtml?.takeIf { it.isNotEmpty() }?.let { payload["snapshot_html"] = it }
        snapshotMarkdown?.takeIf { it.isNotEmpty() }?.let { payload["snapshot_markdown"] = it }
        return TypicaJsonCodec.encodeObject(payload, pretty = true)
    }
}

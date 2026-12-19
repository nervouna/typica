package io.damao.typica.viewers

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.buildAnnotatedString
import io.damao.typica.state.EditorFindMatch
import kotlin.math.roundToInt

object StructuredViewerFindSupport {
    fun buildHighlightedAnnotatedString(
        text: String,
        matches: List<EditorFindMatch>,
        activeMatchIndex: Int?,
        inactiveColor: Color,
        activeColor: Color,
    ): AnnotatedString {
        if (matches.isEmpty() || text.isEmpty()) {
            return AnnotatedString(text)
        }
        return buildAnnotatedString {
            append(text)
            matches.forEachIndexed { index, match ->
                val start = match.start.coerceIn(0, text.length)
                val end = match.end.coerceIn(start, text.length)
                if (end > start) {
                    val color = if (index == activeMatchIndex) activeColor else inactiveColor
                    addStyle(SpanStyle(background = color), start, end)
                }
            }
        }
    }

    fun resolveActiveSelection(
        textLength: Int,
        matches: List<EditorFindMatch>,
        activeMatchIndex: Int?,
    ): TextRange? {
        val index = activeMatchIndex ?: return null
        if (index !in matches.indices) {
            return null
        }
        val match = matches[index]
        val start = match.start.coerceIn(0, textLength)
        val end = match.end.coerceIn(start, textLength)
        return TextRange(start, end)
    }

    fun shouldAutoSwitchToSource(
        matches: List<EditorFindMatch>,
        activeMatchIndex: Int?,
    ): Boolean = matches.isNotEmpty() && activeMatchIndex != null && activeMatchIndex in matches.indices

    fun resolveJsonModeForFind(
        currentMode: StructuredViewerMode,
        hasActiveMatch: Boolean,
    ): StructuredViewerMode {
        if (!hasActiveMatch) {
            return currentMode
        }
        return when (currentMode) {
            StructuredViewerMode.TREE -> StructuredViewerMode.SOURCE
            StructuredViewerMode.SOURCE, StructuredViewerMode.SPLIT -> currentMode
        }
    }

    fun resolveJsonlModeForFind(
        currentMode: JsonlViewerMode,
        hasActiveMatch: Boolean,
    ): JsonlViewerMode {
        if (!hasActiveMatch) {
            return currentMode
        }
        return JsonlViewerMode.SOURCE
    }

    fun resolveXmlModeForFind(
        currentMode: XmlViewerMode,
        hasActiveMatch: Boolean,
    ): XmlViewerMode {
        if (!hasActiveMatch) {
            return currentMode
        }
        return XmlViewerMode.SOURCE
    }

    fun resolveHtmlModeForFind(
        currentMode: HtmlViewerMode,
        hasActiveMatch: Boolean,
    ): HtmlViewerMode {
        if (!hasActiveMatch) {
            return currentMode
        }
        return when (currentMode) {
            HtmlViewerMode.PREVIEW -> HtmlViewerMode.SOURCE
            HtmlViewerMode.SOURCE, HtmlViewerMode.SPLIT -> currentMode
        }
    }

    fun resolveLinkModeForFind(
        currentMode: LinkViewerMode,
        hasActiveMatch: Boolean,
    ): LinkViewerMode {
        if (!hasActiveMatch) {
            return currentMode
        }
        return LinkViewerMode.RAW
    }

    fun computeRevealScrollOffset(
        lineTopPx: Float,
        lineBottomPx: Float,
        currentScrollPx: Int,
        viewportHeightPx: Int,
        maxScrollPx: Int,
    ): Int? {
        if (viewportHeightPx <= 0 || maxScrollPx <= 0) {
            return null
        }
        val visibleTop = currentScrollPx.toFloat()
        val visibleBottom = (currentScrollPx + viewportHeightPx).toFloat()
        if (lineTopPx >= visibleTop && lineBottomPx <= visibleBottom) {
            return null
        }
        val desired = (lineTopPx - viewportHeightPx / 3f).roundToInt()
        return desired.coerceIn(0, maxScrollPx)
    }

    fun isLayoutReadyForReveal(
        layoutText: String?,
        sourceText: String,
        lineCount: Int,
        targetOffset: Int,
        findRevealToken: Long,
        scrolledRevealToken: Long,
    ): Boolean {
        if (layoutText == null || findRevealToken <= 0L || findRevealToken == scrolledRevealToken) {
            return false
        }
        if (lineCount <= 0 || layoutText != sourceText) {
            return false
        }
        return targetOffset in 0..layoutText.length
    }
}

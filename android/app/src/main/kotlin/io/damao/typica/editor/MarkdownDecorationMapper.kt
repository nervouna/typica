package io.damao.typica.editor

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.sp
import io.damao.typica.ui.theme.TypicaColors
import io.damao.typica.ui.theme.parseHexColor
import uniffi.typica_ffi.FfiMarkdownDocument
import uniffi.typica_ffi.FfiMarkdownSpan
import uniffi.typica_ffi.FfiResolvedTheme

sealed interface MarkdownSpanRole {
    data class Heading(val level: Int) : MarkdownSpanRole
    data object Strong : MarkdownSpanRole
    data object Emphasis : MarkdownSpanRole
    data object StrongEmphasis : MarkdownSpanRole
    data object Strikethrough : MarkdownSpanRole
    data object InlineCode : MarkdownSpanRole
    data class FencedCode(val language: String?) : MarkdownSpanRole
    data object CodeBody : MarkdownSpanRole
    data class Link(val url: String?) : MarkdownSpanRole
    data object Image : MarkdownSpanRole
    data object WikiLink : MarkdownSpanRole
    data object Embed : MarkdownSpanRole
    data object TypicaUri : MarkdownSpanRole
    data object Autolink : MarkdownSpanRole
    data object Blockquote : MarkdownSpanRole
    data object Callout : MarkdownSpanRole
    data object Table : MarkdownSpanRole
    data object TableRow : MarkdownSpanRole
    data object TableCell : MarkdownSpanRole
    data object InlineMath : MarkdownSpanRole
    data object BlockMath : MarkdownSpanRole
    data object ThematicBreak : MarkdownSpanRole
    data object ListItem : MarkdownSpanRole
    data class Other(val tag: String) : MarkdownSpanRole

    companion object {
        fun fromFfi(span: FfiMarkdownSpan): MarkdownSpanRole {
            val tag = span.kindTag
            return when {
                tag == "heading" -> Heading((span.headingLevel?.toInt() ?: 1).coerceIn(1, 6))
                tag == "strong" -> Strong
                tag == "emphasis" -> Emphasis
                tag == "strong_emphasis" -> StrongEmphasis
                tag == "strikethrough" -> Strikethrough
                tag == "inline_code" -> InlineCode
                tag == "fenced_code" -> FencedCode(span.codeLanguage)
                tag == "code_body" -> CodeBody
                tag == "link" -> Link(span.linkUrl)
                tag == "Blockquote" -> Blockquote
                tag == "InlineMath" -> InlineMath
                tag == "BlockMath" -> BlockMath
                tag == "ThematicBreak" -> ThematicBreak
                tag.startsWith("Image") -> Image
                tag.startsWith("WikiLink") -> WikiLink
                tag.startsWith("Embed") -> Embed
                tag.startsWith("TypicaUri") -> TypicaUri
                tag.startsWith("Autolink") -> Autolink
                tag.startsWith("Callout") -> Callout
                tag.startsWith("TableRow") -> TableRow
                tag.startsWith("TableCell") -> TableCell
                tag.startsWith("Table") -> Table
                tag.startsWith("ListItem") -> ListItem
                else -> Other(tag)
            }
        }
    }
}

data class MarkdownDecorationRun(
    val start: Int,
    val end: Int,
    val role: MarkdownSpanRole,
    val isOnActiveLine: Boolean,
    val syntaxRanges: List<IntRange>,
    val contentRange: IntRange?,
    val headingScale: Float = 1.0f,
    val isBold: Boolean = false,
    val isItalic: Boolean = false,
    val isStrikethrough: Boolean = false,
    val isUnderline: Boolean = false,
    val isMonospace: Boolean = false,
    val foregroundHex: String? = null,
    val backgroundHex: String? = null,
)

data class MarkdownDecorationPlan(
    val source: String,
    val runs: List<MarkdownDecorationRun>,
    val cjkLatinBoundaries: List<Int>,
)

class MarkdownDecorationMapper {

    companion object {
        const val MAX_LIVE_PREVIEW_UTF16_LENGTH = 262_144
        const val MAX_STYLED_SPANS = 4_096
        const val SPAN_WINDOW_RADIUS = 16_384
        const val MAX_CJK_AUTO_SPACING_BOUNDARIES = 4_096

        fun cjkLatinBoundaryLocations(text: String, limit: Int? = null): List<Int> {
            val locations = mutableListOf<Int>()
            var prevOffset = 0
            var prevClass: BoundaryCharClass? = null
            var utf16Index = 0
            var i = 0
            while (i < text.length) {
                val cp = text.codePointAt(i)
                val charCount = Character.charCount(cp)
                val currentClass = classifyCodePoint(cp)
                if (prevClass != null && currentClass != null) {
                    val isCross = (prevClass == BoundaryCharClass.CJK && currentClass == BoundaryCharClass.LATIN_OR_DIGIT) ||
                        (prevClass == BoundaryCharClass.LATIN_OR_DIGIT && currentClass == BoundaryCharClass.CJK)
                    if (isCross) {
                        locations.add(prevOffset)
                        if (limit != null && locations.size >= limit) {
                            break
                        }
                    }
                }
                prevOffset = utf16Index
                prevClass = currentClass
                utf16Index += charCount
                i += charCount
            }
            return locations
        }

        private enum class BoundaryCharClass {
            CJK,
            LATIN_OR_DIGIT,
        }

        private fun classifyCodePoint(v: Int): BoundaryCharClass? {
            if (v in 0x4E00..0x9FFF ||
                v in 0x3400..0x4DBF ||
                v in 0x20000..0x2EBE0 ||
                v in 0xF900..0xFAFF ||
                v in 0x3040..0x309F ||
                v in 0x30A0..0x30FF ||
                v in 0x3100..0x312F ||
                v in 0xAC00..0xD7AF ||
                v in 0x1100..0x11FF
            ) {
                return BoundaryCharClass.CJK
            }
            if (v in 0x30..0x39 ||
                v in 0x41..0x5A ||
                v in 0x61..0x7A ||
                (v in 0xC0..0xFF && v != 0xD7 && v != 0xF7) ||
                v in 0x100..0x24F
            ) {
                return BoundaryCharClass.LATIN_OR_DIGIT
            }
            return null
        }
    }

    fun buildPlan(
        source: String,
        theme: FfiResolvedTheme?,
        selectionStart: Int,
        selectionEnd: Int,
        document: FfiMarkdownDocument? = null,
    ): MarkdownDecorationPlan {
        val totalLen = source.length
        if (totalLen == 0 || totalLen > MAX_LIVE_PREVIEW_UTF16_LENGTH) {
            return MarkdownDecorationPlan(source = source, runs = emptyList(), cjkLatinBoundaries = emptyList())
        }

        val clampedStart = selectionStart.coerceIn(0, totalLen)
        val clampedEnd = selectionEnd.coerceIn(clampedStart, totalLen)
        val activeEndLoc = if (clampedEnd > clampedStart) (clampedEnd - 1).coerceAtLeast(clampedStart) else clampedStart
        val lineStarts = computeLineStarts(source)
        val activeLineStart = lineIndex(clampedStart, lineStarts)
        val activeLineEnd = lineIndex(activeEndLoc, lineStarts)

        val ownedDoc = if (document == null) FfiMarkdownDocument.parse(source) else null
        val activeDoc = document ?: ownedDoc!!
        return try {
            val allSpans = activeDoc.spans()
            val spansToApply = if (allSpans.size > MAX_STYLED_SPANS) {
                val windowStart = (clampedStart - SPAN_WINDOW_RADIUS).coerceAtLeast(0)
                val windowEnd = (activeEndLoc + SPAN_WINDOW_RADIUS).coerceAtMost(totalLen)
                activeDoc.spansInUtf16Range(windowStart.toUInt(), windowEnd.toUInt()).take(MAX_STYLED_SPANS)
            } else {
                allSpans
            }

            val runs = spansToApply.mapNotNull { ffiSpan ->
                val start = ffiSpan.utf16Start.toInt()
                val end = ffiSpan.utf16End.toInt()
                if (start < 0 || end <= start || end > totalLen) {
                    return@mapNotNull null
                }
                val role = MarkdownSpanRole.fromFfi(ffiSpan)
                val spanLineStart = lineIndex(start, lineStarts)
                val spanLineEnd = lineIndex((end - 1).coerceAtLeast(start), lineStarts)
                val isActive = spanLineEnd >= activeLineStart && spanLineStart <= activeLineEnd
                mapSpanToRun(
                    source = source,
                    start = start,
                    end = end,
                    role = role,
                    isOnActiveLine = isActive,
                    theme = theme,
                )
            }

            val boundaries = if (theme?.typography?.cjkLatinAutoSpacing != false) {
                cjkLatinBoundaryLocations(source, limit = MAX_CJK_AUTO_SPACING_BOUNDARIES)
            } else {
                emptyList()
            }

            MarkdownDecorationPlan(source = source, runs = runs, cjkLatinBoundaries = boundaries)
        } finally {
            ownedDoc?.close()
        }
    }

    fun toAnnotatedString(
        source: String,
        colors: TypicaColors,
        theme: FfiResolvedTheme?,
        selectionStart: Int,
        selectionEnd: Int,
    ): AnnotatedString {
        val plan = buildPlan(source, theme, selectionStart, selectionEnd)
        val baseFontSize = (theme?.typography?.fontSize ?: 15.0).toFloat().coerceIn(12f, 24f)
        val builder = AnnotatedString.Builder(source)
        val mutedSyntax = colors.fgMuted.copy(alpha = 0.35f)
        val revealedSyntax = colors.fgSecondary

        for (run in plan.runs) {
            val fg = run.foregroundHex?.let { parseHexColor(it, colors.fgPrimary) }
            val bg = run.backgroundHex?.let { parseHexColor(it, Color.Transparent) }
            val targetRange = run.contentRange ?: (run.start until run.end)
            if (targetRange.first < targetRange.lastExclusive()) {
                builder.addStyle(
                    style = SpanStyle(
                        color = fg ?: Color.Unspecified,
                        background = bg ?: Color.Unspecified,
                        fontWeight = if (run.isBold) FontWeight.Bold else null,
                        fontStyle = if (run.isItalic) FontStyle.Italic else null,
                        textDecoration = when {
                            run.isStrikethrough && run.isUnderline ->
                                TextDecoration.combine(listOf(TextDecoration.LineThrough, TextDecoration.Underline))
                            run.isStrikethrough -> TextDecoration.LineThrough
                            run.isUnderline -> TextDecoration.Underline
                            else -> null
                        },
                        fontFamily = if (run.isMonospace) FontFamily.Monospace else null,
                        fontSize = if (run.headingScale > 1.01f) (baseFontSize * run.headingScale).sp else androidx.compose.ui.unit.TextUnit.Unspecified,
                    ),
                    start = targetRange.first,
                    end = targetRange.lastExclusive(),
                )
            }

            for (syntax in run.syntaxRanges) {
                if (syntax.first < syntax.lastExclusive()) {
                    builder.addStyle(
                        style = SpanStyle(
                            color = if (run.isOnActiveLine) revealedSyntax else mutedSyntax,
                            fontSize = if (!run.isOnActiveLine && run.role is MarkdownSpanRole.Heading) {
                                (baseFontSize * 0.7f).sp
                            } else {
                                androidx.compose.ui.unit.TextUnit.Unspecified
                            },
                        ),
                        start = syntax.first,
                        end = syntax.lastExclusive(),
                    )
                }
            }
        }

        return builder.toAnnotatedString()
    }

    private fun mapSpanToRun(
        source: String,
        start: Int,
        end: Int,
        role: MarkdownSpanRole,
        isOnActiveLine: Boolean,
        theme: FfiResolvedTheme?,
    ): MarkdownDecorationRun {
        val syntax = theme?.syntax
        val tokens = theme?.tokens
        return when (role) {
            is MarkdownSpanRole.Heading -> {
                val scale = when (role.level) {
                    1 -> 1.75f
                    2 -> 1.45f
                    3 -> 1.25f
                    4 -> 1.12f
                    5 -> 1.05f
                    else -> 1.0f
                }
                val prefixLen = leadingPrefixLength(source, start, end, '#')
                val syntaxRanges = if (prefixLen > 0) {
                    val withSpace = if (start + prefixLen < end && source[start + prefixLen] == ' ') prefixLen + 1 else prefixLen
                    listOf(start until (start + withSpace))
                } else {
                    emptyList()
                }
                MarkdownDecorationRun(
                    start = start,
                    end = end,
                    role = role,
                    isOnActiveLine = isOnActiveLine,
                    syntaxRanges = syntaxRanges,
                    contentRange = start until end,
                    headingScale = scale,
                    isBold = true,
                    foregroundHex = syntax?.heading,
                )
            }
            MarkdownSpanRole.Strong -> MarkdownDecorationRun(
                start = start,
                end = end,
                role = role,
                isOnActiveLine = isOnActiveLine,
                syntaxRanges = symmetricDelimiters(start, end, 2),
                contentRange = start until end,
                isBold = true,
            )
            MarkdownSpanRole.Emphasis -> MarkdownDecorationRun(
                start = start,
                end = end,
                role = role,
                isOnActiveLine = isOnActiveLine,
                syntaxRanges = symmetricDelimiters(start, end, 1),
                contentRange = start until end,
                isItalic = true,
            )
            MarkdownSpanRole.StrongEmphasis -> MarkdownDecorationRun(
                start = start,
                end = end,
                role = role,
                isOnActiveLine = isOnActiveLine,
                syntaxRanges = symmetricDelimiters(start, end, 3),
                contentRange = start until end,
                isBold = true,
                isItalic = true,
            )
            MarkdownSpanRole.Strikethrough -> MarkdownDecorationRun(
                start = start,
                end = end,
                role = role,
                isOnActiveLine = isOnActiveLine,
                syntaxRanges = symmetricDelimiters(start, end, 2),
                contentRange = start until end,
                isStrikethrough = true,
                foregroundHex = tokens?.fgMuted,
            )
            MarkdownSpanRole.InlineCode -> {
                val ticks = leadingPrefixLength(source, start, end, '`').coerceAtLeast(1)
                MarkdownDecorationRun(
                    start = start,
                    end = end,
                    role = role,
                    isOnActiveLine = isOnActiveLine,
                    syntaxRanges = symmetricDelimiters(start, end, ticks),
                    contentRange = start until end,
                    isMonospace = true,
                    foregroundHex = syntax?.code,
                    backgroundHex = syntax?.codeBg,
                )
            }
            is MarkdownSpanRole.FencedCode -> MarkdownDecorationRun(
                start = start,
                end = end,
                role = role,
                isOnActiveLine = isOnActiveLine,
                syntaxRanges = fencedCodeSyntax(source, start, end),
                contentRange = start until end,
                isMonospace = true,
                backgroundHex = syntax?.codeBg,
            )
            MarkdownSpanRole.CodeBody -> MarkdownDecorationRun(
                start = start,
                end = end,
                role = role,
                isOnActiveLine = isOnActiveLine,
                syntaxRanges = emptyList(),
                contentRange = start until end,
                isMonospace = true,
                foregroundHex = syntax?.code,
                backgroundHex = syntax?.codeBg,
            )
            is MarkdownSpanRole.Link -> {
                val parsed = parseMarkdownLinkRanges(source, start, end)
                MarkdownDecorationRun(
                    start = start,
                    end = end,
                    role = role,
                    isOnActiveLine = isOnActiveLine,
                    syntaxRanges = parsed.first,
                    contentRange = parsed.second ?: (start until end),
                    isUnderline = true,
                    foregroundHex = syntax?.link,
                )
            }
            MarkdownSpanRole.WikiLink, MarkdownSpanRole.Embed -> {
                val prefixLen = if (role == MarkdownSpanRole.Embed) 3 else 2
                val parsed = parseWikiRanges(start, end, prefixLen)
                MarkdownDecorationRun(
                    start = start,
                    end = end,
                    role = role,
                    isOnActiveLine = isOnActiveLine,
                    syntaxRanges = parsed.first,
                    contentRange = parsed.second ?: (start until end),
                    isUnderline = true,
                    foregroundHex = syntax?.link,
                )
            }
            MarkdownSpanRole.Image -> MarkdownDecorationRun(
                start = start,
                end = end,
                role = role,
                isOnActiveLine = isOnActiveLine,
                syntaxRanges = emptyList(),
                contentRange = start until end,
                foregroundHex = syntax?.link,
            )
            MarkdownSpanRole.TypicaUri, MarkdownSpanRole.Autolink -> MarkdownDecorationRun(
                start = start,
                end = end,
                role = role,
                isOnActiveLine = isOnActiveLine,
                syntaxRanges = if (source[start] == '<' && source[end - 1] == '>') {
                    symmetricDelimiters(start, end, 1)
                } else {
                    emptyList()
                },
                contentRange = start until end,
                isUnderline = true,
                foregroundHex = syntax?.link,
            )
            MarkdownSpanRole.Blockquote, MarkdownSpanRole.Callout -> MarkdownDecorationRun(
                start = start,
                end = end,
                role = role,
                isOnActiveLine = isOnActiveLine,
                syntaxRanges = emptyList(),
                contentRange = start until end,
                foregroundHex = syntax?.blockquote,
            )
            MarkdownSpanRole.InlineMath, MarkdownSpanRole.BlockMath -> MarkdownDecorationRun(
                start = start,
                end = end,
                role = role,
                isOnActiveLine = isOnActiveLine,
                syntaxRanges = symmetricDelimiters(start, end, if (role == MarkdownSpanRole.BlockMath) 2 else 1),
                contentRange = start until end,
                isMonospace = true,
                foregroundHex = syntax?.typeName,
                backgroundHex = syntax?.codeBg,
            )
            MarkdownSpanRole.ThematicBreak -> MarkdownDecorationRun(
                start = start,
                end = end,
                role = role,
                isOnActiveLine = isOnActiveLine,
                syntaxRanges = listOf(start until end),
                contentRange = null,
                foregroundHex = tokens?.border,
            )
            MarkdownSpanRole.ListItem -> MarkdownDecorationRun(
                start = start,
                end = end,
                role = role,
                isOnActiveLine = isOnActiveLine,
                syntaxRanges = emptyList(),
                contentRange = start until end,
                foregroundHex = tokens?.accent,
            )
            MarkdownSpanRole.Table, MarkdownSpanRole.TableRow, MarkdownSpanRole.TableCell -> MarkdownDecorationRun(
                start = start,
                end = end,
                role = role,
                isOnActiveLine = isOnActiveLine,
                syntaxRanges = emptyList(),
                contentRange = start until end,
                isMonospace = true,
            )
            is MarkdownSpanRole.Other -> MarkdownDecorationRun(
                start = start,
                end = end,
                role = role,
                isOnActiveLine = isOnActiveLine,
                syntaxRanges = emptyList(),
                contentRange = start until end,
            )
        }
    }

    private fun computeLineStarts(text: String): IntArray {
        val starts = mutableListOf(0)
        for (i in text.indices) {
            if (text[i] == '\n' && i + 1 <= text.length) {
                starts.add(i + 1)
            }
        }
        return starts.toIntArray()
    }

    private fun lineIndex(offset: Int, lineStarts: IntArray): Int {
        var low = 0
        var high = lineStarts.lastIndex
        while (low <= high) {
            val mid = (low + high) ushr 1
            if (lineStarts[mid] <= offset) {
                low = mid + 1
            } else {
                high = mid - 1
            }
        }
        return (low - 1).coerceAtLeast(0)
    }

    private fun leadingPrefixLength(text: String, start: Int, end: Int, target: Char): Int {
        var count = 0
        while (start + count < end && text[start + count] == target) {
            count += 1
        }
        return count
    }

    private fun symmetricDelimiters(start: Int, end: Int, delimiterLen: Int): List<IntRange> {
        if (end - start <= delimiterLen * 2) {
            return emptyList()
        }
        return listOf(
            start until (start + delimiterLen),
            (end - delimiterLen) until end,
        )
    }

    private fun fencedCodeSyntax(text: String, start: Int, end: Int): List<IntRange> {
        val firstNewline = text.indexOf('\n', start).let { if (it in start until end) it else end }
        val lastNewline = text.lastIndexOf('\n', end - 1).let { if (it in start until end) it + 1 else end }
        val out = mutableListOf<IntRange>()
        if (firstNewline > start) {
            out.add(start until firstNewline)
        }
        if (lastNewline in (firstNewline + 1) until end) {
            out.add(lastNewline until end)
        }
        return out
    }

    private fun parseMarkdownLinkRanges(text: String, start: Int, end: Int): Pair<List<IntRange>, IntRange?> {
        if (start >= end || text[start] != '[') {
            return emptyList<IntRange>() to null
        }
        val closeBracket = text.indexOf(']', start + 1)
        if (closeBracket < 0 || closeBracket >= end) {
            return emptyList<IntRange>() to null
        }
        val syntax = mutableListOf<IntRange>()
        syntax.add(start until (start + 1))
        syntax.add(closeBracket until end)
        val content = if (closeBracket > start + 1) (start + 1) until closeBracket else null
        return syntax to content
    }

    private fun parseWikiRanges(start: Int, end: Int, prefixLen: Int): Pair<List<IntRange>, IntRange?> {
        if (end - start <= prefixLen + 2) {
            return emptyList<IntRange>() to null
        }
        val syntax = listOf(
            start until (start + prefixLen),
            (end - 2) until end,
        )
        val content = (start + prefixLen) until (end - 2)
        return syntax to content
    }

    private fun IntRange.lastExclusive(): Int = if (isEmpty()) first else last + 1
}

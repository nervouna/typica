package io.damao.typica.editor

import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec

data class EditorTextTransformResult(
    val text: String,
    val selectionStart: Int,
    val selectionEnd: Int,
    val patches: List<EditorTextPatch>,
)

object EditorFormattingCommands {
    fun applyCommand(
        commandId: String,
        text: String,
        selectionStart: Int,
        selectionEnd: Int,
        count: Int = 1,
        argsJson: String? = null,
    ): EditorTextTransformResult? {
        return when (commandId) {
            "editor.toggle_bold" -> toggleWrap(text, selectionStart, selectionEnd, "**", "**")
            "editor.toggle_italic" -> toggleWrap(text, selectionStart, selectionEnd, "*", "*")
            "editor.toggle_code" -> toggleWrap(text, selectionStart, selectionEnd, "`", "`")
            "editor.insert_link" -> insertLink(text, selectionStart, selectionEnd, argsJson)
            "editor.indent" -> indentLines(text, selectionStart, selectionEnd, indent = true, count = count)
            "editor.outdent" -> indentLines(text, selectionStart, selectionEnd, indent = false, count = count)
            else -> null
        }
    }

    private fun toggleWrap(
        text: String,
        selectionStart: Int,
        selectionEnd: Int,
        prefix: String,
        suffix: String,
    ): EditorTextTransformResult {
        val len = text.length
        val safeStart = minOf(selectionStart, selectionEnd).coerceIn(0, len)
        val safeEnd = maxOf(selectionStart, selectionEnd).coerceIn(safeStart, len)
        val inner = text.substring(safeStart, safeEnd)
        val pLen = prefix.length
        val sLen = suffix.length

        if (isInnerWrapped(inner, prefix, suffix)) {
            val patches = listOf(
                EditorTextPatch(safeStart, safeStart + pLen, ""),
                EditorTextPatch(safeEnd - sLen, safeEnd, ""),
            )
            val updated = EditorPendingEditApplier.applyPatchesToText(text, patches)
                ?: text.replaceRange(safeStart, safeEnd, inner.substring(pLen, inner.length - sLen))
            val nextEnd = safeStart + (inner.length - pLen - sLen)
            return EditorTextTransformResult(
                text = updated,
                selectionStart = safeStart,
                selectionEnd = nextEnd,
                patches = patches,
            )
        }

        if (isSurroundedByMarkers(text, safeStart, safeEnd, prefix, suffix)) {
            val patches = listOf(
                EditorTextPatch(safeStart - pLen, safeStart, ""),
                EditorTextPatch(safeEnd, safeEnd + sLen, ""),
            )
            val updated = EditorPendingEditApplier.applyPatchesToText(text, patches)
                ?: text.removeRange(safeEnd, safeEnd + sLen).removeRange(safeStart - pLen, safeStart)
            return EditorTextTransformResult(
                text = updated,
                selectionStart = safeStart - pLen,
                selectionEnd = safeEnd - pLen,
                patches = patches,
            )
        }

        return if (safeStart == safeEnd) {
            val patches = listOf(EditorTextPatch(safeStart, safeStart, prefix + suffix))
            val updated = EditorPendingEditApplier.applyPatchesToText(text, patches)
                ?: StringBuilder(text).insert(safeStart, prefix + suffix).toString()
            val cursor = safeStart + pLen
            EditorTextTransformResult(
                text = updated,
                selectionStart = cursor,
                selectionEnd = cursor,
                patches = patches,
            )
        } else {
            val patches = listOf(
                EditorTextPatch(safeStart, safeStart, prefix),
                EditorTextPatch(safeEnd, safeEnd, suffix),
            )
            val updated = EditorPendingEditApplier.applyPatchesToText(text, patches)
                ?: text.replaceRange(safeStart, safeEnd, prefix + inner + suffix)
            EditorTextTransformResult(
                text = updated,
                selectionStart = safeStart + pLen,
                selectionEnd = safeEnd + pLen,
                patches = patches,
            )
        }
    }

    private fun isInnerWrapped(inner: String, prefix: String, suffix: String): Boolean {
        if (inner.length < prefix.length + suffix.length) {
            return false
        }
        if (!inner.startsWith(prefix) || !inner.endsWith(suffix)) {
            return false
        }
        if (prefix == "*") {
            val validStart = !inner.startsWith("**") || (inner.startsWith("***") && inner.length >= 7)
            val validEnd = !inner.endsWith("**") || (inner.endsWith("***") && inner.length >= 7)
            return validStart && validEnd
        }
        return true
    }

    private fun isSurroundedByMarkers(
        text: String,
        safeStart: Int,
        safeEnd: Int,
        prefix: String,
        suffix: String,
    ): Boolean {
        val pLen = prefix.length
        val sLen = suffix.length
        if (safeStart < pLen || safeEnd + sLen > text.length) {
            return false
        }
        if (text.substring(safeStart - pLen, safeStart) != prefix ||
            text.substring(safeEnd, safeEnd + sLen) != suffix
        ) {
            return false
        }
        if (prefix == "*") {
            val leftAsterisks = countTrailingChars(text, safeStart, '*')
            val rightAsterisks = countLeadingChars(text, safeEnd, '*')
            return leftAsterisks % 2 == 1 && rightAsterisks % 2 == 1
        }
        return true
    }

    private fun countTrailingChars(text: String, beforeIndex: Int, target: Char): Int {
        var count = 0
        var idx = beforeIndex - 1
        while (idx >= 0 && text[idx] == target) {
            count += 1
            idx -= 1
        }
        return count
    }

    private fun countLeadingChars(text: String, fromIndex: Int, target: Char): Int {
        var count = 0
        var idx = fromIndex
        while (idx < text.length && text[idx] == target) {
            count += 1
            idx += 1
        }
        return count
    }

    private fun insertLink(
        text: String,
        selectionStart: Int,
        selectionEnd: Int,
        argsJson: String?,
    ): EditorTextTransformResult {
        val len = text.length
        val safeStart = minOf(selectionStart, selectionEnd).coerceIn(0, len)
        val safeEnd = maxOf(selectionStart, selectionEnd).coerceIn(safeStart, len)

        val parsedArgs = argsJson?.let { raw ->
            runCatching { TypicaJsonCodec.parse(raw) as? JsonValue.Object }.getOrNull()
        }
        val linkText = TypicaJsonCodec.asString(parsedArgs?.entries?.get("text"))?.ifBlank { null }
        val linkUrl = TypicaJsonCodec.asString(parsedArgs?.entries?.get("url"))?.ifBlank { null }

        if (linkText != null && linkUrl != null) {
            val snippet = "[$linkText]($linkUrl)"
            val patches = listOf(EditorTextPatch(safeStart, safeEnd, snippet))
            val updated = EditorPendingEditApplier.applyPatchesToText(text, patches)
                ?: text.replaceRange(safeStart, safeEnd, snippet)
            val cursor = safeStart + snippet.length
            return EditorTextTransformResult(
                text = updated,
                selectionStart = cursor,
                selectionEnd = cursor,
                patches = patches,
            )
        }

        if (linkText != null) {
            val snippet = "[$linkText](url)"
            val patches = listOf(EditorTextPatch(safeStart, safeEnd, snippet))
            val updated = EditorPendingEditApplier.applyPatchesToText(text, patches)
                ?: text.replaceRange(safeStart, safeEnd, snippet)
            return EditorTextTransformResult(
                text = updated,
                selectionStart = safeStart + 1,
                selectionEnd = safeStart + 1 + linkText.length,
                patches = patches,
            )
        }

        val resolvedUrl = linkUrl ?: "url"

        return if (safeStart == safeEnd) {
            val snippet = "[]($resolvedUrl)"
            val patches = listOf(EditorTextPatch(safeStart, safeStart, snippet))
            val updated = EditorPendingEditApplier.applyPatchesToText(text, patches)
                ?: StringBuilder(text).insert(safeStart, snippet).toString()
            val cursor = safeStart + 1
            EditorTextTransformResult(
                text = updated,
                selectionStart = cursor,
                selectionEnd = cursor,
                patches = patches,
            )
        } else {
            val suffix = "]($resolvedUrl)"
            val patches = listOf(
                EditorTextPatch(safeStart, safeStart, "["),
                EditorTextPatch(safeEnd, safeEnd, suffix),
            )
            val updated = EditorPendingEditApplier.applyPatchesToText(text, patches)
                ?: text.replaceRange(safeStart, safeEnd, "[${text.substring(safeStart, safeEnd)}$suffix")
            EditorTextTransformResult(
                text = updated,
                selectionStart = safeStart + 1,
                selectionEnd = safeEnd + 1,
                patches = patches,
            )
        }
    }

    private fun indentLines(
        text: String,
        selectionStart: Int,
        selectionEnd: Int,
        indent: Boolean,
        count: Int,
    ): EditorTextTransformResult {
        val len = text.length
        val safeStart = minOf(selectionStart, selectionEnd).coerceIn(0, len)
        val safeEnd = maxOf(selectionStart, selectionEnd).coerceIn(safeStart, len)
        val steps = count.coerceAtLeast(1)

        val firstLineStart = lineStartIndex(text, safeStart)
        val lastProbe = if (safeEnd > safeStart) (safeEnd - 1).coerceAtLeast(safeStart) else safeStart
        val lastLineStart = lineStartIndex(text, lastProbe)
        val lastLineEnd = lineEndIndex(text, lastProbe)
        val singleLine = firstLineStart == lastLineStart

        val patches = mutableListOf<EditorTextPatch>()
        val indentPad = "  ".repeat(steps)
        var lineStart = firstLineStart
        while (lineStart <= lastLineEnd) {
            val lineEnd = lineEndIndex(text, lineStart)
            if (indent) {
                if (lineEnd > lineStart || singleLine) {
                    patches.add(EditorTextPatch(lineStart, lineStart, indentPad))
                }
            } else {
                var removeCount = 0
                var remaining = steps
                while (remaining > 0 && lineStart + removeCount < lineEnd) {
                    val ch = text[lineStart + removeCount]
                    if (ch == '\t') {
                        removeCount += 1
                    } else if (ch == ' ') {
                        var spaces = 0
                        while (spaces < 2 &&
                            lineStart + removeCount + spaces < lineEnd &&
                            text[lineStart + removeCount + spaces] == ' '
                        ) {
                            spaces += 1
                        }
                        removeCount += spaces
                    } else {
                        break
                    }
                    remaining -= 1
                }
                if (removeCount > 0) {
                    patches.add(EditorTextPatch(lineStart, lineStart + removeCount, ""))
                }
            }
            if (lineEnd >= lastLineEnd || lineEnd >= len) {
                break
            }
            lineStart = lineEnd + 1
        }

        if (patches.isEmpty()) {
            return EditorTextTransformResult(
                text = text,
                selectionStart = safeStart,
                selectionEnd = safeEnd,
                patches = emptyList(),
            )
        }

        val updated = EditorPendingEditApplier.applyPatchesToText(text, patches) ?: text
        val isCollapsed = safeStart == safeEnd
        val nextSelStart = adjustOffset(
            offset = safeStart,
            patches = patches,
            keepAtFirstLineStart = !isCollapsed && safeStart == firstLineStart,
            firstLineStart = firstLineStart,
        ).coerceIn(0, updated.length)
        val nextSelEnd = if (isCollapsed) {
            nextSelStart
        } else {
            adjustOffset(
                offset = safeEnd,
                patches = patches,
                keepAtFirstLineStart = false,
                firstLineStart = firstLineStart,
            ).coerceIn(nextSelStart, updated.length)
        }
        return EditorTextTransformResult(
            text = updated,
            selectionStart = nextSelStart,
            selectionEnd = nextSelEnd,
            patches = patches,
        )
    }

    private fun adjustOffset(
        offset: Int,
        patches: List<EditorTextPatch>,
        keepAtFirstLineStart: Boolean,
        firstLineStart: Int,
    ): Int {
        if (keepAtFirstLineStart && offset == firstLineStart) {
            return firstLineStart
        }
        var shift = 0
        for (patch in patches) {
            val delta = patch.replacement.length - (patch.end - patch.start)
            if (offset < patch.start) {
                break
            }
            if (offset <= patch.end) {
                shift += (patch.start + patch.replacement.length) - offset
                break
            }
            shift += delta
        }
        return offset + shift
    }

    private fun lineStartIndex(text: String, cursor: Int): Int {
        val clamped = cursor.coerceIn(0, text.length)
        if (clamped == 0) return 0
        val prevNewline = text.lastIndexOf('\n', clamped - 1)
        return if (prevNewline < 0) 0 else prevNewline + 1
    }

    private fun lineEndIndex(text: String, cursor: Int): Int {
        val clamped = cursor.coerceIn(0, text.length)
        val nl = text.indexOf('\n', clamped)
        return if (nl < 0) text.length else nl
    }
}

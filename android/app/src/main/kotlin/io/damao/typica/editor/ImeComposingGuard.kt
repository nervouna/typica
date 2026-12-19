package io.damao.typica.editor

enum class ExternalSyncDecision {
    NO_OP,
    DEFER_PRESERVE_COMPOSITION,
    APPLY_TEXT_UPDATE,
    APPLY_PENDING_EDITS,
    APPLY_FULL_RESET,
}

data class EditorTextPatch(
    val start: Int,
    val end: Int,
    val replacement: String,
)

data class EditorPendingEdit(
    val token: Long,
    val detailSyncToken: Long,
    val patches: List<EditorTextPatch>,
    val expectedContent: String,
    val selectionStart: Int,
    val selectionEnd: Int,
)

object EditorPendingEditApplier {
    fun arePatchesValid(textLength: Int, patches: List<EditorTextPatch>): Boolean {
        if (patches.isEmpty()) {
            return false
        }
        var previousEnd = 0
        for (patch in patches) {
            if (patch.start < previousEnd || patch.end < patch.start || patch.end > textLength) {
                return false
            }
            previousEnd = patch.end
        }
        return true
    }

    fun applyPatchesToText(initialText: String, patches: List<EditorTextPatch>): String? {
        if (!arePatchesValid(initialText.length, patches)) {
            return null
        }
        val builder = StringBuilder(initialText)
        for (patch in patches.asReversed()) {
            builder.replace(patch.start, patch.end, patch.replacement)
        }
        return builder.toString()
    }

    fun applyPendingEditsToText(
        initialText: String,
        pendingEdits: List<EditorPendingEdit>,
        lastAppliedToken: Long,
        detailSyncToken: Long,
    ): String? {
        var current = initialText
        for (edit in pendingEdits) {
            if (edit.token <= lastAppliedToken || edit.detailSyncToken != detailSyncToken) {
                continue
            }
            val next = applyPatchesToText(current, edit.patches) ?: return null
            if (next != edit.expectedContent) {
                return null
            }
            current = next
        }
        return current
    }
}

data class ImeBufferSnapshot(
    val text: String,
    val selectionStart: Int,
    val selectionEnd: Int,
    val compositionStart: Int?,
    val compositionEnd: Int?,
)

class ImeComposingGuard {
    var compositionStart: Int? = null
        private set
    var compositionEnd: Int? = null
        private set
    var appliedSyncToken: Long = -1L
        private set

    val hasActiveComposition: Boolean
        get() {
            val start = compositionStart
            val end = compositionEnd
            return start != null && end != null && end > start
        }

    fun markDetailSyncToken(token: Long) {
        appliedSyncToken = token
    }

    fun updateObservedComposition(start: Int?, end: Int?, textLength: Int) {
        if (start != null && end != null && start >= 0 && end > start && end <= textLength) {
            compositionStart = start
            compositionEnd = end
        } else {
            compositionStart = null
            compositionEnd = null
        }
    }

    fun onSetComposingText(
        currentText: String,
        selectionStart: Int,
        selectionEnd: Int,
        text: CharSequence,
        newCursorPosition: Int,
    ): ImeBufferSnapshot {
        val len = currentText.length
        val replaceStart = (compositionStart ?: minOf(selectionStart, selectionEnd)).coerceIn(0, len)
        val replaceEnd = (compositionEnd ?: maxOf(selectionStart, selectionEnd)).coerceIn(replaceStart, len)
        val inserted = text.toString()
        val updatedText = buildString {
            append(currentText, 0, replaceStart)
            append(inserted)
            append(currentText, replaceEnd, len)
        }
        val nextCompStart = if (inserted.isEmpty()) null else replaceStart
        val nextCompEnd = if (inserted.isEmpty()) null else replaceStart + inserted.length
        compositionStart = nextCompStart
        compositionEnd = nextCompEnd

        val cursor = computeCursorAfterEdit(
            replaceStart = replaceStart,
            insertedLength = inserted.length,
            newCursorPosition = newCursorPosition,
            totalLength = updatedText.length,
        )
        return ImeBufferSnapshot(
            text = updatedText,
            selectionStart = cursor,
            selectionEnd = cursor,
            compositionStart = nextCompStart,
            compositionEnd = nextCompEnd,
        )
    }

    fun onCommitText(
        currentText: String,
        selectionStart: Int,
        selectionEnd: Int,
        text: CharSequence,
        newCursorPosition: Int,
    ): ImeBufferSnapshot {
        val len = currentText.length
        val replaceStart = (compositionStart ?: minOf(selectionStart, selectionEnd)).coerceIn(0, len)
        val replaceEnd = (compositionEnd ?: maxOf(selectionStart, selectionEnd)).coerceIn(replaceStart, len)
        val inserted = text.toString()
        val updatedText = buildString {
            append(currentText, 0, replaceStart)
            append(inserted)
            append(currentText, replaceEnd, len)
        }
        compositionStart = null
        compositionEnd = null

        val cursor = computeCursorAfterEdit(
            replaceStart = replaceStart,
            insertedLength = inserted.length,
            newCursorPosition = newCursorPosition,
            totalLength = updatedText.length,
        )
        return ImeBufferSnapshot(
            text = updatedText,
            selectionStart = cursor,
            selectionEnd = cursor,
            compositionStart = null,
            compositionEnd = null,
        )
    }

    fun onFinishComposingText() {
        compositionStart = null
        compositionEnd = null
    }

    fun evaluateExternalUpdate(
        editorText: String,
        incomingText: String,
        incomingSyncToken: Long,
        isFocused: Boolean,
        hasPendingEdits: Boolean = false,
    ): ExternalSyncDecision {
        if (incomingSyncToken != appliedSyncToken) {
            return ExternalSyncDecision.APPLY_FULL_RESET
        }
        if (hasPendingEdits) {
            return ExternalSyncDecision.APPLY_PENDING_EDITS
        }
        if (hasActiveComposition) {
            return ExternalSyncDecision.DEFER_PRESERVE_COMPOSITION
        }
        if (editorText == incomingText) {
            return ExternalSyncDecision.NO_OP
        }
        if (isFocused) {
            return ExternalSyncDecision.DEFER_PRESERVE_COMPOSITION
        }
        return ExternalSyncDecision.APPLY_TEXT_UPDATE
    }

    private fun computeCursorAfterEdit(
        replaceStart: Int,
        insertedLength: Int,
        newCursorPosition: Int,
        totalLength: Int,
    ): Int {
        val raw = if (newCursorPosition > 0) {
            replaceStart + insertedLength + newCursorPosition - 1
        } else {
            replaceStart + newCursorPosition
        }
        return raw.coerceIn(0, totalLength)
    }

    companion object {
        fun nonComposingRanges(
            spanStart: Int,
            spanEnd: Int,
            composingStart: Int?,
            composingEnd: Int?,
        ): List<IntRange> {
            if (spanEnd <= spanStart) {
                return emptyList()
            }
            if (composingStart == null || composingEnd == null || composingEnd <= composingStart) {
                return listOf(spanStart until spanEnd)
            }
            if (spanEnd <= composingStart || spanStart >= composingEnd) {
                return listOf(spanStart until spanEnd)
            }
            val result = mutableListOf<IntRange>()
            if (spanStart < composingStart) {
                result.add(spanStart until composingStart)
            }
            if (composingEnd < spanEnd) {
                result.add(composingEnd until spanEnd)
            }
            return result
        }
    }
}

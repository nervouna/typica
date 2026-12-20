package io.damao.typica.ui.editor

import android.content.Context
import android.graphics.Color as AndroidColor
import android.graphics.Typeface
import android.text.Editable
import android.text.InputType
import android.text.Selection
import android.text.Spannable
import android.text.Spanned
import android.text.TextWatcher
import android.text.style.BackgroundColorSpan
import android.text.style.ForegroundColorSpan
import android.text.style.RelativeSizeSpan
import android.text.style.StrikethroughSpan
import android.text.style.StyleSpan
import android.text.style.TypefaceSpan
import android.text.style.UnderlineSpan
import android.util.TypedValue
import android.view.Gravity
import android.view.KeyEvent
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputConnectionWrapper
import android.widget.EditText
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import io.damao.typica.editor.AndroidKeymapBridge
import io.damao.typica.editor.EditorFormattingCommands
import io.damao.typica.editor.EditorPendingEdit
import io.damao.typica.editor.EditorPendingEditApplier
import io.damao.typica.editor.EditorTextPatch
import io.damao.typica.editor.ExternalSyncDecision
import io.damao.typica.editor.HardwareKeyInput
import io.damao.typica.editor.ImeComposingGuard
import io.damao.typica.editor.KeymapInterceptResult
import io.damao.typica.editor.MarkdownDecorationMapper
import io.damao.typica.editor.MarkdownSpanRole
import io.damao.typica.editor.TextBufferCommandApplier
import io.damao.typica.editor.TextBufferState
import io.damao.typica.state.EditorDraftState
import io.damao.typica.state.EditorFindMatch
import io.damao.typica.state.EditorPresentationMode
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.ui.theme.LocalTypicaTypography
import io.damao.typica.ui.theme.TypicaColors
import io.damao.typica.ui.theme.parseHexColor
import uniffi.typica_ffi.FfiCommandInvocation
import uniffi.typica_ffi.FfiCommandTarget
import uniffi.typica_ffi.FfiKeymapMode
import uniffi.typica_ffi.FfiResolvedTheme
import uniffi.typica_ffi.FfiVimMode
import uniffi.typica_ffi.FfiVimMotion
import uniffi.typica_ffi.FfiVimOperator

internal object KeymapInvocationDispatcher {
    data class ApplyOutcome(
        val state: TextBufferState,
        val handled: Boolean,
        val patches: List<EditorTextPatch> = emptyList(),
    )

    private val basicBufferCommands = setOf(
        "emacs.move_line_start",
        "vim.move_line_start",
        "editor.move_line_start",
        "emacs.move_line_end",
        "vim.move_line_end",
        "editor.move_line_end",
        "emacs.move_next_line",
        "vim.move_down",
        "editor.move_down",
        "emacs.move_prev_line",
        "vim.move_up",
        "editor.move_up",
        "emacs.move_doc_start",
        "vim.move_doc_start",
        "editor.move_doc_start",
        "emacs.move_doc_end",
        "vim.move_doc_end",
        "editor.move_doc_end",
        "emacs.kill_line",
        "vim.delete_line",
    )

    private val repeatableExternalCommands = setOf(
        "vim.search_next",
        "vim.search_prev",
    )

    fun dispatch(
        initialState: TextBufferState,
        result: KeymapInterceptResult,
        onExecuteCommand: (String) -> Unit = {},
    ): TextBufferState {
        var current = initialState
        dispatchResult(
            readState = { current },
            result = result,
            applyState = { current = it },
            onExecuteCommand = onExecuteCommand,
        )
        return current
    }

    fun dispatchResult(
        readState: () -> TextBufferState,
        result: KeymapInterceptResult,
        applyState: (TextBufferState) -> Unit,
        onExecuteCommand: (String) -> Unit,
    ) {
        dispatchResultWithOutcome(
            readState = readState,
            result = result,
            applyOutcome = { outcome -> applyState(outcome.state) },
            onExecuteCommand = onExecuteCommand,
        )
    }

    fun dispatchResultWithOutcome(
        readState: () -> TextBufferState,
        result: KeymapInterceptResult,
        applyOutcome: (ApplyOutcome) -> Unit,
        onExecuteCommand: (String) -> Unit,
    ) {
        val invocations = if (result.invocations.isNotEmpty()) {
            result.invocations
        } else {
            result.commands.map { cmdId ->
                FfiCommandInvocation(
                    commandId = cmdId,
                    count = 1u,
                    register = null,
                    operator = null,
                    target = null,
                    charArg = null,
                    textArg = null,
                    argsJson = null,
                )
            }
        }
        for (inv in invocations) {
            val current = readState()
            val outcome = applyInvocation(current, inv)
            if (outcome.handled) {
                if (outcome.state != current || outcome.patches.isNotEmpty()) {
                    applyOutcome(outcome)
                }
            } else {
                val repeats = if (inv.commandId in repeatableExternalCommands) {
                    inv.count.toLong().coerceIn(1L, 10_000L).toInt()
                } else {
                    1
                }
                repeat(repeats) {
                    onExecuteCommand(inv.commandId)
                }
            }
        }
    }

    fun applyInvocation(state: TextBufferState, invocation: FfiCommandInvocation): ApplyOutcome {
        val count = invocation.count.toInt().coerceAtLeast(1)
        val cmdId = invocation.commandId

        if (cmdId in basicBufferCommands) {
            val next = repeatBufferTransform(state, count) { current ->
                TextBufferCommandApplier.apply(current, cmdId)
            }
            return ApplyOutcome(next, handled = true)
        }

        return when (cmdId) {
            "emacs.move_forward_char", "vim.move_right", "editor.move_right" -> {
                val cursor = state.cursor.coerceIn(0, state.text.length)
                ApplyOutcome(
                    state.collapseTo(advanceCodePoints(state.text, cursor, count, state.text.length)),
                    handled = true,
                )
            }
            "emacs.move_backward_char", "vim.move_left", "editor.move_left" -> {
                val cursor = state.cursor.coerceIn(0, state.text.length)
                ApplyOutcome(
                    state.collapseTo(retreatCodePoints(state.text, cursor, count, 0)),
                    handled = true,
                )
            }
            "vim.move_first_non_blank" ->
                ApplyOutcome(state.collapseTo(firstNonBlankOnLine(state.text, state.cursor)), handled = true)
            "vim.move_line_number" -> {
                val targetLine = ((invocation.target as? FfiCommandTarget.Motion)?.motion as? FfiVimMotion.LineNumber)
                    ?.line?.toInt() ?: count
                ApplyOutcome(state.collapseTo(moveToLineNumber(state.text, targetLine)), handled = true)
            }
            "vim.move_word_forward", "emacs.move_forward_word", "editor.move_word_forward" ->
                ApplyOutcome(
                    repeatBufferTransform(state, count) { it.collapseTo(moveWordForward(it.text, it.cursor)) },
                    handled = true,
                )
            "vim.move_word_backward", "emacs.move_backward_word", "editor.move_word_backward" ->
                ApplyOutcome(
                    repeatBufferTransform(state, count) { it.collapseTo(moveWordBackward(it.text, it.cursor)) },
                    handled = true,
                )
            "vim.move_word_end" ->
                ApplyOutcome(
                    repeatBufferTransform(state, count) { it.collapseTo(moveWordEnd(it.text, it.cursor)) },
                    handled = true,
                )
            "vim.delete_char" -> {
                val cursor = state.cursor.coerceIn(0, state.text.length)
                val lineEnd = lineEndIndex(state.text, cursor)
                val deleteEnd = advanceCodePoints(state.text, cursor, count, lineEnd)
                val updated = state.text.removeRange(cursor, deleteEnd)
                ApplyOutcome(
                    TextBufferState(updated, cursor.coerceIn(0, updated.length)),
                    handled = true,
                )
            }
            "emacs.delete_forward_char", "editor.delete_forward" -> {
                val cursor = state.cursor.coerceIn(0, state.text.length)
                val deleteEnd = advanceCodePoints(state.text, cursor, count, state.text.length)
                val updated = state.text.removeRange(cursor, deleteEnd)
                ApplyOutcome(
                    TextBufferState(updated, cursor.coerceIn(0, updated.length)),
                    handled = true,
                )
            }
            "vim.delete_char_backward", "editor.delete_backward" -> {
                val cursor = state.cursor.coerceIn(0, state.text.length)
                val floor = if (cmdId == "vim.delete_char_backward") lineStartIndex(state.text, cursor) else 0
                val deleteStart = retreatCodePoints(state.text, cursor, count, floor)
                val updated = state.text.removeRange(deleteStart, cursor)
                ApplyOutcome(
                    TextBufferState(updated, deleteStart.coerceIn(0, updated.length)),
                    handled = true,
                )
            }
            "vim.delete_to_line_end", "vim.change_to_line_end" -> {
                val cursor = state.cursor.coerceIn(0, state.text.length)
                val lineEnd = lineEndIndex(state.text, cursor)
                val updated = state.text.removeRange(cursor, lineEnd)
                ApplyOutcome(
                    TextBufferState(updated, cursor.coerceIn(0, updated.length)),
                    handled = true,
                )
            }
            "vim.delete_motion", "vim.change_motion" ->
                applyOperatorMotion(
                    state = state,
                    target = invocation.target,
                    count = count,
                    isChange = cmdId == "vim.change_motion" || invocation.operator == FfiVimOperator.CHANGE,
                )
            "vim.join_lines" -> {
                val joins = if (count <= 1) 1 else count - 1
                val next = repeatBufferTransform(state, joins) { joinNextLine(it) }
                ApplyOutcome(next, handled = true)
            }
            "vim.enter_insert_after" -> {
                val cursor = state.cursor.coerceIn(0, state.text.length)
                val lineEnd = lineEndIndex(state.text, cursor)
                ApplyOutcome(state.collapseTo(advanceCodePoints(state.text, cursor, 1, lineEnd)), handled = true)
            }
            "vim.enter_insert_line_start" ->
                ApplyOutcome(state.collapseTo(firstNonBlankOnLine(state.text, state.cursor)), handled = true)
            "vim.enter_insert_line_end" ->
                ApplyOutcome(state.collapseTo(lineEndIndex(state.text, state.cursor.coerceIn(0, state.text.length))), handled = true)
            "vim.open_line_below" -> {
                val cursor = state.cursor.coerceIn(0, state.text.length)
                val lineEnd = lineEndIndex(state.text, cursor)
                val updated = StringBuilder(state.text).insert(lineEnd, '\n').toString()
                ApplyOutcome(TextBufferState(updated, lineEnd + 1), handled = true)
            }
            "vim.open_line_above" -> {
                val cursor = state.cursor.coerceIn(0, state.text.length)
                val lineStart = lineStartIndex(state.text, cursor)
                val updated = StringBuilder(state.text).insert(lineStart, '\n').toString()
                ApplyOutcome(TextBufferState(updated, lineStart), handled = true)
            }
            "editor.toggle_bold",
            "editor.toggle_italic",
            "editor.toggle_code",
            "editor.insert_link",
            "editor.indent",
            "editor.outdent" -> {
                val transformed = EditorFormattingCommands.applyCommand(
                    commandId = cmdId,
                    text = state.text,
                    selectionStart = state.cursor,
                    selectionEnd = state.selectionEnd,
                    count = count,
                    argsJson = invocation.argsJson,
                )
                if (transformed != null) {
                    ApplyOutcome(
                        state = TextBufferState(
                            text = transformed.text,
                            cursor = transformed.selectionStart,
                            selectionEnd = transformed.selectionEnd,
                        ),
                        handled = true,
                        patches = transformed.patches,
                    )
                } else {
                    ApplyOutcome(state, handled = false)
                }
            }
            else -> ApplyOutcome(state, handled = false)
        }
    }

    private fun applyLinewiseRange(
        text: String,
        start: Int,
        end: Int,
        isChange: Boolean,
    ): ApplyOutcome {
        val safeStart = start.coerceIn(0, text.length)
        val safeEnd = end.coerceIn(safeStart, text.length)
        val deleted = text.substring(safeStart, safeEnd)
        val replacement = if (isChange && deleted.endsWith('\n')) "\n" else ""
        val updated = text.replaceRange(safeStart, safeEnd, replacement)
        return ApplyOutcome(
            TextBufferState(updated, safeStart.coerceIn(0, updated.length)),
            handled = true,
        )
    }

    private fun applyOperatorMotion(
        state: TextBufferState,
        target: FfiCommandTarget?,
        count: Int,
        isChange: Boolean,
    ): ApplyOutcome {
        val motion = (target as? FfiCommandTarget.Motion)?.motion ?: return ApplyOutcome(state, handled = false)
        val text = state.text
        val cursor = state.cursor.coerceIn(0, text.length)
        return when (motion) {
            FfiVimMotion.Down -> {
                val startLineStart = lineStartIndex(text, cursor)
                var endLineStart = startLineStart
                for (i in 0 until count) {
                    val lineEnd = lineEndIndex(text, endLineStart)
                    if (lineEnd >= text.length) break
                    endLineStart = lineEnd + 1
                }
                val endLineEnd = lineEndIndex(text, endLineStart)
                val rangeEnd = if (endLineEnd < text.length) endLineEnd + 1 else endLineEnd
                applyLinewiseRange(text, startLineStart, rangeEnd, isChange)
            }
            FfiVimMotion.Up -> {
                val currentLineStart = lineStartIndex(text, cursor)
                val currentLineEnd = lineEndIndex(text, currentLineStart)
                val rangeEnd = if (currentLineEnd < text.length) currentLineEnd + 1 else currentLineEnd
                var topLineStart = currentLineStart
                for (i in 0 until count) {
                    if (topLineStart == 0) break
                    topLineStart = lineStartIndex(text, topLineStart - 1)
                }
                applyLinewiseRange(text, topLineStart, rangeEnd, isChange)
            }
            FfiVimMotion.Left -> {
                val start = retreatCodePoints(text, cursor, count, lineStartIndex(text, cursor))
                val updated = text.removeRange(start, cursor)
                ApplyOutcome(TextBufferState(updated, start.coerceIn(0, updated.length)), handled = true)
            }
            FfiVimMotion.Right -> {
                val end = advanceCodePoints(text, cursor, count, lineEndIndex(text, cursor))
                val updated = text.removeRange(cursor, end)
                ApplyOutcome(TextBufferState(updated, cursor.coerceIn(0, updated.length)), handled = true)
            }
            FfiVimMotion.LineStart -> {
                val start = lineStartIndex(text, cursor)
                val updated = text.removeRange(start, cursor)
                ApplyOutcome(TextBufferState(updated, start.coerceIn(0, updated.length)), handled = true)
            }
            FfiVimMotion.FirstNonBlank -> {
                val targetPos = firstNonBlankOnLine(text, cursor)
                val start = minOf(cursor, targetPos)
                val end = maxOf(cursor, targetPos)
                val updated = text.removeRange(start, end)
                ApplyOutcome(TextBufferState(updated, start.coerceIn(0, updated.length)), handled = true)
            }
            FfiVimMotion.LineEnd -> {
                val end = lineEndIndex(text, cursor)
                val updated = text.removeRange(cursor, end)
                ApplyOutcome(TextBufferState(updated, cursor.coerceIn(0, updated.length)), handled = true)
            }
            FfiVimMotion.WordForward -> {
                val end = if (isChange) {
                    var targetEnd = cursor
                    for (i in 0 until count) {
                        val next = moveWordForward(text, targetEnd)
                        if (next == targetEnd) break
                        targetEnd = next
                    }
                    val startsOnNonWhitespace = cursor < text.length &&
                        text[cursor].let { ch -> ch != ' ' && ch != '\t' && ch != '\n' }
                    if (startsOnNonWhitespace) {
                        while (targetEnd > cursor) {
                            val ch = text[targetEnd - 1]
                            if (ch == ' ' || ch == '\t' || ch == '\n') {
                                targetEnd -= 1
                            } else {
                                break
                            }
                        }
                    }
                    targetEnd
                } else {
                    var mid = cursor
                    for (i in 0 until (count - 1)) {
                        val next = moveWordForward(text, mid)
                        if (next == mid) break
                        mid = next
                    }
                    val midLineEnd = lineEndIndex(text, mid)
                    var dest = moveWordForward(text, mid)
                    if (mid < midLineEnd && dest > midLineEnd) {
                        dest = midLineEnd
                    }
                    dest
                }
                val updated = text.removeRange(cursor, end.coerceIn(cursor, text.length))
                ApplyOutcome(TextBufferState(updated, cursor.coerceIn(0, updated.length)), handled = true)
            }
            FfiVimMotion.WordBackward -> {
                var pos = cursor
                for (i in 0 until count) {
                    val next = moveWordBackward(text, pos)
                    if (next == pos) break
                    pos = next
                }
                val updated = text.removeRange(pos.coerceIn(0, cursor), cursor)
                ApplyOutcome(TextBufferState(updated, pos.coerceIn(0, updated.length)), handled = true)
            }
            FfiVimMotion.WordEnd -> {
                var pos = cursor
                for (i in 0 until count) {
                    val next = moveWordEnd(text, pos)
                    if (next == pos) break
                    pos = next
                }
                val end = if (text.isEmpty() || pos >= text.length) {
                    text.length
                } else {
                    advanceCodePoints(text, pos, 1, text.length).coerceAtLeast(cursor)
                }
                val updated = text.removeRange(cursor, end)
                ApplyOutcome(TextBufferState(updated, cursor.coerceIn(0, updated.length)), handled = true)
            }
            else -> ApplyOutcome(state, handled = false)
        }
    }

    private inline fun repeatBufferTransform(
        initial: TextBufferState,
        count: Int,
        step: (TextBufferState) -> TextBufferState,
    ): TextBufferState {
        var current = initial
        for (i in 0 until count) {
            val next = step(current)
            if (next == current) break
            current = next
        }
        return current
    }

    private fun advanceCodePoints(text: String, start: Int, count: Int, ceiling: Int): Int {
        val bound = ceiling.coerceIn(0, text.length)
        var index = start.coerceIn(0, bound)
        for (i in 0 until count) {
            if (index >= bound) break
            val cp = Character.codePointAt(text, index)
            index = (index + Character.charCount(cp)).coerceAtMost(bound)
        }
        return index
    }

    private fun retreatCodePoints(text: String, start: Int, count: Int, floor: Int): Int {
        val bound = floor.coerceIn(0, text.length)
        var index = start.coerceIn(bound, text.length)
        for (i in 0 until count) {
            if (index <= bound) break
            val cp = Character.codePointBefore(text, index)
            index = (index - Character.charCount(cp)).coerceAtLeast(bound)
        }
        return index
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

    private fun firstNonBlankOnLine(text: String, cursor: Int): Int {
        val start = lineStartIndex(text, cursor)
        val end = lineEndIndex(text, cursor)
        var i = start
        while (i < end && (text[i] == ' ' || text[i] == '\t')) {
            i += 1
        }
        return i
    }

    private fun moveToLineNumber(text: String, oneBasedLine: Int): Int {
        if (text.isEmpty() || oneBasedLine <= 1) {
            return firstNonBlankOnLine(text, 0)
        }
        var currentLine = 1
        var index = 0
        while (index < text.length && currentLine < oneBasedLine) {
            val nl = text.indexOf('\n', index)
            if (nl < 0) {
                return firstNonBlankOnLine(text, text.length)
            }
            index = nl + 1
            currentLine += 1
        }
        return firstNonBlankOnLine(text, index)
    }

    private fun isWordCodePoint(cp: Int): Boolean = Character.isLetterOrDigit(cp) || cp == '_'.code

    private fun moveWordForward(text: String, cursor: Int): Int {
        val len = text.length
        var i = cursor.coerceIn(0, len)
        if (i >= len) return len
        val firstCp = Character.codePointAt(text, i)
        if (isWordCodePoint(firstCp)) {
            while (i < len) {
                val cp = Character.codePointAt(text, i)
                if (!isWordCodePoint(cp)) break
                i += Character.charCount(cp)
            }
        } else if (!Character.isWhitespace(firstCp)) {
            while (i < len) {
                val cp = Character.codePointAt(text, i)
                if (isWordCodePoint(cp) || Character.isWhitespace(cp)) break
                i += Character.charCount(cp)
            }
        }
        while (i < len) {
            val cp = Character.codePointAt(text, i)
            if (!Character.isWhitespace(cp)) break
            i += Character.charCount(cp)
        }
        return i
    }

    private fun moveWordBackward(text: String, cursor: Int): Int {
        var i = cursor.coerceIn(0, text.length)
        if (i <= 0) return 0
        var cp = Character.codePointBefore(text, i)
        i -= Character.charCount(cp)
        while (i > 0) {
            cp = Character.codePointAt(text, i)
            if (!Character.isWhitespace(cp)) break
            val prevCp = Character.codePointBefore(text, i)
            i -= Character.charCount(prevCp)
        }
        cp = Character.codePointAt(text, i)
        if (isWordCodePoint(cp)) {
            while (i > 0) {
                val prevCp = Character.codePointBefore(text, i)
                if (!isWordCodePoint(prevCp)) break
                i -= Character.charCount(prevCp)
            }
        } else if (!Character.isWhitespace(cp)) {
            while (i > 0) {
                val prevCp = Character.codePointBefore(text, i)
                if (isWordCodePoint(prevCp) || Character.isWhitespace(prevCp)) break
                i -= Character.charCount(prevCp)
            }
        }
        return i
    }

    private fun moveWordEnd(text: String, cursor: Int): Int {
        val len = text.length
        if (len == 0) return 0
        val lastCpStart = retreatCodePoints(text, len, 1, 0)
        var i = advanceCodePoints(text, cursor, 1, lastCpStart)
        while (i < lastCpStart) {
            val cp = Character.codePointAt(text, i)
            if (!Character.isWhitespace(cp)) break
            i += Character.charCount(cp)
        }
        val startCp = Character.codePointAt(text, i)
        if (isWordCodePoint(startCp)) {
            while (i < lastCpStart) {
                val nextIdx = i + Character.charCount(Character.codePointAt(text, i))
                if (nextIdx >= len) break
                val nextCp = Character.codePointAt(text, nextIdx)
                if (!isWordCodePoint(nextCp)) break
                i = nextIdx
            }
        } else if (!Character.isWhitespace(startCp)) {
            while (i < lastCpStart) {
                val nextIdx = i + Character.charCount(Character.codePointAt(text, i))
                if (nextIdx >= len) break
                val nextCp = Character.codePointAt(text, nextIdx)
                if (isWordCodePoint(nextCp) || Character.isWhitespace(nextCp)) break
                i = nextIdx
            }
        }
        return i
    }

    private fun joinNextLine(state: TextBufferState): TextBufferState {
        val text = state.text
        val cursor = state.cursor.coerceIn(0, text.length)
        val lineEnd = lineEndIndex(text, cursor)
        if (lineEnd >= text.length) return state
        var nextContentStart = lineEnd + 1
        while (nextContentStart < text.length && (text[nextContentStart] == ' ' || text[nextContentStart] == '\t')) {
            nextContentStart += 1
        }
        val needsSpace = lineEnd > lineStartIndex(text, cursor) &&
            nextContentStart < text.length &&
            text[nextContentStart] != '\n'
        val replacement = if (needsSpace) " " else ""
        val updated = text.replaceRange(lineEnd, nextContentStart, replacement)
        return TextBufferState(updated, lineEnd.coerceIn(0, updated.length))
    }
}

private class TypicaImeEditText(context: Context) : EditText(context) {
    val imeGuard = ImeComposingGuard()
    private val decorationMapper = MarkdownDecorationMapper()
    private val appliedMarkdownSpans = mutableListOf<Any>()

    var isApplyingExternalState = false
    var isReadOnlyMode = false
    var isMarkdownEnabled = true
    var activeTheme: FfiResolvedTheme? = null
    var activeColors: TypicaColors? = null
    var findMatches: List<EditorFindMatch> = emptyList()
    var activeFindMatchIndex: Int? = null
    private var appliedFindRevealToken: Long = 0L
    private var appliedPendingEditToken: Long = 0L

    private val editableKeyListener = keyListener

    var onDraftChange: ((String, Int, Int, Int?, Int?) -> Unit)? = null
    var onSelectionUpdate: ((Int, Int) -> Unit)? = null
    var onScrollUpdate: ((Int) -> Unit)? = null
    var onHardwareKey: ((HardwareKeyInput, Boolean) -> Boolean)? = null

    init {
        background = null
        gravity = Gravity.TOP or Gravity.START
        isSingleLine = false
        inputType = InputType.TYPE_CLASS_TEXT or
            InputType.TYPE_TEXT_FLAG_MULTI_LINE or
            InputType.TYPE_TEXT_FLAG_CAP_SENTENCES
        imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI
        setHorizontallyScrolling(false)
        setPadding(8, 8, 8, 32)

        addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}

            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {}

            override fun afterTextChanged(s: Editable?) {
                val editable = s ?: return
                val comp = readComposingRange(editable)
                imeGuard.updateObservedComposition(comp?.first, comp?.second, editable.length)
                if (!isApplyingExternalState) {
                    applyMarkdownDecorations(editable, comp)
                }
                if (!isApplyingExternalState && !isReadOnlyMode) {
                    val selStart = selectionStart.coerceIn(0, editable.length)
                    val selEnd = selectionEnd.coerceIn(0, editable.length)
                    onDraftChange?.invoke(
                        editable.toString(),
                        selStart,
                        selEnd,
                        comp?.first,
                        comp?.second,
                    )
                }
            }
        })
    }

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection? {
        if (isReadOnlyMode) {
            return null
        }
        val base = super.onCreateInputConnection(outAttrs) ?: return null
        return object : InputConnectionWrapper(base, true) {
            override fun setComposingText(text: CharSequence?, newCursorPosition: Int): Boolean {
                val ok = super.setComposingText(text, newCursorPosition)
                syncObservedComposition()
                return ok
            }

            override fun setComposingRegion(start: Int, end: Int): Boolean {
                val ok = super.setComposingRegion(start, end)
                syncObservedComposition()
                return ok
            }

            override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
                val ok = super.commitText(text, newCursorPosition)
                syncObservedComposition()
                return ok
            }

            override fun finishComposingText(): Boolean {
                val ok = super.finishComposingText()
                imeGuard.onFinishComposingText()
                syncObservedComposition()
                return ok
            }

            override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
                val ok = super.deleteSurroundingText(beforeLength, afterLength)
                syncObservedComposition()
                return ok
            }
        }
    }

    override fun onSelectionChanged(selStart: Int, selEnd: Int) {
        super.onSelectionChanged(selStart, selEnd)
        val editable = text ?: return
        val comp = readComposingRange(editable)
        imeGuard.updateObservedComposition(comp?.first, comp?.second, editable.length)
        if (!isApplyingExternalState) {
            applyMarkdownDecorations(editable, comp)
            onSelectionUpdate?.invoke(
                selStart.coerceIn(0, editable.length),
                selEnd.coerceIn(0, editable.length),
            )
        }
    }

    override fun onScrollChanged(horiz: Int, vert: Int, oldHoriz: Int, oldVert: Int) {
        super.onScrollChanged(horiz, vert, oldHoriz, oldVert)
        if (!isApplyingExternalState) {
            onScrollUpdate?.invoke(vert.coerceAtLeast(0))
        }
    }

    override fun dispatchKeyEventPreIme(event: KeyEvent): Boolean {
        if (isReadOnlyMode) {
            return super.dispatchKeyEventPreIme(event)
        }
        val editable = text
        val comp = editable?.let { readComposingRange(it) }
        val hasComp = comp != null || imeGuard.hasActiveComposition
        val mapped = HardwareKeyInput.fromAndroidKeyEvent(event)
        if (mapped != null && onHardwareKey?.invoke(mapped, hasComp) == true) {
            return true
        }
        return super.dispatchKeyEventPreIme(event)
    }

    fun applyExternalDraft(
        draft: EditorDraftState,
        markdownEnabled: Boolean,
        theme: FfiResolvedTheme?,
        colors: TypicaColors,
        incomingFindMatches: List<EditorFindMatch> = emptyList(),
        incomingActiveFindMatchIndex: Int? = null,
        incomingFindRevealToken: Long = 0L,
    ) {
        val findChanged = findMatches != incomingFindMatches ||
            activeFindMatchIndex != incomingActiveFindMatchIndex
        val styleChanged = isMarkdownEnabled != markdownEnabled ||
            activeTheme?.id != theme?.id ||
            activeColors != colors ||
            findChanged
        isMarkdownEnabled = markdownEnabled
        activeTheme = theme
        activeColors = colors
        findMatches = incomingFindMatches
        activeFindMatchIndex = incomingActiveFindMatchIndex
        isReadOnlyMode = draft.isReadOnly
        if (draft.isReadOnly) {
            keyListener = null
            isCursorVisible = false
            showSoftInputOnFocus = false
            isFocusable = false
            isFocusableInTouchMode = false
        } else {
            if (keyListener !== editableKeyListener) {
                keyListener = editableKeyListener
            }
            isCursorVisible = true
            showSoftInputOnFocus = true
            isFocusable = true
            isFocusableInTouchMode = true
        }

        val baseSizeSp = (theme?.typography?.fontSize ?: 15.0).toFloat().coerceIn(12f, 24f)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, baseSizeSp)
        setTextColor(colors.fgPrimary.toArgb())
        setHintTextColor(colors.fgMuted.toArgb())

        val editable = text
        val currentText = editable?.toString().orEmpty()
        val unappliedEdits = draft.pendingEdits.filter {
            it.token > appliedPendingEditToken && it.detailSyncToken == draft.detailSyncToken
        }
        val decision = imeGuard.evaluateExternalUpdate(
            editorText = currentText,
            incomingText = draft.content,
            incomingSyncToken = draft.detailSyncToken,
            isFocused = isFocused,
            hasPendingEdits = unappliedEdits.isNotEmpty(),
        )

        when (decision) {
            ExternalSyncDecision.DEFER_PRESERVE_COMPOSITION -> {
                if (styleChanged && editable != null) {
                    applyMarkdownDecorations(editable, readComposingRange(editable))
                }
            }
            ExternalSyncDecision.NO_OP -> {
                if (incomingFindRevealToken != appliedFindRevealToken) {
                    appliedFindRevealToken = incomingFindRevealToken
                    if (!imeGuard.hasActiveComposition && editable != null) {
                        val len = editable.length
                        val selStart = draft.selectionStart.coerceIn(0, len)
                        val selEnd = draft.selectionEnd.coerceIn(selStart, len)
                        isApplyingExternalState = true
                        try {
                            Selection.setSelection(editable, selStart, selEnd)
                            if (layout != null) {
                                bringPointIntoView(selStart)
                            }
                        } finally {
                            isApplyingExternalState = false
                        }
                    }
                }
                if (styleChanged && editable != null) {
                    applyMarkdownDecorations(editable, readComposingRange(editable))
                }
            }
            ExternalSyncDecision.APPLY_PENDING_EDITS -> {
                appliedFindRevealToken = incomingFindRevealToken
                appliedPendingEditToken = unappliedEdits.lastOrNull()?.token ?: appliedPendingEditToken
                isApplyingExternalState = true
                try {
                    if (editable == null) {
                        setText(draft.content)
                    } else {
                        if (readComposingRange(editable) != null || imeGuard.hasActiveComposition) {
                            clearComposingText()
                            imeGuard.onFinishComposingText()
                        }
                        applyPendingEditsToEditable(editable, unappliedEdits, draft.content)
                    }
                    val activeEditable = text
                    val len = activeEditable?.length ?: 0
                    val selStart = draft.selectionStart.coerceIn(0, len)
                    val selEnd = draft.selectionEnd.coerceIn(selStart, len)
                    if (activeEditable != null) {
                        Selection.setSelection(activeEditable, selStart, selEnd)
                        if (layout != null) {
                            bringPointIntoView(selStart)
                        }
                        applyMarkdownDecorations(activeEditable, readComposingRange(activeEditable))
                    }
                } finally {
                    isApplyingExternalState = false
                }
            }
            ExternalSyncDecision.APPLY_TEXT_UPDATE -> {
                appliedFindRevealToken = incomingFindRevealToken
                appliedPendingEditToken = draft.pendingEdits.lastOrNull()?.token ?: appliedPendingEditToken
                isApplyingExternalState = true
                try {
                    if (editable == null) {
                        setText(draft.content)
                    } else {
                        editable.replace(0, editable.length, draft.content)
                    }
                    val activeEditable = text
                    val len = activeEditable?.length ?: 0
                    val selStart = draft.selectionStart.coerceIn(0, len)
                    val selEnd = draft.selectionEnd.coerceIn(selStart, len)
                    if (activeEditable != null) {
                        Selection.setSelection(activeEditable, selStart, selEnd)
                        if (layout != null) {
                            bringPointIntoView(selStart)
                        }
                        applyMarkdownDecorations(activeEditable, readComposingRange(activeEditable))
                    }
                } finally {
                    isApplyingExternalState = false
                }
            }
            ExternalSyncDecision.APPLY_FULL_RESET -> {
                appliedFindRevealToken = incomingFindRevealToken
                appliedPendingEditToken = draft.pendingEdits.lastOrNull()?.token ?: 0L
                isApplyingExternalState = true
                try {
                    clearComposingText()
                    imeGuard.onFinishComposingText()
                    imeGuard.markDetailSyncToken(draft.detailSyncToken)
                    setText(draft.content)
                    val len = text?.length ?: 0
                    val selStart = draft.selectionStart.coerceIn(0, len)
                    val selEnd = draft.selectionEnd.coerceIn(selStart, len)
                    Selection.setSelection(text, selStart, selEnd)
                    scrollTo(0, draft.scrollOffsetPx.coerceAtLeast(0))
                    text?.let { applyMarkdownDecorations(it, readComposingRange(it)) }
                } finally {
                    isApplyingExternalState = false
                }
            }
        }
    }

    private fun applyPendingEditsToEditable(
        editable: Editable,
        edits: List<EditorPendingEdit>,
        expectedFinalContent: String,
    ) {
        var allAppliedCleanly = true
        for (edit in edits) {
            if (!applyPatchesToEditablePreservingUndo(editable, edit.patches)) {
                allAppliedCleanly = false
                break
            }
        }
        if (!allAppliedCleanly || editable.toString() != expectedFinalContent) {
            applyMinimalDiffToEditable(editable, expectedFinalContent)
        }
    }

    private fun applyPatchesToEditablePreservingUndo(
        editable: Editable,
        patches: List<EditorTextPatch>,
    ): Boolean {
        if (!EditorPendingEditApplier.arePatchesValid(editable.length, patches)) {
            return false
        }
        if (patches.size > 1) {
            beginBatchEdit()
            try {
                for (patch in patches.asReversed()) {
                    editable.replace(patch.start, patch.end, patch.replacement)
                }
            } finally {
                endBatchEdit()
            }
        } else {
            for (patch in patches.asReversed()) {
                editable.replace(patch.start, patch.end, patch.replacement)
            }
        }
        return true
    }

    private fun applyMinimalDiffToEditable(
        editable: Editable,
        expectedText: String,
    ) {
        val current = editable.toString()
        if (current == expectedText) {
            return
        }
        var prefix = 0
        val minLen = minOf(current.length, expectedText.length)
        while (prefix < minLen && current[prefix] == expectedText[prefix]) {
            prefix += 1
        }
        var suffix = 0
        while (suffix < minLen - prefix &&
            current[current.length - 1 - suffix] == expectedText[expectedText.length - 1 - suffix]
        ) {
            suffix += 1
        }
        editable.replace(
            prefix,
            current.length - suffix,
            expectedText.substring(prefix, expectedText.length - suffix),
        )
    }

    fun applyBufferEdit(
        nextState: TextBufferState,
        patches: List<EditorTextPatch> = emptyList(),
    ) {
        if (isReadOnlyMode) {
            return
        }
        val editable = text ?: return
        isApplyingExternalState = true
        try {
            if (patches.isNotEmpty()) {
                val applied = applyPatchesToEditablePreservingUndo(editable, patches)
                if (!applied || editable.toString() != nextState.text) {
                    applyMinimalDiffToEditable(editable, nextState.text)
                }
            } else {
                applyMinimalDiffToEditable(editable, nextState.text)
            }
            val selStart = minOf(nextState.cursor, nextState.selectionEnd).coerceIn(0, editable.length)
            val selEnd = maxOf(nextState.cursor, nextState.selectionEnd).coerceIn(selStart, editable.length)
            Selection.setSelection(editable, selStart, selEnd)
            val comp = readComposingRange(editable)
            applyMarkdownDecorations(editable, comp)
            onDraftChange?.invoke(editable.toString(), selStart, selEnd, comp?.first, comp?.second)
        } finally {
            isApplyingExternalState = false
        }
    }

    private fun syncObservedComposition() {
        val editable = text ?: return
        val comp = readComposingRange(editable)
        imeGuard.updateObservedComposition(comp?.first, comp?.second, editable.length)
    }

    private fun readComposingRange(editable: Editable): Pair<Int, Int>? {
        val start = BaseInputConnection.getComposingSpanStart(editable)
        val end = BaseInputConnection.getComposingSpanEnd(editable)
        if (start >= 0 && end > start && end <= editable.length) {
            return start to end
        }
        return null
    }

    private fun applyMarkdownDecorations(editable: Editable, composing: Pair<Int, Int>?) {
        for (span in appliedMarkdownSpans) {
            editable.removeSpan(span)
        }
        appliedMarkdownSpans.clear()

        if (editable.isEmpty()) {
            return
        }
        val colors = activeColors ?: return
        if (isMarkdownEnabled) {
            val theme = activeTheme
            val source = editable.toString()
            val selStart = selectionStart.coerceIn(0, source.length)
            val selEnd = selectionEnd.coerceIn(selStart, source.length)
            val plan = decorationMapper.buildPlan(source, theme, selStart, selEnd)
            val mutedSyntaxArgb = colors.fgMuted.copy(alpha = 0.35f).toArgb()
            val revealedSyntaxArgb = colors.fgSecondary.toArgb()

            for (run in plan.runs) {
                val contentTarget = run.contentRange ?: (run.start until run.end)
                val contentRanges = ImeComposingGuard.nonComposingRanges(
                    spanStart = contentTarget.first,
                    spanEnd = if (contentTarget.isEmpty()) contentTarget.first else contentTarget.last + 1,
                    composingStart = composing?.first,
                    composingEnd = composing?.second,
                )
                for (range in contentRanges) {
                    if (range.isEmpty()) continue
                    val start = range.first
                    val end = range.last + 1
                    run.foregroundHex?.let { hex ->
                        val argb = parseHexColor(hex, colors.fgPrimary).toArgb()
                        attachSpan(editable, ForegroundColorSpan(argb), start, end)
                    }
                    run.backgroundHex?.let { hex ->
                        val argb = parseHexColor(hex, colors.bgSecondary).toArgb()
                        if (AndroidColor.alpha(argb) > 0) {
                            attachSpan(editable, BackgroundColorSpan(argb), start, end)
                        }
                    }
                    if (run.isBold && run.isItalic) {
                        attachSpan(editable, StyleSpan(Typeface.BOLD_ITALIC), start, end)
                    } else if (run.isBold) {
                        attachSpan(editable, StyleSpan(Typeface.BOLD), start, end)
                    } else if (run.isItalic) {
                        attachSpan(editable, StyleSpan(Typeface.ITALIC), start, end)
                    }
                    if (run.isStrikethrough) {
                        attachSpan(editable, StrikethroughSpan(), start, end)
                    }
                    if (run.isUnderline) {
                        attachSpan(editable, UnderlineSpan(), start, end)
                    }
                    if (run.isMonospace) {
                        attachSpan(editable, TypefaceSpan("monospace"), start, end)
                    }
                    if (run.headingScale > 1.01f) {
                        attachSpan(editable, RelativeSizeSpan(run.headingScale), start, end)
                    }
                }

                for (syntax in run.syntaxRanges) {
                    if (syntax.isEmpty()) continue
                    val safeRanges = ImeComposingGuard.nonComposingRanges(
                        spanStart = syntax.first,
                        spanEnd = syntax.last + 1,
                        composingStart = composing?.first,
                        composingEnd = composing?.second,
                    )
                    for (safe in safeRanges) {
                        if (safe.isEmpty()) continue
                        val start = safe.first
                        val end = safe.last + 1
                        val color = if (run.isOnActiveLine) revealedSyntaxArgb else mutedSyntaxArgb
                        attachSpan(editable, ForegroundColorSpan(color), start, end)
                        if (!run.isOnActiveLine && run.role is MarkdownSpanRole.Heading) {
                            attachSpan(editable, RelativeSizeSpan(0.75f), start, end)
                        }
                    }
                }
            }
        }
        applyFindMatchSpans(editable, composing, colors)
    }

    private fun applyFindMatchSpans(
        editable: Editable,
        composing: Pair<Int, Int>?,
        colors: TypicaColors,
    ) {
        if (findMatches.isEmpty()) {
            return
        }
        val inactiveHighlight = colors.accent.copy(alpha = 0.18f).toArgb()
        val activeHighlight = colors.accent.copy(alpha = 0.38f).toArgb()
        findMatches.forEachIndexed { index, match ->
            val clampedStart = match.start.coerceIn(0, editable.length)
            val clampedEnd = match.end.coerceIn(clampedStart, editable.length)
            if (clampedEnd <= clampedStart) {
                return@forEachIndexed
            }
            val safeRanges = ImeComposingGuard.nonComposingRanges(
                spanStart = clampedStart,
                spanEnd = clampedEnd,
                composingStart = composing?.first,
                composingEnd = composing?.second,
            )
            val color = if (index == activeFindMatchIndex) activeHighlight else inactiveHighlight
            for (range in safeRanges) {
                if (!range.isEmpty()) {
                    attachSpan(editable, BackgroundColorSpan(color), range.first, range.last + 1)
                }
            }
        }
    }

    private fun attachSpan(spannable: Spannable, span: Any, start: Int, end: Int) {
        if (start in 0 until end && end <= spannable.length) {
            spannable.setSpan(span, start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            appliedMarkdownSpans.add(span)
        }
    }
}

@Composable
fun TypicaMarkdownImeEditor(
    draft: EditorDraftState,
    isMarkdown: Boolean,
    keymapMode: FfiKeymapMode,
    theme: FfiResolvedTheme?,
    onKeymapModeChange: (FfiKeymapMode) -> Unit,
    onContentChange: (String, Int, Int, Int?, Int?) -> Unit,
    onSelectionChange: (Int, Int) -> Unit,
    onScrollChanged: (Int) -> Unit,
    onFocusChanged: (Boolean) -> Unit,
    onExecuteCommand: (String) -> Unit,
    modifier: Modifier = Modifier,
    keymapOverridesJson: String? = null,
    keymapOverridesLocallyApproved: Boolean = false,
    presentationMode: EditorPresentationMode = EditorPresentationMode.LIVE_PREVIEW,
    onPresentationModeChange: (EditorPresentationMode) -> Unit = {},
    findMatches: List<EditorFindMatch> = emptyList(),
    activeFindMatchIndex: Int? = null,
    findRevealToken: Long = 0L,
    editorFocusRequestToken: Long = 0L,
) {
    val colors = LocalTypicaColors.current
    val typography = LocalTypicaTypography.current
    val previewMapper = remember { MarkdownDecorationMapper() }
    val keymapBridge = remember {
        AndroidKeymapBridge(initialMode = keymapMode).apply {
            runCatching {
                applyRemoteOverridesJson(
                    AndroidKeymapBridge.normalizeOverridesJson(keymapOverridesJson),
                    locallyApproved = keymapOverridesLocallyApproved,
                )
            }
        }
    }
    var vimModeBadge by remember { mutableStateOf(keymapBridge.vimMode) }
    var pendingHint by remember { mutableStateOf<String?>(null) }
    var commandBuffer by remember { mutableStateOf("") }
    var editTextRef by remember { mutableStateOf<TypicaImeEditText?>(null) }

    DisposableEffect(keymapBridge) {
        onDispose {
            keymapBridge.close()
        }
    }

    LaunchedEffect(editorFocusRequestToken, draft.itemId, draft.isReadOnly, draft.isLocked) {
        if (editorFocusRequestToken > 0L && !draft.isReadOnly && !draft.isLocked) {
            editTextRef?.requestFocus()
        }
    }

    val normalizedIncomingOverrides = AndroidKeymapBridge.normalizeOverridesJson(keymapOverridesJson)
    if (keymapBridge.keymapMode != keymapMode ||
        keymapBridge.overridesJson != normalizedIncomingOverrides ||
        keymapBridge.overridesAreLocallyApproved != keymapOverridesLocallyApproved
    ) {
        runCatching {
            keymapBridge.applyConfig(
                keymapMode,
                normalizedIncomingOverrides,
                locallyApproved = keymapOverridesLocallyApproved,
            )
        }
        vimModeBadge = keymapBridge.vimMode
        pendingHint = keymapBridge.pendingHint
        commandBuffer = keymapBridge.commandBuffer
    }

    Column(
        modifier = modifier.fillMaxSize(),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            listOf(
                FfiKeymapMode.DEFAULT to "Default",
                FfiKeymapMode.VIM to "Vim",
                FfiKeymapMode.EMACS to "Emacs",
            ).forEach { (mode, label) ->
                FilterChip(
                    selected = keymapMode == mode,
                    onClick = { onKeymapModeChange(mode) },
                    enabled = !draft.isReadOnly,
                    label = { Text(label) },
                )
            }

            if (keymapMode == FfiKeymapMode.VIM) {
                val badgeLabel = when (vimModeBadge) {
                    FfiVimMode.NORMAL -> "NORMAL"
                    FfiVimMode.INSERT -> "INSERT"
                    FfiVimMode.VISUAL -> "VISUAL"
                    FfiVimMode.VISUAL_LINE -> "V-LINE"
                    FfiVimMode.COMMAND -> "CMD"
                }
                Surface(
                    color = colors.bgSelection,
                    shape = RoundedCornerShape(6.dp),
                ) {
                    Text(
                        text = if (commandBuffer.isNotEmpty()) "$badgeLabel $commandBuffer" else badgeLabel,
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.accent,
                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
                    )
                }
            }

            pendingHint?.let { hint ->
                Surface(
                    color = colors.bgSecondary,
                    shape = RoundedCornerShape(6.dp),
                ) {
                    Text(
                        text = hint,
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.fgSecondary,
                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
                    )
                }
            }

            if (isMarkdown) {
                EditorPresentationMode.entries.forEach { mode ->
                    FilterChip(
                        selected = presentationMode == mode,
                        onClick = { onPresentationModeChange(mode) },
                        label = { Text(mode.label) },
                    )
                }
            }

            if (draft.compositionStart != null && draft.compositionEnd != null) {
                Surface(
                    color = colors.bgSecondary,
                    shape = RoundedCornerShape(6.dp),
                ) {
                    Text(
                        text = "IME",
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.fgMuted,
                        modifier = Modifier.padding(horizontal = 6.dp, vertical = 4.dp),
                    )
                }
            }
        }

        val effectiveMarkdownLivePreview = isMarkdown && presentationMode == EditorPresentationMode.LIVE_PREVIEW
        val showSplitPreview = presentationMode == EditorPresentationMode.SPLIT
        val editorViewContent: @Composable (Modifier) -> Unit = { editorModifier ->
            AndroidView(
                modifier = editorModifier
                    .background(colors.bgSecondary, RoundedCornerShape(10.dp))
                    .padding(8.dp),
                factory = { ctx ->
                    TypicaImeEditText(ctx).apply {
                        hint = if (isMarkdown) "Write Markdown..." else "Write text..."
                        setOnFocusChangeListener { _, hasFocus ->
                            onFocusChanged(hasFocus)
                        }
                        editTextRef = this
                    }
                },
                update = { view ->
                    editTextRef = view
                    view.hint = if (isMarkdown) "Write Markdown..." else "Write text..."
                    view.onDraftChange = if (draft.isReadOnly) null else onContentChange
                    view.onSelectionUpdate = onSelectionChange
                    view.onScrollUpdate = onScrollChanged
                    view.onHardwareKey = if (draft.isReadOnly) {
                        null
                    } else {
                        { keyInput, hasActiveComp ->
                            val result = keymapBridge.processKey(keyInput, hasActiveComp)
                            vimModeBadge = result.vimMode
                            pendingHint = result.pendingHint
                            commandBuffer = result.commandBuffer
                            KeymapInvocationDispatcher.dispatchResultWithOutcome(
                                readState = {
                                    val selA = view.selectionStart.coerceAtLeast(0)
                                    val selB = view.selectionEnd.coerceAtLeast(0)
                                    TextBufferState(
                                        text = view.text?.toString().orEmpty(),
                                        cursor = minOf(selA, selB),
                                        selectionEnd = maxOf(selA, selB),
                                    )
                                },
                                result = result,
                                applyOutcome = { outcome ->
                                    view.applyBufferEdit(outcome.state, outcome.patches)
                                },
                                onExecuteCommand = onExecuteCommand,
                            )
                            result.consumed
                        }
                    }
                    view.applyExternalDraft(
                        draft = draft,
                        markdownEnabled = effectiveMarkdownLivePreview,
                        theme = theme,
                        colors = colors,
                        incomingFindMatches = findMatches,
                        incomingActiveFindMatchIndex = activeFindMatchIndex,
                        incomingFindRevealToken = findRevealToken,
                    )
                },
            )
        }

        if (showSplitPreview) {
            val previewAnnotated = remember(
                draft.content,
                draft.selectionStart,
                draft.selectionEnd,
                isMarkdown,
                theme,
                colors,
            ) {
                if (isMarkdown) {
                    previewMapper.toAnnotatedString(
                        source = draft.content,
                        colors = colors,
                        theme = theme,
                        selectionStart = draft.selectionStart,
                        selectionEnd = draft.selectionEnd,
                    )
                } else {
                    null
                }
            }
            BoxWithConstraints(
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f),
            ) {
                val sideBySide = maxWidth >= 560.dp
                val previewBox: @Composable (Modifier) -> Unit = { previewModifier ->
                    Box(
                        modifier = previewModifier
                            .background(colors.bgSecondary, RoundedCornerShape(10.dp))
                            .verticalScroll(rememberScrollState())
                            .padding(12.dp),
                    ) {
                        SelectionContainer {
                            val textStyle = TextStyle(
                                fontFamily = if (isMarkdown) typography.proseFontFamily else typography.monoFontFamily,
                                fontSize = typography.fontSizeSp.sp,
                                lineHeight = (typography.fontSizeSp * typography.lineHeightMultiple).sp,
                                letterSpacing = typography.letterSpacingSp.sp,
                                color = colors.fgPrimary,
                            )
                            if (previewAnnotated != null) {
                                Text(text = previewAnnotated, style = textStyle)
                            } else {
                                Text(text = draft.content, style = textStyle)
                            }
                        }
                    }
                }
                if (sideBySide) {
                    Row(
                        modifier = Modifier.fillMaxSize(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        editorViewContent(
                            Modifier
                                .weight(1f)
                                .fillMaxHeight(),
                        )
                        VerticalDivider(color = colors.border)
                        previewBox(
                            Modifier
                                .weight(1f)
                                .fillMaxHeight(),
                        )
                    }
                } else {
                    Column(
                        modifier = Modifier.fillMaxSize(),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        editorViewContent(
                            Modifier
                                .weight(1f)
                                .fillMaxWidth(),
                        )
                        HorizontalDivider(color = colors.border)
                        previewBox(
                            Modifier
                                .weight(1f)
                                .fillMaxWidth(),
                        )
                    }
                }
            }
        } else {
            editorViewContent(
                Modifier
                    .fillMaxWidth()
                    .weight(1f),
            )
        }
    }
}

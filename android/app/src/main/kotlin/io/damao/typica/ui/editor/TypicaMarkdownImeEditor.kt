package io.damao.typica.ui.editor

import android.content.ClipData
import android.content.ClipboardManager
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
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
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
import uniffi.typica_ffi.FfiTextObjectKind
import uniffi.typica_ffi.FfiTextObjectScope
import uniffi.typica_ffi.FfiVimMode
import uniffi.typica_ffi.FfiVimMotion
import uniffi.typica_ffi.FfiVimOperator
import uniffi.typica_ffi.FfiVimTextObject

internal interface EditorCommandHost {
    fun copyToClipboard(text: String)
    fun pasteFromClipboard(): String?
    fun scrollPage(direction: Int)
    fun pageLineStep(): Int = 16
    fun recenterCursor() {}
}

internal class InMemoryEditorCommandHost : EditorCommandHost {
    var clipboardText: String? = null
    val scrollEvents: MutableList<Int> = mutableListOf()
    var recenterCount: Int = 0
    var pageLines: Int = 16

    override fun copyToClipboard(text: String) {
        clipboardText = text
    }

    override fun pasteFromClipboard(): String? = clipboardText

    override fun scrollPage(direction: Int) {
        scrollEvents.add(direction)
    }

    override fun pageLineStep(): Int = pageLines

    override fun recenterCursor() {
        recenterCount += 1
    }
}

private class AndroidEditorCommandHost(
    private val context: Context,
    private val viewProvider: () -> TypicaImeEditText?,
) : EditorCommandHost {
    private var fallbackClipboard: String? = null

    override fun copyToClipboard(text: String) {
        fallbackClipboard = text
        val clipboard = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        clipboard?.setPrimaryClip(ClipData.newPlainText("Typica", text))
    }

    override fun pasteFromClipboard(): String? {
        val clipboard = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        val clip = clipboard?.primaryClip
        val text = if (clip != null && clip.itemCount > 0) {
            clip.getItemAt(0)?.coerceToText(context)?.toString()
        } else {
            null
        }
        return text ?: fallbackClipboard
    }

    override fun scrollPage(direction: Int) {
        val view = viewProvider() ?: return
        val viewportHeight = (view.height - view.paddingTop - view.paddingBottom)
            .coerceAtLeast(view.lineHeight.coerceAtLeast(1))
        val layoutHeight = view.layout?.height ?: 0
        val maxScrollY = (layoutHeight - viewportHeight).coerceAtLeast(0)
        val nextScrollY = (view.scrollY + direction * viewportHeight).coerceIn(0, maxScrollY)
        view.scrollTo(view.scrollX, nextScrollY)
    }

    override fun pageLineStep(): Int {
        val view = viewProvider() ?: return 16
        val lineHeight = view.lineHeight
        if (lineHeight <= 0 || view.height <= 0) {
            return 16
        }
        val viewportHeight = (view.height - view.paddingTop - view.paddingBottom).coerceAtLeast(lineHeight)
        return (viewportHeight / lineHeight).coerceAtLeast(1)
    }

    override fun recenterCursor() {
        val view = viewProvider() ?: return
        val layout = view.layout ?: return
        val viewportHeight = (view.height - view.paddingTop - view.paddingBottom)
            .coerceAtLeast(view.lineHeight.coerceAtLeast(1))
        val maxScrollY = (layout.height - viewportHeight).coerceAtLeast(0)
        val offset = view.selectionStart.coerceIn(0, view.text?.length ?: 0)
        val line = layout.getLineForOffset(offset)
        val lineCenterY = (layout.getLineTop(line) + layout.getLineBottom(line)) / 2
        val nextScrollY = (lineCenterY - viewportHeight / 2).coerceIn(0, maxScrollY)
        view.scrollTo(view.scrollX, nextScrollY)
    }
}

internal class KeymapInvocationSession(
    private val host: EditorCommandHost = InMemoryEditorCommandHost(),
) {
    private data class RegisterEntry(
        val text: String,
        val linewise: Boolean,
    )

    private data class FindCharMemory(
        val ch: String,
        val forward: Boolean,
        val till: Boolean,
    )

    private enum class VisualRepeatMode {
        CHARWISE,
        LINEWISE,
    }

    private data class VisualRepeatSelection(
        val mode: VisualRepeatMode,
        val spanCount: Int,
        val crossesLines: Boolean = false,
    )

    private data class InsertRecordingSession(
        val entryInvocation: FfiCommandInvocation,
        val isMutatingEntry: Boolean,
        val startBuffer: String,
        val startCursor: Int,
        var didRecordUndo: Boolean,
        val visualSelection: VisualRepeatSelection? = null,
    )

    private data class RepeatableEdit(
        val invocation: FfiCommandInvocation,
        val deletedBeforeInsert: Int,
        val deletedAfterInsert: Int,
        val insertedText: String?,
        val visualSelection: VisualRepeatSelection? = null,
    )

    private data class EmacsYankState(
        val start: Int,
        val length: Int,
        val text: String,
    )

    private val registers = mutableMapOf<String, RegisterEntry>()
    private val undoStack = ArrayDeque<TextBufferState>()
    private val redoStack = ArrayDeque<TextBufferState>()
    private val markRing = ArrayDeque<Int>()
    private var isEmacsMarkActive = false
    private val killRing = ArrayDeque<String>()
    private var lastEmacsYank: EmacsYankState? = null
    private var visualAnchor: Int? = null
    private var visualHead: Int? = null
    private var lastFindChar: FindCharMemory? = null
    private var pendingInsertSession: InsertRecordingSession? = null
    private var lastRepeatableEdit: RepeatableEdit? = null
    private var isReplayingRepeat = false

    fun registerText(name: String): String? = registers[name]?.text

    fun emacsMark(): Int? = markRing.lastOrNull()

    fun isEmacsMarkActive(): Boolean = isEmacsMarkActive

    fun emacsKillRingSnapshot(): List<String> = killRing.toList()

    fun isEmacsYankPopEligible(): Boolean = lastEmacsYank != null

    fun resetDocumentState() {
        undoStack.clear()
        redoStack.clear()
        markRing.clear()
        isEmacsMarkActive = false
        lastEmacsYank = null
        visualAnchor = null
        visualHead = null
        pendingInsertSession = null
    }

    fun applyKeyboardQuit(state: TextBufferState): KeymapInvocationDispatcher.ApplyOutcome {
        isEmacsMarkActive = false
        lastEmacsYank = null
        clearVisualSelection()
        val selStart = minOf(state.cursor, state.selectionEnd).coerceIn(0, state.text.length)
        return KeymapInvocationDispatcher.ApplyOutcome(state.collapseTo(selStart), handled = true)
    }

    fun recordExternalEdit(
        before: TextBufferState,
        after: TextBufferState,
        editStart: Int? = null,
        deletedLength: Int? = null,
        insertedLength: Int? = null,
    ) {
        if (before.text == after.text) {
            return
        }
        lastEmacsYank = null
        if (
            editStart != null &&
            deletedLength != null &&
            insertedLength != null &&
            isValidEditCoordinates(before.text, after.text, editStart, deletedLength, insertedLength)
        ) {
            adjustEmacsMarksForEdit(editStart, deletedLength, insertedLength)
        } else {
            adjustEmacsMarksForTextChange(before.text, after.text)
        }
        val activeInsert = pendingInsertSession
        if (activeInsert != null) {
            if (!activeInsert.didRecordUndo) {
                pushUndoSnapshot(before)
                activeInsert.didRecordUndo = true
            }
        } else {
            pushUndoSnapshot(before)
        }
    }

    fun dispatch(
        initialState: TextBufferState,
        result: KeymapInterceptResult,
        previousVimMode: FfiVimMode = FfiVimMode.NORMAL,
        keymapMode: FfiKeymapMode = FfiKeymapMode.VIM,
        retreatOnLeaveInsert: Boolean = true,
        onExecuteCommand: (String) -> Unit = {},
    ): TextBufferState {
        var current = initialState
        dispatchResultWithOutcome(
            readState = { current },
            result = result,
            previousVimMode = previousVimMode,
            keymapMode = keymapMode,
            retreatOnLeaveInsert = retreatOnLeaveInsert,
            applyOutcome = { outcome -> current = outcome.state },
            onExecuteCommand = onExecuteCommand,
        )
        return current
    }

    fun dispatchResultWithOutcome(
        readState: () -> TextBufferState,
        result: KeymapInterceptResult,
        previousVimMode: FfiVimMode = FfiVimMode.NORMAL,
        keymapMode: FfiKeymapMode = FfiKeymapMode.VIM,
        retreatOnLeaveInsert: Boolean = true,
        applyOutcome: (KeymapInvocationDispatcher.ApplyOutcome) -> Unit,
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
            val outcome = applyInvocation(
                state = current,
                invocation = inv,
                previousVimMode = previousVimMode,
                vimMode = result.vimMode,
                keymapMode = keymapMode,
                retreatOnLeaveInsert = retreatOnLeaveInsert,
                onExecuteCommand = onExecuteCommand,
            )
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

    fun applyInvocation(
        state: TextBufferState,
        invocation: FfiCommandInvocation,
        previousVimMode: FfiVimMode = FfiVimMode.NORMAL,
        vimMode: FfiVimMode = FfiVimMode.NORMAL,
        keymapMode: FfiKeymapMode = FfiKeymapMode.VIM,
        retreatOnLeaveInsert: Boolean = true,
        onExecuteCommand: (String) -> Unit = {},
    ): KeymapInvocationDispatcher.ApplyOutcome {
        return applyInvocationWithRepeat(
            state = state,
            invocation = invocation,
            previousVimMode = previousVimMode,
            vimMode = vimMode,
            keymapMode = keymapMode,
            retreatOnLeaveInsert = retreatOnLeaveInsert,
            onExecuteCommand = onExecuteCommand,
        )
    }

    private fun applyInvocationWithRepeat(
        state: TextBufferState,
        invocation: FfiCommandInvocation,
        previousVimMode: FfiVimMode = FfiVimMode.NORMAL,
        vimMode: FfiVimMode = FfiVimMode.NORMAL,
        keymapMode: FfiKeymapMode = FfiKeymapMode.VIM,
        retreatOnLeaveInsert: Boolean = true,
        onExecuteCommand: (String) -> Unit = {},
        visualRepeatOverride: VisualRepeatSelection? = null,
    ): KeymapInvocationDispatcher.ApplyOutcome {
        val count = invocation.count.toInt().coerceAtLeast(1)
        val cmdId = invocation.commandId

        if (cmdId != "emacs.yank_pop") {
            lastEmacsYank = null
        }

        trackLastFindChar(invocation)

        if (keymapMode != FfiKeymapMode.VIM) {
            pendingInsertSession = null
        }

        if (cmdId == "vim.repeat_last") {
            return replayRepeatableEdit(
                state = state,
                repeatCount = count,
                hasExplicitCount = invocation.count > 1u,
                previousVimMode = previousVimMode,
                vimMode = vimMode,
                keymapMode = keymapMode,
                retreatOnLeaveInsert = retreatOnLeaveInsert,
                onExecuteCommand = onExecuteCommand,
            )
        }

        val outcome = when {
            cmdId == "vim.undo" || cmdId == "editor.undo" || cmdId == "emacs.undo" ->
                performUndoSteps(state, count)
            cmdId == "vim.redo" || cmdId == "editor.redo" ->
                performRedoSteps(state, count)
            cmdId == "vim.ex_command" ->
                handleExCommand(state, invocation, onExecuteCommand)
            cmdId == "vim.enter_command" ->
                KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)
            cmdId == "vim.enter_normal" || cmdId == "editor.cancel" -> {
                val next = if (previousVimMode == FfiVimMode.INSERT) {
                    finishInsertRecording(state)
                    if (retreatOnLeaveInsert) {
                        retreatCursorAfterLeavingInsert(state)
                    } else {
                        state.collapseTo(minOf(state.cursor, state.selectionEnd))
                    }
                } else {
                    state.collapseTo(minOf(state.cursor, state.selectionEnd))
                }
                clearVisualSelection()
                KeymapInvocationDispatcher.ApplyOutcome(next, handled = true)
            }
            cmdId == "vim.enter_visual" ->
                enterVisualMode(state, invocation, count, previousVimMode)
            cmdId == "vim.enter_visual_line" ->
                enterVisualLineMode(state, previousVimMode)
            else -> {
                val resolvedOperator = resolveOperator(invocation)
                if (resolvedOperator != null) {
                    val opOutcome = applyOperator(
                        state = state,
                        op = resolvedOperator,
                        invocation = invocation,
                        count = count,
                        previousVimMode = previousVimMode,
                        keymapMode = keymapMode,
                        visualRepeatOverride = visualRepeatOverride,
                    )
                    clearVisualSelection()
                    opOutcome
                } else if (cmdId in simpleEditAndModeCommands) {
                    applySimpleCommand(state, invocation, count, keymapMode, onExecuteCommand)
                } else {
                    val motion = resolveMotion(invocation)
                    if (motion != null) {
                        applyMotionOutcome(state, motion, count, vimMode)
                    } else {
                        KeymapInvocationDispatcher.ApplyOutcome(state, handled = false)
                    }
                }
            }
        }
        adjustEmacsMarksForOutcome(state.text, outcome)
        return outcome
    }

    private fun applyMotionOutcome(
        state: TextBufferState,
        motion: FfiVimMotion,
        count: Int,
        vimMode: FfiVimMode,
    ): KeymapInvocationDispatcher.ApplyOutcome {
        val isVisual = vimMode == FfiVimMode.VISUAL || vimMode == FfiVimMode.VISUAL_LINE
        val baseLoc = if (isVisual && visualAnchor != null) {
            (visualHead ?: state.cursor).coerceIn(0, state.text.length)
        } else {
            minOf(state.cursor, state.selectionEnd).coerceIn(0, state.text.length)
        }
        val nextLoc = moveByMotion(state.text, baseLoc, motion, count) ?: baseLoc
        return if (vimMode == FfiVimMode.VISUAL && visualAnchor != null) {
            visualHead = nextLoc
            val (selStart, selEnd) = inclusiveVisualRange(visualAnchor!!, nextLoc, state.text)
            KeymapInvocationDispatcher.ApplyOutcome(
                TextBufferState(state.text, selStart, selEnd),
                handled = true,
            )
        } else if (vimMode == FfiVimMode.VISUAL_LINE && visualAnchor != null) {
            visualHead = nextLoc
            val (selStart, selEnd) = linewiseVisualRange(visualAnchor!!, nextLoc, state.text)
            KeymapInvocationDispatcher.ApplyOutcome(
                TextBufferState(state.text, selStart, selEnd),
                handled = true,
            )
        } else {
            KeymapInvocationDispatcher.ApplyOutcome(state.collapseTo(nextLoc), handled = true)
        }
    }

    private fun applySimpleCommand(
        state: TextBufferState,
        invocation: FfiCommandInvocation,
        count: Int,
        keymapMode: FfiKeymapMode,
        onExecuteCommand: (String) -> Unit,
    ): KeymapInvocationDispatcher.ApplyOutcome {
        val cmdId = invocation.commandId
        val text = state.text
        val len = text.length
        val selStart = minOf(state.cursor, state.selectionEnd).coerceIn(0, len)
        val selEnd = maxOf(state.cursor, state.selectionEnd).coerceIn(selStart, len)
        return when (cmdId) {
            "emacs.kill_line" -> {
                val killEnd = if (count <= 1) {
                    val lineEnd = lineEndIndex(text, selStart)
                    if (lineEnd == selStart && selStart < len && text[selStart] == '\n') {
                        selStart + 1
                    } else {
                        lineEnd
                    }
                } else {
                    var end = selStart
                    repeat(count) {
                        end = lineEndIndex(text, end)
                        if (end < len && text[end] == '\n') {
                            end += 1
                        }
                    }
                    end
                }
                if (killEnd > selStart) {
                    val killed = text.substring(selStart, killEnd)
                    pushKillRing(killed)
                    host.copyToClipboard(killed)
                    pushUndoIfNotReplaying(state)
                    val updated = text.removeRange(selStart, killEnd)
                    KeymapInvocationDispatcher.ApplyOutcome(
                        TextBufferState(updated, selStart.coerceIn(0, updated.length)),
                        handled = true,
                        patches = listOf(EditorTextPatch(selStart, killEnd, "")),
                    )
                } else {
                    KeymapInvocationDispatcher.ApplyOutcome(state.collapseTo(selStart), handled = true)
                }
            }
            "emacs.set_mark" -> {
                if (markRing.lastOrNull() != selStart) {
                    if (markRing.size >= MAX_EMACS_MARK_RING) {
                        markRing.removeFirst()
                    }
                    markRing.addLast(selStart)
                }
                isEmacsMarkActive = true
                KeymapInvocationDispatcher.ApplyOutcome(state.collapseTo(selStart), handled = true)
            }
            "emacs.exchange_point_and_mark" -> {
                if (markRing.isEmpty()) {
                    KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)
                } else {
                    val previousMark = markRing.removeLast().coerceIn(0, len)
                    markRing.addLast(selStart)
                    isEmacsMarkActive = true
                    KeymapInvocationDispatcher.ApplyOutcome(state.collapseTo(previousMark), handled = true)
                }
            }
            "emacs.pop_mark" -> {
                var dest: Int? = null
                repeat(count) {
                    if (markRing.isEmpty()) {
                        return@repeat
                    }
                    dest = markRing.removeLast().coerceIn(0, len)
                }
                if (markRing.isEmpty()) {
                    isEmacsMarkActive = false
                }
                val next = dest?.let { state.collapseTo(it) } ?: state
                KeymapInvocationDispatcher.ApplyOutcome(next, handled = true)
            }
            "emacs.kill_region" -> {
                val region = resolveEmacsRegion(text, selStart, selEnd)
                isEmacsMarkActive = false
                if (region != null) {
                    val killed = text.substring(region.first, region.second)
                    pushKillRing(killed)
                    host.copyToClipboard(killed)
                    pushUndoIfNotReplaying(state)
                    val updated = text.removeRange(region.first, region.second)
                    KeymapInvocationDispatcher.ApplyOutcome(
                        TextBufferState(updated, region.first.coerceIn(0, updated.length)),
                        handled = true,
                        patches = listOf(EditorTextPatch(region.first, region.second, "")),
                    )
                } else {
                    KeymapInvocationDispatcher.ApplyOutcome(state.collapseTo(selStart), handled = true)
                }
            }
            "emacs.copy_region" -> {
                val region = resolveEmacsRegion(text, selStart, selEnd)
                isEmacsMarkActive = false
                if (region != null) {
                    val copied = text.substring(region.first, region.second)
                    pushKillRing(copied)
                    host.copyToClipboard(copied)
                }
                KeymapInvocationDispatcher.ApplyOutcome(state.collapseTo(selStart), handled = true)
            }
            "emacs.yank" -> {
                isEmacsMarkActive = false
                val fromKillRing = killRing.isNotEmpty()
                val yankText = killRing.lastOrNull() ?: host.pasteFromClipboard()
                if (!yankText.isNullOrEmpty()) {
                    pushUndoIfNotReplaying(state)
                    val updated = text.replaceRange(selStart, selEnd, yankText)
                    val nextCursor = (selStart + yankText.length).coerceIn(0, updated.length)
                    if (fromKillRing) {
                        lastEmacsYank = EmacsYankState(
                            start = selStart,
                            length = yankText.length,
                            text = yankText,
                        )
                    }
                    KeymapInvocationDispatcher.ApplyOutcome(
                        TextBufferState(updated, nextCursor),
                        handled = true,
                        patches = listOf(EditorTextPatch(selStart, selEnd, yankText)),
                    )
                } else {
                    KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)
                }
            }
            "emacs.yank_pop" -> {
                val last = lastEmacsYank
                val validEnd = if (last != null) last.start + last.length else -1
                if (last == null ||
                    last.start < 0 ||
                    validEnd > len ||
                    text.substring(last.start, validEnd) != last.text
                ) {
                    lastEmacsYank = null
                    KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)
                } else if (killRing.size <= 1) {
                    KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)
                } else {
                    val steps = count % killRing.size
                    if (steps == 0) {
                        KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)
                    } else {
                        repeat(steps) {
                            val rotated = killRing.removeLast()
                            killRing.addFirst(rotated)
                        }
                        val nextText = killRing.last()
                        pushUndoIfNotReplaying(state)
                        val updated = text.replaceRange(last.start, validEnd, nextText)
                        val nextCursor = (last.start + nextText.length).coerceIn(0, updated.length)
                        lastEmacsYank = EmacsYankState(
                            start = last.start,
                            length = nextText.length,
                            text = nextText,
                        )
                        KeymapInvocationDispatcher.ApplyOutcome(
                            TextBufferState(updated, nextCursor),
                            handled = true,
                            patches = listOf(EditorTextPatch(last.start, validEnd, nextText)),
                        )
                    }
                }
            }
            "emacs.recenter" -> {
                host.recenterCursor()
                KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)
            }
            "emacs.keyboard_quit" -> {
                if (!isReplayingRepeat) {
                    onExecuteCommand(cmdId)
                }
                applyKeyboardQuit(state)
            }
            "vim.delete_char" -> {
                val lineEnd = lineEndIndex(text, selStart)
                val deleteEnd = advanceCodePoints(text, selStart, count, lineEnd)
                if (deleteEnd > selStart) {
                    pushUndoIfNotReplaying(state)
                    val deleted = text.substring(selStart, deleteEnd)
                    storeRegister(invocation.register, RegisterEntry(deleted, linewise = false), isYank = false)
                    recordNonInsertRepeatable(invocation)
                    val updated = text.removeRange(selStart, deleteEnd)
                    KeymapInvocationDispatcher.ApplyOutcome(
                        TextBufferState(updated, selStart.coerceIn(0, updated.length)),
                        handled = true,
                        patches = listOf(EditorTextPatch(selStart, deleteEnd, "")),
                    )
                } else {
                    KeymapInvocationDispatcher.ApplyOutcome(state.collapseTo(selStart), handled = true)
                }
            }
            "emacs.delete_forward_char", "editor.delete_forward" -> {
                if (selEnd > selStart && cmdId == "editor.delete_forward") {
                    pushUndoIfNotReplaying(state)
                    val updated = text.removeRange(selStart, selEnd)
                    KeymapInvocationDispatcher.ApplyOutcome(
                        TextBufferState(updated, selStart.coerceIn(0, updated.length)),
                        handled = true,
                        patches = listOf(EditorTextPatch(selStart, selEnd, "")),
                    )
                } else {
                    val deleteEnd = advanceCodePoints(text, selStart, count, len)
                    if (deleteEnd > selStart) {
                        pushUndoIfNotReplaying(state)
                        val updated = text.removeRange(selStart, deleteEnd)
                        KeymapInvocationDispatcher.ApplyOutcome(
                            TextBufferState(updated, selStart.coerceIn(0, updated.length)),
                            handled = true,
                            patches = listOf(EditorTextPatch(selStart, deleteEnd, "")),
                        )
                    } else {
                        KeymapInvocationDispatcher.ApplyOutcome(state.collapseTo(selStart), handled = true)
                    }
                }
            }
            "vim.delete_char_backward", "editor.delete_backward" -> {
                if (selEnd > selStart && cmdId == "editor.delete_backward") {
                    pushUndoIfNotReplaying(state)
                    val updated = text.removeRange(selStart, selEnd)
                    KeymapInvocationDispatcher.ApplyOutcome(
                        TextBufferState(updated, selStart.coerceIn(0, updated.length)),
                        handled = true,
                        patches = listOf(EditorTextPatch(selStart, selEnd, "")),
                    )
                } else {
                    val floor = if (cmdId == "vim.delete_char_backward") lineStartIndex(text, selStart) else 0
                    val deleteStart = retreatCodePoints(text, selStart, count, floor)
                    if (selStart > deleteStart) {
                        pushUndoIfNotReplaying(state)
                        if (cmdId == "vim.delete_char_backward") {
                            storeRegister(
                                invocation.register,
                                RegisterEntry(text.substring(deleteStart, selStart), linewise = false),
                                isYank = false,
                            )
                            recordNonInsertRepeatable(invocation)
                        }
                        val updated = text.removeRange(deleteStart, selStart)
                        KeymapInvocationDispatcher.ApplyOutcome(
                            TextBufferState(updated, deleteStart.coerceIn(0, updated.length)),
                            handled = true,
                            patches = listOf(EditorTextPatch(deleteStart, selStart, "")),
                        )
                    } else {
                        KeymapInvocationDispatcher.ApplyOutcome(state.collapseTo(selStart), handled = true)
                    }
                }
            }
            "vim.delete_to_line_end", "vim.change_to_line_end" -> {
                val lineEnd = lineEndIndex(text, selStart)
                val deleted = text.substring(selStart, lineEnd)
                if (deleted.isNotEmpty()) {
                    pushUndoIfNotReplaying(state)
                    storeRegister(invocation.register, RegisterEntry(deleted, linewise = false), isYank = false)
                }
                val updated = text.removeRange(selStart, lineEnd)
                val next = TextBufferState(updated, selStart.coerceIn(0, updated.length))
                if (cmdId == "vim.change_to_line_end") {
                    if (!isReplayingRepeat) {
                        lastRepeatableEdit = RepeatableEdit(invocation, 0, 0, "")
                        beginInsertRecording(
                            entryInvocation = invocation,
                            isMutatingEntry = true,
                            state = next,
                            keymapMode = keymapMode,
                            didRecordUndo = deleted.isNotEmpty(),
                        )
                    }
                } else if (deleted.isNotEmpty()) {
                    recordNonInsertRepeatable(invocation)
                }
                KeymapInvocationDispatcher.ApplyOutcome(
                    next,
                    handled = true,
                    patches = if (deleted.isNotEmpty()) listOf(EditorTextPatch(selStart, lineEnd, "")) else emptyList(),
                )
            }
            "vim.replace_char" -> {
                val ch = invocation.charArg?.takeIf { it.isNotEmpty() }
                    ?: return KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)
                val lineEnd = lineEndIndex(text, selStart)
                val end = advanceCodePoints(text, selStart, count, lineEnd)
                val replacedCpCount = codePointCount(text, selStart, end)
                if (end > selStart && replacedCpCount > 0) {
                    pushUndoIfNotReplaying(state)
                    recordNonInsertRepeatable(invocation)
                    val replacement = ch.repeat(replacedCpCount)
                    val updated = text.replaceRange(selStart, end, replacement)
                    KeymapInvocationDispatcher.ApplyOutcome(
                        TextBufferState(updated, selStart.coerceIn(0, updated.length)),
                        handled = true,
                        patches = listOf(EditorTextPatch(selStart, end, replacement)),
                    )
                } else {
                    KeymapInvocationDispatcher.ApplyOutcome(state.collapseTo(selStart), handled = true)
                }
            }
            "vim.put_after", "vim.put_before" -> {
                putFromRegister(state, invocation, after = cmdId == "vim.put_after", count = count)
            }
            "vim.join_lines" -> {
                val joins = if (count <= 1) 1 else count - 1
                val next = repeatBufferTransform(state.collapseTo(selStart), joins) { joinNextLine(it) }
                if (next.text != state.text) {
                    pushUndoIfNotReplaying(state)
                    recordNonInsertRepeatable(invocation)
                }
                KeymapInvocationDispatcher.ApplyOutcome(next, handled = true)
            }
            "vim.enter_insert" -> {
                clearVisualSelection()
                val next = state.collapseTo(selStart)
                beginInsertRecording(invocation, isMutatingEntry = false, state = next, keymapMode = keymapMode)
                if (!isReplayingRepeat) {
                    onExecuteCommand(cmdId)
                }
                KeymapInvocationDispatcher.ApplyOutcome(next, handled = true)
            }
            "vim.enter_insert_after" -> {
                clearVisualSelection()
                val lineEnd = lineEndIndex(text, selStart)
                val next = state.collapseTo(advanceCodePoints(text, selStart, 1, lineEnd))
                beginInsertRecording(invocation, isMutatingEntry = false, state = next, keymapMode = keymapMode)
                KeymapInvocationDispatcher.ApplyOutcome(next, handled = true)
            }
            "vim.enter_insert_line_start" -> {
                clearVisualSelection()
                val next = state.collapseTo(firstNonBlankOnLine(text, selStart))
                beginInsertRecording(invocation, isMutatingEntry = false, state = next, keymapMode = keymapMode)
                KeymapInvocationDispatcher.ApplyOutcome(next, handled = true)
            }
            "vim.enter_insert_line_end" -> {
                clearVisualSelection()
                val next = state.collapseTo(lineEndIndex(text, selStart))
                beginInsertRecording(invocation, isMutatingEntry = false, state = next, keymapMode = keymapMode)
                KeymapInvocationDispatcher.ApplyOutcome(next, handled = true)
            }
            "vim.open_line_below" -> {
                clearVisualSelection()
                pushUndoIfNotReplaying(state)
                val lineEnd = lineEndIndex(text, selStart)
                val updated = StringBuilder(text).insert(lineEnd, '\n').toString()
                val next = TextBufferState(updated, lineEnd + 1)
                if (!isReplayingRepeat) {
                    lastRepeatableEdit = RepeatableEdit(invocation, 0, 0, "")
                    beginInsertRecording(
                        entryInvocation = invocation,
                        isMutatingEntry = true,
                        state = next,
                        keymapMode = keymapMode,
                        didRecordUndo = true,
                    )
                }
                KeymapInvocationDispatcher.ApplyOutcome(
                    next,
                    handled = true,
                    patches = listOf(EditorTextPatch(lineEnd, lineEnd, "\n")),
                )
            }
            "vim.open_line_above" -> {
                clearVisualSelection()
                pushUndoIfNotReplaying(state)
                val lineStart = lineStartIndex(text, selStart)
                val updated = StringBuilder(text).insert(lineStart, '\n').toString()
                val next = TextBufferState(updated, lineStart)
                if (!isReplayingRepeat) {
                    lastRepeatableEdit = RepeatableEdit(invocation, 0, 0, "")
                    beginInsertRecording(
                        entryInvocation = invocation,
                        isMutatingEntry = true,
                        state = next,
                        keymapMode = keymapMode,
                        didRecordUndo = true,
                    )
                }
                KeymapInvocationDispatcher.ApplyOutcome(
                    next,
                    handled = true,
                    patches = listOf(EditorTextPatch(lineStart, lineStart, "\n")),
                )
            }
            "editor.select_all" ->
                KeymapInvocationDispatcher.ApplyOutcome(
                    TextBufferState(text = text, cursor = 0, selectionEnd = len),
                    handled = true,
                )
            "editor.copy" -> {
                if (selEnd > selStart) {
                    host.copyToClipboard(text.substring(selStart, selEnd))
                }
                KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)
            }
            "editor.cut" -> {
                if (selEnd > selStart) {
                    pushUndoIfNotReplaying(state)
                    host.copyToClipboard(text.substring(selStart, selEnd))
                    val updated = text.removeRange(selStart, selEnd)
                    KeymapInvocationDispatcher.ApplyOutcome(
                        TextBufferState(updated, selStart.coerceIn(0, updated.length)),
                        handled = true,
                        patches = listOf(EditorTextPatch(selStart, selEnd, "")),
                    )
                } else {
                    KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)
                }
            }
            "editor.paste" -> {
                val pasted = host.pasteFromClipboard()
                if (pasted != null) {
                    pushUndoIfNotReplaying(state)
                    val updated = text.replaceRange(selStart, selEnd, pasted)
                    val nextCursor = (selStart + pasted.length).coerceIn(0, updated.length)
                    KeymapInvocationDispatcher.ApplyOutcome(
                        TextBufferState(updated, nextCursor),
                        handled = true,
                        patches = listOf(EditorTextPatch(selStart, selEnd, pasted)),
                    )
                } else {
                    KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)
                }
            }
            "editor.insert_newline" -> {
                pushUndoIfNotReplaying(state)
                val inserted = "\n".repeat(count)
                val updated = text.replaceRange(selStart, selEnd, inserted)
                val nextCursor = (selStart + inserted.length).coerceIn(0, updated.length)
                KeymapInvocationDispatcher.ApplyOutcome(
                    TextBufferState(updated, nextCursor),
                    handled = true,
                    patches = listOf(EditorTextPatch(selStart, selEnd, inserted)),
                )
            }
            "editor.page_up", "editor.page_down", "emacs.scroll_up", "emacs.scroll_down" -> {
                val isPageUp = cmdId == "editor.page_up" || cmdId == "emacs.scroll_down"
                val direction = if (isPageUp) -count else count
                host.scrollPage(direction)
                val stepLines = (count * host.pageLineStep()).coerceAtLeast(1)
                val delta = if (isPageUp) -stepLines else stepLines
                val nextCursor = moveVertical(text, selStart, delta)
                KeymapInvocationDispatcher.ApplyOutcome(state.collapseTo(nextCursor), handled = true)
            }
            "editor.toggle_bold",
            "editor.toggle_italic",
            "editor.toggle_code",
            "editor.insert_link",
            "editor.indent",
            "editor.outdent" -> {
                val transformed = EditorFormattingCommands.applyCommand(
                    commandId = cmdId,
                    text = text,
                    selectionStart = state.cursor,
                    selectionEnd = state.selectionEnd,
                    count = count,
                    argsJson = invocation.argsJson,
                )
                if (transformed != null) {
                    if (transformed.text != state.text) {
                        pushUndoIfNotReplaying(state)
                    }
                    KeymapInvocationDispatcher.ApplyOutcome(
                        state = TextBufferState(
                            text = transformed.text,
                            cursor = transformed.selectionStart,
                            selectionEnd = transformed.selectionEnd,
                        ),
                        handled = true,
                        patches = transformed.patches,
                    )
                } else {
                    KeymapInvocationDispatcher.ApplyOutcome(state, handled = false)
                }
            }
            else -> KeymapInvocationDispatcher.ApplyOutcome(state, handled = false)
        }
    }

    private fun enterVisualMode(
        state: TextBufferState,
        invocation: FfiCommandInvocation,
        count: Int,
        previousVimMode: FfiVimMode,
    ): KeymapInvocationDispatcher.ApplyOutcome {
        val text = state.text
        val loc = minOf(state.cursor, state.selectionEnd).coerceIn(0, text.length)
        val textObj = (invocation.target as? FfiCommandTarget.TextObject)?.textObject
        if (textObj != null) {
            val range = resolveTextObjectRange(textObj, text, loc, count)
                ?: return KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)
            visualAnchor = range.first
            visualHead = if (range.second > range.first) {
                retreatCodePoints(text, range.second, 1, range.first)
            } else {
                range.first
            }
            return KeymapInvocationDispatcher.ApplyOutcome(
                TextBufferState(text, range.first, range.second),
                handled = true,
            )
        }
        val existingAnchor = visualAnchor
        val existingHead = visualHead
        return if ((previousVimMode == FfiVimMode.VISUAL || previousVimMode == FfiVimMode.VISUAL_LINE) &&
            existingAnchor != null &&
            existingHead != null
        ) {
            val (selStart, selEnd) = inclusiveVisualRange(existingAnchor, existingHead, text)
            KeymapInvocationDispatcher.ApplyOutcome(TextBufferState(text, selStart, selEnd), handled = true)
        } else {
            visualAnchor = loc
            visualHead = loc
            val end = advanceCodePoints(text, loc, 1, text.length)
            KeymapInvocationDispatcher.ApplyOutcome(TextBufferState(text, loc, end), handled = true)
        }
    }

    private fun enterVisualLineMode(
        state: TextBufferState,
        previousVimMode: FfiVimMode,
    ): KeymapInvocationDispatcher.ApplyOutcome {
        val text = state.text
        val loc = minOf(state.cursor, state.selectionEnd).coerceIn(0, text.length)
        val existingAnchor = visualAnchor
        val existingHead = visualHead
        return if ((previousVimMode == FfiVimMode.VISUAL || previousVimMode == FfiVimMode.VISUAL_LINE) &&
            existingAnchor != null &&
            existingHead != null
        ) {
            val (selStart, selEnd) = linewiseVisualRange(existingAnchor, existingHead, text)
            KeymapInvocationDispatcher.ApplyOutcome(TextBufferState(text, selStart, selEnd), handled = true)
        } else {
            visualAnchor = loc
            visualHead = loc
            val (selStart, selEnd) = linewiseVisualRange(loc, loc, text)
            KeymapInvocationDispatcher.ApplyOutcome(TextBufferState(text, selStart, selEnd), handled = true)
        }
    }

    private fun resolveOperator(invocation: FfiCommandInvocation): FfiVimOperator? {
        invocation.operator?.let { return it }
        return when (invocation.commandId) {
            "vim.delete_motion", "vim.delete_line" -> FfiVimOperator.DELETE
            "vim.change_motion", "vim.change_line" -> FfiVimOperator.CHANGE
            "vim.yank_motion", "vim.yank_line" -> FfiVimOperator.YANK
            "vim.indent_motion", "vim.indent_line" -> FfiVimOperator.INDENT
            "vim.outdent_motion", "vim.outdent_line" -> FfiVimOperator.OUTDENT
            else -> null
        }
    }

    private fun applyOperator(
        state: TextBufferState,
        op: FfiVimOperator,
        invocation: FfiCommandInvocation,
        count: Int,
        previousVimMode: FfiVimMode,
        keymapMode: FfiKeymapMode,
        visualRepeatOverride: VisualRepeatSelection? = null,
    ): KeymapInvocationDispatcher.ApplyOutcome {
        val text = state.text
        val len = text.length
        val selStart = minOf(state.cursor, state.selectionEnd).coerceIn(0, len)
        val selEnd = maxOf(state.cursor, state.selectionEnd).coerceIn(selStart, len)
        val cmdId = invocation.commandId
        val target = invocation.target
        val fromVisual = (previousVimMode == FfiVimMode.VISUAL || previousVimMode == FfiVimMode.VISUAL_LINE) &&
            selEnd > selStart &&
            (target == null || target == FfiCommandTarget.Line)

        val resolved: Triple<Int, Int, Boolean>? = when {
            fromVisual -> Triple(selStart, selEnd, previousVimMode == FfiVimMode.VISUAL_LINE)
            visualRepeatOverride != null -> resolveVisualRepeatRange(text, selStart, visualRepeatOverride)
            target is FfiCommandTarget.Line ||
                cmdId in setOf("vim.delete_line", "vim.change_line", "vim.yank_line", "vim.indent_line", "vim.outdent_line") -> {
                val (lineStart, lineEnd) = lineSpanRange(text, selStart, count)
                Triple(lineStart, lineEnd, true)
            }
            target is FfiCommandTarget.TextObject -> {
                val textObj = target.textObject
                val range = resolveTextObjectRange(textObj, text, selStart, count)
                range?.let {
                    Triple(it.first, it.second, textObj.kind == FfiTextObjectKind.PARAGRAPH)
                }
            }
            target is FfiCommandTarget.Motion -> {
                resolveOperatorMotionRange(text, selStart, target.motion, count, op == FfiVimOperator.CHANGE)
            }
            else -> null
        }

        val (start, end, linewise) = resolved ?: return KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)
        val visualRepeat = if (fromVisual && end >= start) {
            if (previousVimMode == FfiVimMode.VISUAL_LINE) {
                VisualRepeatSelection(
                    mode = VisualRepeatMode.LINEWISE,
                    spanCount = countLinesInRange(text, start, end),
                )
            } else {
                VisualRepeatSelection(
                    mode = VisualRepeatMode.CHARWISE,
                    spanCount = codePointCount(text, start, end).coerceAtLeast(1),
                    crossesLines = text.substring(start, end).contains('\n'),
                )
            }
        } else {
            null
        }
        if (end <= start && op != FfiVimOperator.INDENT && op != FfiVimOperator.OUTDENT) {
            if (op == FfiVimOperator.CHANGE) {
                val next = state.collapseTo(start.coerceIn(0, len))
                recordChangeRepeatAndInsert(
                    invocation = invocation,
                    next = next,
                    keymapMode = keymapMode,
                    didRecordUndo = false,
                    visualRepeat = visualRepeat,
                )
                return KeymapInvocationDispatcher.ApplyOutcome(next, handled = true)
            }
            return KeymapInvocationDispatcher.ApplyOutcome(state.collapseTo(selStart), handled = true)
        }

        return when (op) {
            FfiVimOperator.YANK -> {
                val yanked = text.substring(start, end)
                storeRegister(invocation.register, RegisterEntry(yanked, linewise), isYank = true)
                KeymapInvocationDispatcher.ApplyOutcome(state.collapseTo(start), handled = true)
            }
            FfiVimOperator.DELETE, FfiVimOperator.CHANGE -> {
                pushUndoIfNotReplaying(state)
                val deleted = text.substring(start, end)
                storeRegister(invocation.register, RegisterEntry(deleted, linewise), isYank = false)
                val replacement = if (op == FfiVimOperator.CHANGE && linewise && deleted.endsWith('\n')) "\n" else ""
                val updated = text.replaceRange(start, end, replacement)
                val next = TextBufferState(updated, start.coerceIn(0, updated.length))
                if (op == FfiVimOperator.CHANGE) {
                    recordChangeRepeatAndInsert(
                        invocation = invocation,
                        next = next,
                        keymapMode = keymapMode,
                        didRecordUndo = true,
                        visualRepeat = visualRepeat,
                    )
                } else {
                    recordNonInsertRepeatable(invocation, visualRepeat)
                }
                KeymapInvocationDispatcher.ApplyOutcome(
                    next,
                    handled = true,
                    patches = listOf(EditorTextPatch(start, end, replacement)),
                )
            }
            FfiVimOperator.INDENT, FfiVimOperator.OUTDENT -> {
                val indentCmd = if (op == FfiVimOperator.INDENT) "editor.indent" else "editor.outdent"
                val indentSteps = if (fromVisual || visualRepeatOverride != null) count else 1
                val transformed = EditorFormattingCommands.applyCommand(
                    commandId = indentCmd,
                    text = text,
                    selectionStart = start,
                    selectionEnd = end,
                    count = indentSteps,
                ) ?: return KeymapInvocationDispatcher.ApplyOutcome(state.collapseTo(start), handled = true)
                if (transformed.text != text) {
                    pushUndoIfNotReplaying(state)
                    if (!isReplayingRepeat) {
                        recordNonInsertRepeatable(invocation, visualRepeat)
                    }
                }
                val collapsedCursor = transformed.selectionStart.coerceIn(0, transformed.text.length)
                KeymapInvocationDispatcher.ApplyOutcome(
                    TextBufferState(transformed.text, collapsedCursor),
                    handled = true,
                    patches = transformed.patches,
                )
            }
        }
    }

    private fun resolveOperatorMotionRange(
        text: String,
        cursor: Int,
        motion: FfiVimMotion,
        count: Int,
        isChange: Boolean,
    ): Triple<Int, Int, Boolean>? {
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
                Triple(startLineStart, rangeEnd, true)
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
                Triple(topLineStart, rangeEnd, true)
            }
            FfiVimMotion.DocStart,
            FfiVimMotion.DocEnd,
            is FfiVimMotion.LineNumber,
            FfiVimMotion.ParagraphForward,
            FfiVimMotion.ParagraphBackward -> {
                val dest = moveByMotion(text, cursor, motion, count) ?: return null
                val (lineStart, lineEnd) = linewiseVisualRange(cursor, dest, text)
                Triple(lineStart, lineEnd, true)
            }
            FfiVimMotion.Left -> {
                val start = retreatCodePoints(text, cursor, count, lineStartIndex(text, cursor))
                Triple(start, cursor, false)
            }
            FfiVimMotion.Right -> {
                val end = advanceCodePoints(text, cursor, count, lineEndIndex(text, cursor))
                Triple(cursor, end, false)
            }
            FfiVimMotion.LineStart -> {
                Triple(lineStartIndex(text, cursor), cursor, false)
            }
            FfiVimMotion.FirstNonBlank -> {
                val targetPos = firstNonBlankOnLine(text, cursor)
                Triple(minOf(cursor, targetPos), maxOf(cursor, targetPos), false)
            }
            FfiVimMotion.LineEnd -> {
                Triple(cursor, lineEndIndex(text, cursor), false)
            }
            FfiVimMotion.WordForward, FfiVimMotion.BigWordForward -> {
                val bigWord = motion == FfiVimMotion.BigWordForward
                val end = if (isChange) {
                    var targetEnd = cursor
                    for (i in 0 until count) {
                        val next = moveWordForward(text, targetEnd, bigWord)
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
                        val next = moveWordForward(text, mid, bigWord)
                        if (next == mid) break
                        mid = next
                    }
                    val midLineEnd = lineEndIndex(text, mid)
                    var dest = moveWordForward(text, mid, bigWord)
                    if (mid < midLineEnd && dest > midLineEnd) {
                        dest = midLineEnd
                    }
                    dest
                }
                Triple(cursor, end.coerceIn(cursor, text.length), false)
            }
            FfiVimMotion.WordBackward, FfiVimMotion.BigWordBackward -> {
                val bigWord = motion == FfiVimMotion.BigWordBackward
                var pos = cursor
                for (i in 0 until count) {
                    val next = moveWordBackward(text, pos, bigWord)
                    if (next == pos) break
                    pos = next
                }
                Triple(pos.coerceIn(0, cursor), cursor, false)
            }
            FfiVimMotion.WordEnd, FfiVimMotion.BigWordEnd -> {
                val bigWord = motion == FfiVimMotion.BigWordEnd
                var pos = cursor
                for (i in 0 until count) {
                    val next = moveWordEnd(text, pos, bigWord)
                    if (next == pos) break
                    pos = next
                }
                val end = if (text.isEmpty() || pos >= text.length) {
                    text.length
                } else {
                    advanceCodePoints(text, pos, 1, text.length).coerceAtLeast(cursor)
                }
                Triple(cursor, end, false)
            }
            is FfiVimMotion.FindCharForward, is FfiVimMotion.TillCharForward -> {
                val dest = resolveSearchLocation(text, cursor, motion, count) ?: return null
                val end = advanceCodePoints(text, dest, 1, text.length)
                Triple(minOf(cursor, end), maxOf(cursor, end), false)
            }
            is FfiVimMotion.FindCharBackward, is FfiVimMotion.TillCharBackward -> {
                val dest = resolveSearchLocation(text, cursor, motion, count) ?: return null
                Triple(minOf(cursor, dest), maxOf(cursor, dest), false)
            }
            FfiVimMotion.MatchingBracket -> {
                val dest = resolveSearchLocation(text, cursor, motion, count) ?: return null
                val lower = minOf(cursor, dest)
                val upper = maxOf(cursor, dest)
                val end = advanceCodePoints(text, upper, 1, text.length)
                Triple(lower, end, false)
            }
            FfiVimMotion.RepeatFind, FfiVimMotion.RepeatFindReverse -> {
                val mem = lastFindChar ?: return null
                val forward = if (motion == FfiVimMotion.RepeatFind) mem.forward else !mem.forward
                val dest = resolveSearchLocation(text, cursor, motion, count) ?: return null
                if (forward) {
                    val end = advanceCodePoints(text, dest, 1, text.length)
                    Triple(minOf(cursor, end), maxOf(cursor, end), false)
                } else {
                    Triple(minOf(cursor, dest), maxOf(cursor, dest), false)
                }
            }
        }
    }

    private fun resolveMotion(invocation: FfiCommandInvocation): FfiVimMotion? {
        (invocation.target as? FfiCommandTarget.Motion)?.motion?.let { return it }
        return when (invocation.commandId) {
            "vim.move_left", "editor.move_left", "emacs.move_backward_char" -> FfiVimMotion.Left
            "vim.move_right", "editor.move_right", "emacs.move_forward_char" -> FfiVimMotion.Right
            "vim.move_up", "editor.move_up", "emacs.move_prev_line" -> FfiVimMotion.Up
            "vim.move_down", "editor.move_down", "emacs.move_next_line" -> FfiVimMotion.Down
            "vim.move_word_forward", "editor.move_word_forward", "emacs.move_forward_word" -> FfiVimMotion.WordForward
            "vim.move_word_backward", "editor.move_word_backward", "emacs.move_backward_word" -> FfiVimMotion.WordBackward
            "vim.move_word_end" -> FfiVimMotion.WordEnd
            "vim.move_big_word_forward" -> FfiVimMotion.BigWordForward
            "vim.move_big_word_backward" -> FfiVimMotion.BigWordBackward
            "vim.move_big_word_end" -> FfiVimMotion.BigWordEnd
            "vim.move_line_start", "editor.move_line_start", "emacs.move_line_start" -> FfiVimMotion.LineStart
            "vim.move_first_non_blank" -> FfiVimMotion.FirstNonBlank
            "vim.move_line_end", "editor.move_line_end", "emacs.move_line_end" -> FfiVimMotion.LineEnd
            "vim.move_doc_start", "editor.move_doc_start", "emacs.move_doc_start" -> FfiVimMotion.DocStart
            "vim.move_doc_end", "editor.move_doc_end", "emacs.move_doc_end" -> FfiVimMotion.DocEnd
            "vim.move_line_number" -> FfiVimMotion.LineNumber(invocation.count)
            "vim.move_paragraph_forward" -> FfiVimMotion.ParagraphForward
            "vim.move_paragraph_backward" -> FfiVimMotion.ParagraphBackward
            "vim.move_matching_bracket" -> FfiVimMotion.MatchingBracket
            "vim.find_char_forward" -> FfiVimMotion.FindCharForward(invocation.charArg.orEmpty())
            "vim.find_char_backward" -> FfiVimMotion.FindCharBackward(invocation.charArg.orEmpty())
            "vim.till_char_forward" -> FfiVimMotion.TillCharForward(invocation.charArg.orEmpty())
            "vim.till_char_backward" -> FfiVimMotion.TillCharBackward(invocation.charArg.orEmpty())
            "vim.repeat_find" -> FfiVimMotion.RepeatFind
            "vim.repeat_find_reverse" -> FfiVimMotion.RepeatFindReverse
            else -> null
        }
    }

    private fun moveByMotion(
        text: String,
        cursor: Int,
        motion: FfiVimMotion,
        count: Int,
    ): Int? {
        val clamped = cursor.coerceIn(0, text.length)
        return when (motion) {
            FfiVimMotion.Left -> retreatCodePoints(text, clamped, count, 0)
            FfiVimMotion.Right -> advanceCodePoints(text, clamped, count, text.length)
            FfiVimMotion.Down -> moveVertical(text, clamped, count)
            FfiVimMotion.Up -> moveVertical(text, clamped, -count)
            FfiVimMotion.LineStart -> lineStartIndex(text, clamped)
            FfiVimMotion.FirstNonBlank -> firstNonBlankOnLine(text, clamped)
            FfiVimMotion.LineEnd -> lineEndIndex(text, clamped)
            FfiVimMotion.DocStart -> 0
            FfiVimMotion.DocEnd -> text.length
            is FfiVimMotion.LineNumber -> moveToLineNumber(text, motion.line.toInt())
            FfiVimMotion.WordForward -> repeatIndexTransform(text, clamped, count) { pos ->
                moveWordForward(text, pos, bigWord = false)
            }
            FfiVimMotion.WordBackward -> repeatIndexTransform(text, clamped, count) { pos ->
                moveWordBackward(text, pos, bigWord = false)
            }
            FfiVimMotion.WordEnd -> repeatIndexTransform(text, clamped, count) { pos ->
                moveWordEnd(text, pos, bigWord = false)
            }
            FfiVimMotion.BigWordForward -> repeatIndexTransform(text, clamped, count) { pos ->
                moveWordForward(text, pos, bigWord = true)
            }
            FfiVimMotion.BigWordBackward -> repeatIndexTransform(text, clamped, count) { pos ->
                moveWordBackward(text, pos, bigWord = true)
            }
            FfiVimMotion.BigWordEnd -> repeatIndexTransform(text, clamped, count) { pos ->
                moveWordEnd(text, pos, bigWord = true)
            }
            FfiVimMotion.ParagraphForward -> moveParagraph(text, clamped, forward = true, count = count)
            FfiVimMotion.ParagraphBackward -> moveParagraph(text, clamped, forward = false, count = count)
            FfiVimMotion.MatchingBracket,
            is FfiVimMotion.FindCharForward,
            is FfiVimMotion.FindCharBackward,
            is FfiVimMotion.TillCharForward,
            is FfiVimMotion.TillCharBackward,
            FfiVimMotion.RepeatFind,
            FfiVimMotion.RepeatFindReverse -> resolveSearchLocation(text, clamped, motion, count)
        }
    }

    private fun resolveSearchLocation(
        text: String,
        cursor: Int,
        motion: FfiVimMotion,
        count: Int,
    ): Int? {
        val clamped = cursor.coerceIn(0, text.length)
        return when (motion) {
            FfiVimMotion.MatchingBracket -> findMatchingBracket(text, clamped)
            is FfiVimMotion.FindCharForward ->
                findCharOnLine(text, clamped, motion.ch, forward = true, till = false, count = count)
            is FfiVimMotion.FindCharBackward ->
                findCharOnLine(text, clamped, motion.ch, forward = false, till = false, count = count)
            is FfiVimMotion.TillCharForward ->
                findCharOnLine(text, clamped, motion.ch, forward = true, till = true, count = count)
            is FfiVimMotion.TillCharBackward ->
                findCharOnLine(text, clamped, motion.ch, forward = false, till = true, count = count)
            FfiVimMotion.RepeatFind -> {
                val mem = lastFindChar ?: return null
                findCharOnLine(
                    text,
                    clamped,
                    mem.ch,
                    forward = mem.forward,
                    till = mem.till,
                    count = count,
                    skipAdjacent = mem.till,
                )
            }
            FfiVimMotion.RepeatFindReverse -> {
                val mem = lastFindChar ?: return null
                findCharOnLine(
                    text,
                    clamped,
                    mem.ch,
                    forward = !mem.forward,
                    till = mem.till,
                    count = count,
                    skipAdjacent = mem.till,
                )
            }
            else -> null
        }
    }

    private fun trackLastFindChar(invocation: FfiCommandInvocation) {
        val charArg = invocation.charArg
        when (invocation.commandId) {
            "vim.find_char_forward" -> if (!charArg.isNullOrEmpty()) {
                lastFindChar = FindCharMemory(charArg, forward = true, till = false)
            }
            "vim.find_char_backward" -> if (!charArg.isNullOrEmpty()) {
                lastFindChar = FindCharMemory(charArg, forward = false, till = false)
            }
            "vim.till_char_forward" -> if (!charArg.isNullOrEmpty()) {
                lastFindChar = FindCharMemory(charArg, forward = true, till = true)
            }
            "vim.till_char_backward" -> if (!charArg.isNullOrEmpty()) {
                lastFindChar = FindCharMemory(charArg, forward = false, till = true)
            }
            else -> {
                when (val motion = (invocation.target as? FfiCommandTarget.Motion)?.motion) {
                    is FfiVimMotion.FindCharForward -> if (motion.ch.isNotEmpty()) {
                        lastFindChar = FindCharMemory(motion.ch, forward = true, till = false)
                    }
                    is FfiVimMotion.FindCharBackward -> if (motion.ch.isNotEmpty()) {
                        lastFindChar = FindCharMemory(motion.ch, forward = false, till = false)
                    }
                    is FfiVimMotion.TillCharForward -> if (motion.ch.isNotEmpty()) {
                        lastFindChar = FindCharMemory(motion.ch, forward = true, till = true)
                    }
                    is FfiVimMotion.TillCharBackward -> if (motion.ch.isNotEmpty()) {
                        lastFindChar = FindCharMemory(motion.ch, forward = false, till = true)
                    }
                    else -> {}
                }
            }
        }
    }

    private fun handleExCommand(
        state: TextBufferState,
        invocation: FfiCommandInvocation,
        onExecuteCommand: (String) -> Unit,
    ): KeymapInvocationDispatcher.ApplyOutcome {
        val raw = invocation.textArg?.trim().orEmpty()
        val cmd = raw.removePrefix(":").trim()
        val parsedArgs = parseArgsObject(invocation.argsJson)
        when (cmd) {
            "w", "write" -> onExecuteCommand("item.save")
            "lock" -> onExecuteCommand("app.lock_vault")
            "export" -> onExecuteCommand("item.export")
            "q", "quit" -> onExecuteCommand("nav.close_tab")
            "wq", "x" -> {
                onExecuteCommand("item.save")
                onExecuteCommand("nav.close_tab")
            }
            else -> {
                val lineNum = cmd.toIntOrNull()?.takeIf { it > 0 }
                    ?: TypicaJsonCodec.asLong(parsedArgs?.entries?.get("line"))?.toInt()?.takeIf { it > 0 }
                if (lineNum != null) {
                    val dest = moveToLineNumber(state.text, lineNum)
                    return KeymapInvocationDispatcher.ApplyOutcome(state.collapseTo(dest), handled = true)
                }
                val forwardedCmd = TypicaJsonCodec.asString(parsedArgs?.entries?.get("command"))
                if (!forwardedCmd.isNullOrBlank()) {
                    onExecuteCommand(forwardedCmd)
                }
            }
        }
        return KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)
    }

    private fun parseArgsObject(argsJson: String?): JsonValue.Object? {
        if (argsJson.isNullOrBlank()) {
            return null
        }
        return runCatching { TypicaJsonCodec.parse(argsJson) as? JsonValue.Object }.getOrNull()
    }

    private fun storeRegister(name: String?, entry: RegisterEntry, isYank: Boolean) {
        if (name == "_") {
            return
        }
        registers["\""] = entry
        if (isYank) {
            registers["0"] = entry
        }
        if (!name.isNullOrEmpty()) {
            registers[name] = entry
            if (name == "+" || name == "*") {
                host.copyToClipboard(entry.text)
            }
        }
    }

    private fun putFromRegister(
        state: TextBufferState,
        invocation: FfiCommandInvocation,
        after: Boolean,
        count: Int,
    ): KeymapInvocationDispatcher.ApplyOutcome {
        val regName = invocation.register
        val textArg = invocation.textArg
        val entry = when {
            !textArg.isNullOrEmpty() ->
                RegisterEntry(textArg, linewise = textArg.endsWith('\n'))
            regName == "+" || regName == "*" ->
                host.pasteFromClipboard()?.takeIf { it.isNotEmpty() }
                    ?.let { RegisterEntry(it, linewise = it.endsWith('\n')) }
                    ?: registers[regName]
            !regName.isNullOrEmpty() -> registers[regName]
            else -> registers["\""]
        } ?: return KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)

        if (entry.text.isEmpty()) {
            return KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)
        }

        pushUndoIfNotReplaying(state)
        recordNonInsertRepeatable(invocation)

        val text = state.text
        val cursor = minOf(state.cursor, state.selectionEnd).coerceIn(0, text.length)

        return if (entry.linewise) {
            val lineUnit = if (entry.text.endsWith('\n')) entry.text else "${entry.text}\n"
            val payload = lineUnit.repeat(count)
            if (after) {
                val lineEnd = lineEndIndex(text, cursor)
                if (lineEnd < text.length) {
                    val insertAt = lineEnd + 1
                    val updated = StringBuilder(text).insert(insertAt, payload).toString()
                    val nextCursor = firstNonBlankOnLine(updated, insertAt)
                    KeymapInvocationDispatcher.ApplyOutcome(
                        TextBufferState(updated, nextCursor),
                        handled = true,
                        patches = listOf(EditorTextPatch(insertAt, insertAt, payload)),
                    )
                } else {
                    val insertAt = text.length
                    val normalized = if (text.isEmpty()) payload else "\n${payload.removeSuffix("\n")}"
                    val updated = text + normalized
                    val probe = if (text.isEmpty()) 0 else insertAt + 1
                    val nextCursor = firstNonBlankOnLine(updated, probe.coerceIn(0, updated.length))
                    KeymapInvocationDispatcher.ApplyOutcome(
                        TextBufferState(updated, nextCursor),
                        handled = true,
                        patches = listOf(EditorTextPatch(insertAt, insertAt, normalized)),
                    )
                }
            } else {
                val insertAt = lineStartIndex(text, cursor)
                val updated = StringBuilder(text).insert(insertAt, payload).toString()
                val nextCursor = firstNonBlankOnLine(updated, insertAt)
                KeymapInvocationDispatcher.ApplyOutcome(
                    TextBufferState(updated, nextCursor),
                    handled = true,
                    patches = listOf(EditorTextPatch(insertAt, insertAt, payload)),
                )
            }
        } else {
            val payload = entry.text.repeat(count)
            val lineEnd = lineEndIndex(text, cursor)
            val insertAt = if (after && cursor < lineEnd) {
                advanceCodePoints(text, cursor, 1, lineEnd)
            } else {
                cursor
            }
            val updated = StringBuilder(text).insert(insertAt, payload).toString()
            val afterEnd = (insertAt + payload.length).coerceIn(0, updated.length)
            val nextCursor = retreatCodePoints(updated, afterEnd, 1, insertAt)
            KeymapInvocationDispatcher.ApplyOutcome(
                TextBufferState(updated, nextCursor),
                handled = true,
                patches = listOf(EditorTextPatch(insertAt, insertAt, payload)),
            )
        }
    }

    private fun pushUndoSnapshot(snapshot: TextBufferState) {
        if (undoStack.lastOrNull() != snapshot) {
            undoStack.addLast(snapshot)
            if (undoStack.size > MAX_UNDO_HISTORY) {
                undoStack.removeFirst()
            }
        }
        redoStack.clear()
    }

    private fun pushUndoIfNotReplaying(snapshot: TextBufferState) {
        if (!isReplayingRepeat) {
            pushUndoSnapshot(snapshot)
        }
    }

    private fun performUndoSteps(state: TextBufferState, count: Int): KeymapInvocationDispatcher.ApplyOutcome {
        var current = state
        for (i in 0 until count) {
            if (undoStack.isEmpty()) break
            redoStack.addLast(current)
            current = undoStack.removeLast()
        }
        clearVisualSelection()
        isEmacsMarkActive = false
        pendingInsertSession = null
        return KeymapInvocationDispatcher.ApplyOutcome(current, handled = true)
    }

    private fun performRedoSteps(state: TextBufferState, count: Int): KeymapInvocationDispatcher.ApplyOutcome {
        var current = state
        for (i in 0 until count) {
            if (redoStack.isEmpty()) break
            undoStack.addLast(current)
            current = redoStack.removeLast()
        }
        clearVisualSelection()
        isEmacsMarkActive = false
        pendingInsertSession = null
        return KeymapInvocationDispatcher.ApplyOutcome(current, handled = true)
    }

    private fun recordChangeRepeatAndInsert(
        invocation: FfiCommandInvocation,
        next: TextBufferState,
        keymapMode: FfiKeymapMode,
        didRecordUndo: Boolean,
        visualRepeat: VisualRepeatSelection?,
    ) {
        if (isReplayingRepeat) {
            return
        }
        lastRepeatableEdit = RepeatableEdit(
            invocation = invocation,
            deletedBeforeInsert = 0,
            deletedAfterInsert = 0,
            insertedText = "",
            visualSelection = visualRepeat,
        )
        beginInsertRecording(
            entryInvocation = invocation,
            isMutatingEntry = true,
            state = next,
            keymapMode = keymapMode,
            didRecordUndo = didRecordUndo,
            visualSelection = visualRepeat,
        )
    }

    private fun recordNonInsertRepeatable(
        invocation: FfiCommandInvocation,
        visualSelection: VisualRepeatSelection? = null,
    ) {
        if (!isReplayingRepeat) {
            lastRepeatableEdit = RepeatableEdit(
                invocation = invocation,
                deletedBeforeInsert = 0,
                deletedAfterInsert = 0,
                insertedText = null,
                visualSelection = visualSelection,
            )
        }
    }

    private fun beginInsertRecording(
        entryInvocation: FfiCommandInvocation,
        isMutatingEntry: Boolean,
        state: TextBufferState,
        keymapMode: FfiKeymapMode,
        didRecordUndo: Boolean = false,
        visualSelection: VisualRepeatSelection? = null,
    ) {
        if (keymapMode != FfiKeymapMode.VIM || isReplayingRepeat) {
            return
        }
        pendingInsertSession = InsertRecordingSession(
            entryInvocation = entryInvocation,
            isMutatingEntry = isMutatingEntry,
            startBuffer = state.text,
            startCursor = state.cursor.coerceIn(0, state.text.length),
            didRecordUndo = didRecordUndo,
            visualSelection = visualSelection,
        )
    }

    private fun finishInsertRecording(state: TextBufferState) {
        val session = pendingInsertSession ?: return
        pendingInsertSession = null
        if (state.text == session.startBuffer && !session.isMutatingEntry) {
            return
        }
        val (deletedBefore, deletedAfter, insertedText) = extractInsertSessionDelta(
            startBuffer = session.startBuffer,
            startLocation = session.startCursor,
            endBuffer = state.text,
            endLocation = minOf(state.cursor, state.selectionEnd).coerceIn(0, state.text.length),
        )
        if (session.isMutatingEntry || deletedBefore > 0 || deletedAfter > 0 || insertedText.isNotEmpty()) {
            lastRepeatableEdit = RepeatableEdit(
                invocation = session.entryInvocation,
                deletedBeforeInsert = deletedBefore,
                deletedAfterInsert = deletedAfter,
                insertedText = insertedText,
                visualSelection = session.visualSelection,
            )
        }
    }

    private fun replayRepeatableEdit(
        state: TextBufferState,
        repeatCount: Int,
        hasExplicitCount: Boolean,
        previousVimMode: FfiVimMode,
        vimMode: FfiVimMode,
        keymapMode: FfiKeymapMode,
        retreatOnLeaveInsert: Boolean,
        onExecuteCommand: (String) -> Unit,
    ): KeymapInvocationDispatcher.ApplyOutcome {
        val last = lastRepeatableEdit ?: return KeymapInvocationDispatcher.ApplyOutcome(state, handled = true)
        val undoDepthBefore = undoStack.size
        pushUndoSnapshot(state)
        isReplayingRepeat = true
        try {
            val visualOverride = last.visualSelection?.let { recorded ->
                if (hasExplicitCount) {
                    recorded.copy(spanCount = repeatCount)
                } else {
                    recorded
                }
            }
            val replayed = if (hasExplicitCount && visualOverride == null) {
                last.invocation.copy(count = repeatCount.toUInt())
            } else {
                last.invocation
            }
            val inserted = last.insertedText
            if (inserted == null) {
                val outcome = applyInvocationWithRepeat(
                    state = state,
                    invocation = replayed,
                    previousVimMode = previousVimMode,
                    vimMode = vimMode,
                    keymapMode = keymapMode,
                    retreatOnLeaveInsert = retreatOnLeaveInsert,
                    onExecuteCommand = onExecuteCommand,
                    visualRepeatOverride = visualOverride,
                )
                if (outcome.state.text == state.text && undoStack.size > undoDepthBefore) {
                    undoStack.removeLast()
                }
                return outcome
            }

            if (replayed.operator != null ||
                replayed.commandId in setOf("vim.delete_line", "vim.change_line", "vim.yank_line", "vim.indent_line", "vim.outdent_line")
            ) {
                val opOutcome = applyInvocationWithRepeat(
                    state = state,
                    invocation = replayed,
                    previousVimMode = previousVimMode,
                    vimMode = vimMode,
                    keymapMode = keymapMode,
                    retreatOnLeaveInsert = retreatOnLeaveInsert,
                    onExecuteCommand = onExecuteCommand,
                    visualRepeatOverride = visualOverride,
                )
                clearVisualSelection()
                var current = applyRecordedInsert(
                    state = opOutcome.state,
                    deletedBefore = last.deletedBeforeInsert,
                    deletedAfter = last.deletedAfterInsert,
                    insertedText = inserted,
                )
                adjustEmacsMarksForTextChange(opOutcome.state.text, current.text)
                current = retreatCursorAfterLeavingInsert(current)
                if (current.text == state.text && undoStack.size > undoDepthBefore) {
                    undoStack.removeLast()
                }
                return KeymapInvocationDispatcher.ApplyOutcome(current, handled = true)
            }

            val cmdId = replayed.commandId
            if (cmdId == "vim.open_line_below" || cmdId == "vim.open_line_above") {
                val times = if (hasExplicitCount) repeatCount else 1
                var current = state
                for (i in 0 until times) {
                    val stepOutcome = applyInvocation(
                        state = current,
                        invocation = replayed,
                        previousVimMode = previousVimMode,
                        vimMode = FfiVimMode.INSERT,
                        keymapMode = keymapMode,
                        retreatOnLeaveInsert = retreatOnLeaveInsert,
                        onExecuteCommand = onExecuteCommand,
                    )
                    current = applyRecordedInsert(
                        state = stepOutcome.state,
                        deletedBefore = last.deletedBeforeInsert,
                        deletedAfter = last.deletedAfterInsert,
                        insertedText = inserted,
                    )
                    adjustEmacsMarksForTextChange(stepOutcome.state.text, current.text)
                    current = retreatCursorAfterLeavingInsert(current)
                }
                if (current.text == state.text && undoStack.size > undoDepthBefore) {
                    undoStack.removeLast()
                }
                return KeymapInvocationDispatcher.ApplyOutcome(current, handled = true)
            }

            val entryOutcome = applyInvocation(
                state = state,
                invocation = replayed,
                previousVimMode = previousVimMode,
                vimMode = FfiVimMode.INSERT,
                keymapMode = keymapMode,
                retreatOnLeaveInsert = retreatOnLeaveInsert,
                onExecuteCommand = onExecuteCommand,
            )
            var current = entryOutcome.state
            val times = if (hasExplicitCount) repeatCount else replayed.count.toInt().coerceAtLeast(1)
            if (last.deletedBeforeInsert > 0 || last.deletedAfterInsert > 0 || inserted.isNotEmpty()) {
                for (i in 0 until times) {
                    val beforeInsert = current.text
                    current = applyRecordedInsert(
                        state = current,
                        deletedBefore = last.deletedBeforeInsert,
                        deletedAfter = last.deletedAfterInsert,
                        insertedText = inserted,
                    )
                    adjustEmacsMarksForTextChange(beforeInsert, current.text)
                }
            }
            current = retreatCursorAfterLeavingInsert(current)
            if (current.text == state.text && undoStack.size > undoDepthBefore) {
                undoStack.removeLast()
            }
            return KeymapInvocationDispatcher.ApplyOutcome(current, handled = true)
        } finally {
            isReplayingRepeat = false
        }
    }

    private fun applyRecordedInsert(
        state: TextBufferState,
        deletedBefore: Int,
        deletedAfter: Int,
        insertedText: String,
    ): TextBufferState {
        val text = state.text
        val curLoc = state.cursor.coerceIn(0, text.length)
        val rawStart = if (deletedBefore > 0) {
            retreatCodePoints(text, curLoc, deletedBefore, 0)
        } else {
            curLoc
        }
        val rawEnd = if (deletedAfter > 0) {
            advanceCodePoints(text, curLoc, deletedAfter, text.length)
        } else {
            curLoc
        }
        if (rawEnd > rawStart) {
            val updated = text.replaceRange(rawStart, rawEnd, insertedText)
            val nextCursor = (rawStart + insertedText.length).coerceIn(0, updated.length)
            return TextBufferState(updated, nextCursor)
        }
        if (insertedText.isNotEmpty()) {
            val updated = StringBuilder(text).insert(curLoc, insertedText).toString()
            val nextCursor = (curLoc + insertedText.length).coerceIn(0, updated.length)
            return TextBufferState(updated, nextCursor)
        }
        return state
    }

    private fun clearVisualSelection() {
        visualAnchor = null
        visualHead = null
    }

    private fun pushKillRing(text: String) {
        if (text.isEmpty()) {
            return
        }
        if (killRing.size >= MAX_EMACS_KILL_RING) {
            killRing.removeFirst()
        }
        killRing.addLast(text)
    }

    private fun resolveEmacsRegion(text: String, selStart: Int, selEnd: Int): Pair<Int, Int>? {
        if (selEnd > selStart) {
            return selStart to selEnd
        }
        if (isEmacsMarkActive) {
            val mark = markRing.lastOrNull()?.coerceIn(0, text.length) ?: return null
            val start = minOf(mark, selStart)
            val end = maxOf(mark, selStart)
            if (end > start) {
                return start to end
            }
        }
        return null
    }

    private fun adjustEmacsMarksForOutcome(
        beforeText: String,
        outcome: KeymapInvocationDispatcher.ApplyOutcome,
    ) {
        if (markRing.isEmpty() || beforeText == outcome.state.text) {
            return
        }
        if (outcome.patches.isNotEmpty() &&
            EditorPendingEditApplier.applyPatchesToText(beforeText, outcome.patches) == outcome.state.text
        ) {
            for (patch in outcome.patches.asReversed()) {
                adjustEmacsMarksForEdit(patch.start, patch.end - patch.start, patch.replacement.length)
            }
        } else {
            adjustEmacsMarksForTextChange(beforeText, outcome.state.text)
        }
    }

    private fun adjustEmacsMarksForTextChange(beforeText: String, afterText: String) {
        if (markRing.isEmpty() || beforeText == afterText) {
            return
        }
        val limit = minOf(beforeText.length, afterText.length)
        val prefix = alignedCommonPrefixLength(beforeText, afterText, limit)
        val remainingLimit = minOf(beforeText.length - prefix, afterText.length - prefix)
        val suffix = alignedCommonSuffixLength(beforeText, afterText, remainingLimit)
        val deleted = (beforeText.length - prefix - suffix).coerceAtLeast(0)
        val inserted = (afterText.length - prefix - suffix).coerceAtLeast(0)
        adjustEmacsMarksForEdit(prefix, deleted, inserted)
    }

    private fun isValidEditCoordinates(
        beforeText: String,
        afterText: String,
        editStart: Int,
        deletedLength: Int,
        insertedLength: Int,
    ): Boolean {
        if (editStart < 0 || deletedLength < 0 || insertedLength < 0) {
            return false
        }
        if (editStart > beforeText.length || deletedLength > beforeText.length - editStart) {
            return false
        }
        if (editStart > afterText.length || insertedLength > afterText.length - editStart) {
            return false
        }
        if (afterText.length != beforeText.length - deletedLength + insertedLength) {
            return false
        }
        val suffixLength = beforeText.length - editStart - deletedLength
        return beforeText.regionMatches(0, afterText, 0, editStart) &&
            beforeText.regionMatches(editStart + deletedLength, afterText, editStart + insertedLength, suffixLength)
    }

    private fun adjustEmacsMarksForEdit(editStart: Int, deleted: Int, inserted: Int) {
        if ((deleted == 0 && inserted == 0) || markRing.isEmpty()) {
            return
        }
        val delEnd = editStart + deleted
        for (i in markRing.indices) {
            val pos = markRing[i]
            markRing[i] = when {
                pos >= delEnd -> (pos - deleted + inserted).coerceAtLeast(0)
                pos > editStart -> editStart
                else -> pos
            }
        }
    }

    private fun retreatCursorAfterLeavingInsert(state: TextBufferState): TextBufferState {
        val text = state.text
        val loc = minOf(state.cursor, state.selectionEnd).coerceIn(0, text.length)
        val lineStart = lineStartIndex(text, loc)
        val nextLoc = if (loc > lineStart) {
            retreatCodePoints(text, loc, 1, lineStart)
        } else {
            loc
        }
        return TextBufferState(text, nextLoc)
    }

    private fun extractInsertSessionDelta(
        startBuffer: String,
        startLocation: Int,
        endBuffer: String,
        endLocation: Int,
    ): Triple<Int, Int, String> {
        if (startBuffer == endBuffer) {
            return Triple(0, 0, "")
        }
        val safeStart = startLocation.coerceIn(0, startBuffer.length)
        val safeEnd = endLocation.coerceIn(0, endBuffer.length)
        if (startBuffer.substring(safeStart) == endBuffer.substring(safeEnd)) {
            val maxPrefix = minOf(safeStart, safeEnd)
            val commonPrefix = alignedCommonPrefixLength(startBuffer, endBuffer, maxPrefix)
            val deletedBefore = codePointCount(startBuffer, commonPrefix, safeStart)
            val inserted = endBuffer.substring(commonPrefix, safeEnd)
            return Triple(deletedBefore, 0, inserted)
        }
        val maxPrefix = minOf(safeStart, safeEnd)
        val commonPrefix = alignedCommonPrefixLength(startBuffer, endBuffer, maxPrefix)
        val remainingLimit = minOf(startBuffer.length - commonPrefix, endBuffer.length - commonPrefix)
        val commonSuffix = alignedCommonSuffixLength(startBuffer, endBuffer, remainingLimit)
        val startChangedEnd = startBuffer.length - commonSuffix
        val deletedBefore = codePointCount(startBuffer, commonPrefix, maxOf(commonPrefix, safeStart))
        val deletedAfter = codePointCount(startBuffer, safeStart, maxOf(safeStart, startChangedEnd))
        val inserted = endBuffer.substring(
            commonPrefix,
            maxOf(commonPrefix, endBuffer.length - commonSuffix),
        )
        return Triple(deletedBefore, deletedAfter, inserted)
    }

    private fun alignedCommonPrefixLength(a: String, b: String, limit: Int): Int {
        var prefix = 0
        while (prefix < limit && a[prefix] == b[prefix]) {
            prefix += 1
        }
        if (prefix > 0 && prefix < a.length && Character.isLowSurrogate(a[prefix]) && Character.isHighSurrogate(a[prefix - 1])) {
            prefix -= 1
        }
        if (prefix > 0 && prefix < b.length && Character.isLowSurrogate(b[prefix]) && Character.isHighSurrogate(b[prefix - 1])) {
            prefix -= 1
        }
        return prefix
    }

    private fun alignedCommonSuffixLength(a: String, b: String, limit: Int): Int {
        var suffix = 0
        while (suffix < limit && a[a.length - 1 - suffix] == b[b.length - 1 - suffix]) {
            suffix += 1
        }
        if (suffix > 0) {
            val aStart = a.length - suffix
            val bStart = b.length - suffix
            if ((aStart > 0 && Character.isLowSurrogate(a[aStart]) && Character.isHighSurrogate(a[aStart - 1])) ||
                (bStart > 0 && Character.isLowSurrogate(b[bStart]) && Character.isHighSurrogate(b[bStart - 1]))
            ) {
                suffix -= 1
            }
        }
        return suffix
    }

    private fun codePointCount(text: String, start: Int, end: Int): Int {
        val safeStart = start.coerceIn(0, text.length)
        val safeEnd = end.coerceIn(safeStart, text.length)
        return Character.codePointCount(text, safeStart, safeEnd)
    }

    private fun inclusiveVisualRange(anchor: Int, head: Int, text: String): Pair<Int, Int> {
        val len = text.length
        val a = anchor.coerceIn(0, len)
        val h = head.coerceIn(0, len)
        val start = minOf(a, h)
        val endBase = maxOf(a, h)
        val end = if (endBase < len) advanceCodePoints(text, endBase, 1, len) else endBase
        return start to end
    }

    private fun linewiseVisualRange(anchor: Int, head: Int, text: String): Pair<Int, Int> {
        val len = text.length
        val lo = minOf(anchor, head).coerceIn(0, len)
        val hi = maxOf(anchor, head).coerceIn(0, len)
        val start = lineStartIndex(text, lo)
        val hiEnd = lineEndIndex(text, hi)
        val end = if (hiEnd < len && text[hiEnd] == '\n') hiEnd + 1 else hiEnd
        return start to end
    }

    private fun countLinesInRange(text: String, start: Int, end: Int): Int {
        if (end <= start) return 1
        var lines = 1
        val limit = if (text[end - 1] == '\n') end - 1 else end
        for (i in start until limit) {
            if (text[i] == '\n') {
                lines += 1
            }
        }
        return lines
    }

    private fun resolveVisualRepeatRange(
        text: String,
        cursor: Int,
        visual: VisualRepeatSelection,
    ): Triple<Int, Int, Boolean>? {
        val clamped = cursor.coerceIn(0, text.length)
        return when (visual.mode) {
            VisualRepeatMode.LINEWISE -> {
                if (text.isEmpty()) return null
                val (lineStart, lineEnd) = lineSpanRange(text, clamped, visual.spanCount.coerceAtLeast(1))
                Triple(lineStart, lineEnd, true)
            }
            VisualRepeatMode.CHARWISE -> {
                val ceiling = if (visual.crossesLines) text.length else lineEndIndex(text, clamped)
                val end = advanceCodePoints(text, clamped, visual.spanCount.coerceAtLeast(1), ceiling)
                if (end <= clamped) null else Triple(clamped, end, false)
            }
        }
    }

    private fun lineSpanRange(text: String, cursor: Int, lineCount: Int): Pair<Int, Int> {
        val start = lineStartIndex(text, cursor)
        var end = lineEndIndex(text, start)
        if (end < text.length && text[end] == '\n') {
            end += 1
        }
        for (i in 1 until lineCount) {
            if (end >= text.length) break
            val nextEnd = lineEndIndex(text, end)
            end = if (nextEnd < text.length && text[nextEnd] == '\n') nextEnd + 1 else nextEnd
        }
        return start to end
    }

    private fun resolveTextObjectRange(
        obj: FfiVimTextObject,
        text: String,
        cursor: Int,
        count: Int,
    ): Pair<Int, Int>? {
        val clamped = cursor.coerceIn(0, text.length)
        val around = obj.scope == FfiTextObjectScope.AROUND
        return when (obj.kind) {
            FfiTextObjectKind.WORD, FfiTextObjectKind.BIG_WORD -> {
                if (clamped >= text.length) return null
                val bigWord = obj.kind == FfiTextObjectKind.BIG_WORD
                val cls = classifyWordChar(Character.codePointAt(text, clamped), bigWord)
                var start = clamped
                while (start > 0) {
                    val prevCp = Character.codePointBefore(text, start)
                    if (classifyWordChar(prevCp, bigWord) != cls) break
                    start -= Character.charCount(prevCp)
                }
                var end = advanceCodePoints(text, clamped, 1, text.length)
                var remaining = (count - 1).coerceAtLeast(0)
                while (end < text.length) {
                    val cp = Character.codePointAt(text, end)
                    if (classifyWordChar(cp, bigWord) == cls) {
                        end += Character.charCount(cp)
                    } else if (remaining > 0) {
                        while (end < text.length && classifyWordChar(Character.codePointAt(text, end), bigWord) == 0) {
                            end += Character.charCount(Character.codePointAt(text, end))
                        }
                        if (end < text.length) {
                            val nextCls = classifyWordChar(Character.codePointAt(text, end), bigWord)
                            while (end < text.length && classifyWordChar(Character.codePointAt(text, end), bigWord) == nextCls) {
                                end += Character.charCount(Character.codePointAt(text, end))
                            }
                        }
                        remaining -= 1
                    } else {
                        break
                    }
                }
                if (around) {
                    var trailing = end
                    while (trailing < text.length && (text[trailing] == ' ' || text[trailing] == '\t')) {
                        trailing += 1
                    }
                    if (trailing > end) {
                        end = trailing
                    } else {
                        while (start > 0 && (text[start - 1] == ' ' || text[start - 1] == '\t')) {
                            start -= 1
                        }
                    }
                }
                start to end
            }
            FfiTextObjectKind.PARENS -> enclosingDelimiterRange(text, clamped, '(', ')', around)
            FfiTextObjectKind.BRACKETS -> enclosingDelimiterRange(text, clamped, '[', ']', around)
            FfiTextObjectKind.BRACES -> enclosingDelimiterRange(text, clamped, '{', '}', around)
            FfiTextObjectKind.ANGLE_BRACKETS -> enclosingDelimiterRange(text, clamped, '<', '>', around)
            FfiTextObjectKind.SINGLE_QUOTE -> enclosingQuoteRange(text, clamped, '\'', around)
            FfiTextObjectKind.DOUBLE_QUOTE -> enclosingQuoteRange(text, clamped, '"', around)
            FfiTextObjectKind.BACKTICK -> enclosingQuoteRange(text, clamped, '`', around)
            FfiTextObjectKind.PARAGRAPH -> paragraphObjectRange(text, clamped, around)
            FfiTextObjectKind.SENTENCE -> sentenceObjectRange(text, clamped, around)
        }
    }

    private fun enclosingDelimiterRange(
        text: String,
        loc: Int,
        open: Char,
        close: Char,
        around: Boolean,
    ): Pair<Int, Int>? {
        if (text.isEmpty()) return null
        var depth = 0
        var openPos: Int? = null
        var i = loc.coerceAtMost(text.length - 1)
        while (i >= 0) {
            val ch = text[i]
            if (ch == close && i != loc) {
                depth += 1
            } else if (ch == open) {
                if (depth == 0) {
                    openPos = i
                    break
                }
                depth -= 1
            }
            i -= 1
        }
        val start = openPos ?: run {
            val lineEnd = lineEndIndex(text, loc)
            val forward = text.indexOf(open, loc)
            if (forward >= 0 && forward < lineEnd) forward else return null
        }
        depth = 0
        var j = start + 1
        while (j < text.length) {
            val ch = text[j]
            if (ch == open) {
                depth += 1
            } else if (ch == close) {
                if (depth == 0) {
                    val rStart = if (around) start else start + 1
                    val rEnd = if (around) j + 1 else j
                    return rStart to rEnd.coerceAtLeast(rStart)
                }
                depth -= 1
            }
            j += 1
        }
        return null
    }

    private fun enclosingQuoteRange(
        text: String,
        loc: Int,
        quote: Char,
        around: Boolean,
    ): Pair<Int, Int>? {
        val lineStart = lineStartIndex(text, loc)
        val lineEnd = lineEndIndex(text, loc)
        val positions = mutableListOf<Int>()
        for (i in lineStart until lineEnd) {
            if (text[i] == quote) {
                positions.add(i)
            }
        }
        var pairIdx = 0
        while (pairIdx + 1 < positions.size) {
            val first = positions[pairIdx]
            val second = positions[pairIdx + 1]
            if (loc <= second) {
                val rStart = if (around) first else first + 1
                val rEnd = if (around) second + 1 else second
                return rStart to rEnd.coerceAtLeast(rStart)
            }
            pairIdx += 2
        }
        return null
    }

    private fun paragraphObjectRange(text: String, loc: Int, around: Boolean): Pair<Int, Int>? {
        if (text.isEmpty()) return null
        var start = lineStartIndex(text, loc)
        while (start > 0 && !isBlankLine(text, start - 1)) {
            start = lineStartIndex(text, start - 1)
        }
        var end = lineEndIndex(text, loc).let { if (it < text.length && text[it] == '\n') it + 1 else it }
        while (end < text.length && !isBlankLine(text, end)) {
            val nextEnd = lineEndIndex(text, end)
            end = if (nextEnd < text.length && text[nextEnd] == '\n') nextEnd + 1 else nextEnd
        }
        if (around) {
            while (end < text.length && isBlankLine(text, end)) {
                val nextEnd = lineEndIndex(text, end)
                end = if (nextEnd < text.length && text[nextEnd] == '\n') nextEnd + 1 else nextEnd
            }
        }
        return start to end.coerceAtLeast(start)
    }

    private fun sentenceObjectRange(text: String, loc: Int, around: Boolean): Pair<Int, Int>? {
        if (text.isEmpty()) return null
        fun isSentenceEnd(ch: Char): Boolean = ch == '.' || ch == '!' || ch == '?'
        var start = loc
        while (start > 0 && !isSentenceEnd(text[start - 1])) {
            start -= 1
        }
        while (start < text.length && (text[start] == ' ' || text[start] == '\n')) {
            start += 1
        }
        var end = loc
        while (end < text.length && !isSentenceEnd(text[end])) {
            end += 1
        }
        if (end < text.length) {
            end += 1
        }
        if (around) {
            while (end < text.length && text[end] == ' ') {
                end += 1
            }
        }
        return minOf(start, end) to maxOf(start, end)
    }

    private fun isBlankLine(text: String, probe: Int): Boolean {
        val start = lineStartIndex(text, probe)
        val end = lineEndIndex(text, probe)
        for (i in start until end) {
            if (text[i] != ' ' && text[i] != '\t') {
                return false
            }
        }
        return true
    }

    private fun moveParagraph(text: String, cursor: Int, forward: Boolean, count: Int): Int {
        var pos = cursor.coerceIn(0, text.length)
        for (i in 0 until count) {
            if (forward) {
                while (pos < text.length && isBlankLine(text, pos)) {
                    val lineEnd = lineEndIndex(text, pos)
                    pos = if (lineEnd < text.length) lineEnd + 1 else text.length
                }
                while (pos < text.length && !isBlankLine(text, pos)) {
                    val lineEnd = lineEndIndex(text, pos)
                    pos = if (lineEnd < text.length) lineEnd + 1 else text.length
                }
            } else {
                while (pos > 0 && isBlankLine(text, pos)) {
                    val lineStart = lineStartIndex(text, pos)
                    if (lineStart == 0) {
                        pos = 0
                        break
                    }
                    pos = lineStartIndex(text, lineStart - 1)
                }
                while (pos > 0 && !isBlankLine(text, pos)) {
                    val lineStart = lineStartIndex(text, pos)
                    if (lineStart == 0) {
                        pos = 0
                        break
                    }
                    val prevStart = lineStartIndex(text, lineStart - 1)
                    pos = prevStart
                    if (isBlankLine(text, prevStart)) {
                        break
                    }
                }
            }
        }
        return pos
    }

    private fun findCharOnLine(
        text: String,
        cursor: Int,
        ch: String,
        forward: Boolean,
        till: Boolean,
        count: Int,
        skipAdjacent: Boolean = false,
    ): Int? {
        if (ch.isEmpty() || text.isEmpty()) {
            return null
        }
        val targetCp = Character.codePointAt(ch, 0)
        val lineStart = lineStartIndex(text, cursor)
        val lineEnd = lineEndIndex(text, cursor)
        var remaining = count
        if (forward) {
            var pos = advanceCodePoints(text, cursor, 1, lineEnd)
            if (till && skipAdjacent && pos < lineEnd && Character.codePointAt(text, pos) == targetCp) {
                pos = advanceCodePoints(text, pos, 1, lineEnd)
            }
            while (pos < lineEnd) {
                val cp = Character.codePointAt(text, pos)
                if (cp == targetCp) {
                    remaining -= 1
                    if (remaining == 0) {
                        return if (till) retreatCodePoints(text, pos, 1, lineStart) else pos
                    }
                }
                pos += Character.charCount(cp)
            }
        } else {
            var pos = cursor
            if (till && skipAdjacent && pos > lineStart) {
                val prevCp = Character.codePointBefore(text, pos)
                if (prevCp == targetCp) {
                    pos -= Character.charCount(prevCp)
                }
            }
            while (pos > lineStart) {
                val prevCp = Character.codePointBefore(text, pos)
                val charStart = pos - Character.charCount(prevCp)
                if (prevCp == targetCp) {
                    remaining -= 1
                    if (remaining == 0) {
                        return if (till) advanceCodePoints(text, charStart, 1, lineEnd) else charStart
                    }
                }
                pos = charStart
            }
        }
        return null
    }

    private fun findMatchingBracket(text: String, cursor: Int): Int? {
        if (text.isEmpty() || cursor >= text.length) {
            return null
        }
        val lineEnd = lineEndIndex(text, cursor)
        var scan = cursor
        var openCh = '\u0000'
        var closeCh = '\u0000'
        var isForward = true
        var found = false
        while (scan < lineEnd) {
            val ch = text[scan]
            val pair = when (ch) {
                '(' -> Triple('(', ')', true)
                ')' -> Triple('(', ')', false)
                '[' -> Triple('[', ']', true)
                ']' -> Triple('[', ']', false)
                '{' -> Triple('{', '}', true)
                '}' -> Triple('{', '}', false)
                '<' -> Triple('<', '>', true)
                '>' -> Triple('<', '>', false)
                else -> null
            }
            if (pair != null) {
                openCh = pair.first
                closeCh = pair.second
                isForward = pair.third
                found = true
                break
            }
            scan += 1
        }
        if (!found) {
            return null
        }
        var depth = 0
        if (isForward) {
            for (i in scan until text.length) {
                when (text[i]) {
                    openCh -> depth += 1
                    closeCh -> {
                        depth -= 1
                        if (depth == 0) return i
                    }
                }
            }
        } else {
            for (i in scan downTo 0) {
                when (text[i]) {
                    closeCh -> depth += 1
                    openCh -> {
                        depth -= 1
                        if (depth == 0) return i
                    }
                }
            }
        }
        return null
    }

    private fun moveVertical(text: String, cursor: Int, deltaLines: Int): Int {
        val currentStart = lineStartIndex(text, cursor)
        val column = cursor - currentStart
        var lineStart = currentStart
        if (deltaLines > 0) {
            for (i in 0 until deltaLines) {
                val lineEnd = lineEndIndex(text, lineStart)
                if (lineEnd >= text.length) break
                lineStart = lineEnd + 1
            }
        } else if (deltaLines < 0) {
            for (i in 0 until (-deltaLines)) {
                if (lineStart == 0) break
                lineStart = lineStartIndex(text, lineStart - 1)
            }
        }
        val targetEnd = lineEndIndex(text, lineStart)
        return (lineStart + column).coerceAtMost(targetEnd)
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

    private inline fun repeatIndexTransform(
        text: String,
        initial: Int,
        count: Int,
        step: (Int) -> Int,
    ): Int {
        var current = initial.coerceIn(0, text.length)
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

    private fun classifyWordChar(cp: Int, bigWord: Boolean): Int {
        if (Character.isWhitespace(cp)) return 0
        if (bigWord) return 1
        return if (isWordCodePoint(cp)) 1 else 2
    }

    private fun moveWordForward(text: String, cursor: Int, bigWord: Boolean): Int {
        val len = text.length
        var i = cursor.coerceIn(0, len)
        if (i >= len) return len
        val firstCp = Character.codePointAt(text, i)
        if (bigWord) {
            while (i < len) {
                val cp = Character.codePointAt(text, i)
                if (Character.isWhitespace(cp)) break
                i += Character.charCount(cp)
            }
        } else if (isWordCodePoint(firstCp)) {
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

    private fun moveWordBackward(text: String, cursor: Int, bigWord: Boolean): Int {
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
        if (bigWord) {
            if (!Character.isWhitespace(cp)) {
                while (i > 0) {
                    val prevCp = Character.codePointBefore(text, i)
                    if (Character.isWhitespace(prevCp)) break
                    i -= Character.charCount(prevCp)
                }
            }
        } else if (isWordCodePoint(cp)) {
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

    private fun moveWordEnd(text: String, cursor: Int, bigWord: Boolean): Int {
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
        if (bigWord) {
            if (!Character.isWhitespace(startCp)) {
                while (i < lastCpStart) {
                    val nextIdx = i + Character.charCount(Character.codePointAt(text, i))
                    if (nextIdx >= len) break
                    val nextCp = Character.codePointAt(text, nextIdx)
                    if (Character.isWhitespace(nextCp)) break
                    i = nextIdx
                }
            }
        } else if (isWordCodePoint(startCp)) {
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

    companion object {
        private const val MAX_UNDO_HISTORY = 200
        private const val MAX_EMACS_MARK_RING = 16
        private const val MAX_EMACS_KILL_RING = 60

        private val repeatableExternalCommands = setOf(
            "vim.search_next",
            "vim.search_prev",
        )

        private val simpleEditAndModeCommands = setOf(
            "emacs.kill_line",
            "emacs.set_mark",
            "emacs.exchange_point_and_mark",
            "emacs.pop_mark",
            "emacs.kill_region",
            "emacs.copy_region",
            "emacs.yank",
            "emacs.yank_pop",
            "emacs.scroll_up",
            "emacs.scroll_down",
            "emacs.recenter",
            "emacs.keyboard_quit",
            "vim.delete_char",
            "emacs.delete_forward_char",
            "editor.delete_forward",
            "vim.delete_char_backward",
            "editor.delete_backward",
            "vim.delete_to_line_end",
            "vim.change_to_line_end",
            "vim.replace_char",
            "vim.put_after",
            "vim.put_before",
            "vim.join_lines",
            "vim.enter_insert",
            "vim.enter_insert_after",
            "vim.enter_insert_line_start",
            "vim.enter_insert_line_end",
            "vim.open_line_below",
            "vim.open_line_above",
            "editor.select_all",
            "editor.copy",
            "editor.cut",
            "editor.paste",
            "editor.insert_newline",
            "editor.page_up",
            "editor.page_down",
            "editor.toggle_bold",
            "editor.toggle_italic",
            "editor.toggle_code",
            "editor.insert_link",
            "editor.indent",
            "editor.outdent",
        )
    }
}

internal object KeymapInvocationDispatcher {
    data class ApplyOutcome(
        val state: TextBufferState,
        val handled: Boolean,
        val patches: List<EditorTextPatch> = emptyList(),
    )

    fun dispatch(
        initialState: TextBufferState,
        result: KeymapInterceptResult,
        onExecuteCommand: (String) -> Unit = {},
    ): TextBufferState {
        return KeymapInvocationSession().dispatch(
            initialState = initialState,
            result = result,
            retreatOnLeaveInsert = false,
            onExecuteCommand = onExecuteCommand,
        )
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
        KeymapInvocationSession().dispatchResultWithOutcome(
            readState = readState,
            result = result,
            retreatOnLeaveInsert = false,
            applyOutcome = applyOutcome,
            onExecuteCommand = onExecuteCommand,
        )
    }

    fun applyInvocation(state: TextBufferState, invocation: FfiCommandInvocation): ApplyOutcome {
        return KeymapInvocationSession().applyInvocation(
            state = state,
            invocation = invocation,
            retreatOnLeaveInsert = false,
        )
    }
}

internal class KeyboardQuitSignalTracker(
    private var lastHandledToken: Long = 0L,
) {
    fun consumeIfChanged(
        token: Long,
        session: KeymapInvocationSession,
        readState: () -> TextBufferState,
        applyState: (TextBufferState, List<EditorTextPatch>) -> Unit = { _, _ -> },
    ): Boolean {
        if (token <= 0L || token == lastHandledToken) {
            return false
        }
        lastHandledToken = token
        val current = readState()
        val outcome = session.applyKeyboardQuit(current)
        if (outcome.state != current) {
            applyState(outcome.state, outcome.patches)
        }
        return true
    }
}

internal data class ExternalEditCoordinates(
    val editStart: Int,
    val deletedLength: Int,
    val insertedLength: Int,
)

internal data class PendingExternalEdit(
    val before: TextBufferState,
    val coordinates: ExternalEditCoordinates,
)

internal class ExternalEditTracker {
    private var pendingBefore: TextBufferState? = null
    private var pendingCoordinates: ExternalEditCoordinates? = null

    fun onBeforeTextChanged(
        text: CharSequence?,
        selectionStart: Int,
        selectionEnd: Int,
        start: Int,
        count: Int,
        after: Int,
        isBlocked: Boolean,
    ) {
        if (!isBlocked && text != null) {
            val selA = selectionStart.coerceIn(0, text.length)
            val selB = selectionEnd.coerceIn(0, text.length)
            pendingBefore = TextBufferState(
                text = text.toString(),
                cursor = minOf(selA, selB),
                selectionEnd = maxOf(selA, selB),
            )
            pendingCoordinates = ExternalEditCoordinates(
                editStart = start,
                deletedLength = count,
                insertedLength = after,
            )
        } else {
            clear()
        }
    }

    fun onTextChanged(
        start: Int,
        before: Int,
        count: Int,
        isBlocked: Boolean,
    ) {
        if (!isBlocked && pendingBefore != null) {
            pendingCoordinates = ExternalEditCoordinates(
                editStart = start,
                deletedLength = before,
                insertedLength = count,
            )
        } else {
            pendingCoordinates = null
        }
    }

    fun consumePendingEdit(): PendingExternalEdit? {
        val before = pendingBefore
        val coordinates = pendingCoordinates
        clear()
        if (before == null || coordinates == null) {
            return null
        }
        return PendingExternalEdit(before = before, coordinates = coordinates)
    }

    fun clear() {
        pendingBefore = null
        pendingCoordinates = null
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
    var onUserBufferEdit: ((TextBufferState, TextBufferState, Int, Int, Int) -> Unit)? = null
    var onSelectionUpdate: ((Int, Int) -> Unit)? = null
    var onScrollUpdate: ((Int) -> Unit)? = null
    var onHardwareKey: ((HardwareKeyInput, Boolean) -> Boolean)? = null
    private val externalEditTracker = ExternalEditTracker()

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
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {
                externalEditTracker.onBeforeTextChanged(
                    text = s,
                    selectionStart = selectionStart,
                    selectionEnd = selectionEnd,
                    start = start,
                    count = count,
                    after = after,
                    isBlocked = isApplyingExternalState || isReadOnlyMode,
                )
            }

            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {
                externalEditTracker.onTextChanged(
                    start = start,
                    before = before,
                    count = count,
                    isBlocked = isApplyingExternalState || isReadOnlyMode,
                )
            }

            override fun afterTextChanged(s: Editable?) {
                val editable = s ?: return
                val pending = externalEditTracker.consumePendingEdit()
                val comp = readComposingRange(editable)
                imeGuard.updateObservedComposition(comp?.first, comp?.second, editable.length)
                if (!isApplyingExternalState) {
                    applyMarkdownDecorations(editable, comp)
                }
                if (!isApplyingExternalState && !isReadOnlyMode) {
                    val selStart = selectionStart.coerceIn(0, editable.length)
                    val selEnd = selectionEnd.coerceIn(0, editable.length)
                    val currentText = editable.toString()
                    if (pending != null && pending.before.text != currentText) {
                        onUserBufferEdit?.invoke(
                            pending.before,
                            TextBufferState(
                                text = currentText,
                                cursor = minOf(selStart, selEnd),
                                selectionEnd = maxOf(selStart, selEnd),
                            ),
                            pending.coordinates.editStart,
                            pending.coordinates.deletedLength,
                            pending.coordinates.insertedLength,
                        )
                    }
                    onDraftChange?.invoke(
                        currentText,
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
    keyboardQuitToken: Long = 0L,
) {
    val context = LocalContext.current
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
    val session = remember(context) {
        KeymapInvocationSession(
            AndroidEditorCommandHost(context = context) { editTextRef },
        )
    }
    val keyboardQuitTracker = remember(session) { KeyboardQuitSignalTracker(keyboardQuitToken) }

    LaunchedEffect(draft.itemId, draft.detailSyncToken) {
        session.resetDocumentState()
    }

    LaunchedEffect(session, keyboardQuitToken) {
        val consumed = keyboardQuitTracker.consumeIfChanged(
            token = keyboardQuitToken,
            session = session,
            readState = {
                val view = editTextRef
                if (view != null) {
                    val selA = view.selectionStart.coerceAtLeast(0)
                    val selB = view.selectionEnd.coerceAtLeast(0)
                    TextBufferState(
                        text = view.text?.toString().orEmpty(),
                        cursor = minOf(selA, selB),
                        selectionEnd = maxOf(selA, selB),
                    )
                } else {
                    TextBufferState(
                        text = draft.content,
                        cursor = minOf(draft.selectionStart, draft.selectionEnd),
                        selectionEnd = maxOf(draft.selectionStart, draft.selectionEnd),
                    )
                }
            },
            applyState = { nextState, patches ->
                editTextRef?.applyBufferEdit(nextState, patches)
            },
        )
        if (consumed && keymapBridge.keymapMode == FfiKeymapMode.EMACS && keymapBridge.pendingHint != null) {
            val quitResult = keymapBridge.processKey(
                HardwareKeyInput("g", ctrl = true),
                hasActiveComposition = false,
            )
            vimModeBadge = quitResult.vimMode
            pendingHint = quitResult.pendingHint
            commandBuffer = quitResult.commandBuffer
        }
    }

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
                    view.onUserBufferEdit = if (draft.isReadOnly) null else { before, after, editStart, deletedLength, insertedLength ->
                        session.recordExternalEdit(
                            before = before,
                            after = after,
                            editStart = editStart,
                            deletedLength = deletedLength,
                            insertedLength = insertedLength,
                        )
                    }
                    view.onSelectionUpdate = onSelectionChange
                    view.onScrollUpdate = onScrollChanged
                    view.onHardwareKey = if (draft.isReadOnly) {
                        null
                    } else {
                        { keyInput, hasActiveComp ->
                            val previousVimMode = keymapBridge.vimMode
                            val result = keymapBridge.processKey(keyInput, hasActiveComp)
                            vimModeBadge = result.vimMode
                            pendingHint = result.pendingHint
                            commandBuffer = result.commandBuffer
                            session.dispatchResultWithOutcome(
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
                                previousVimMode = previousVimMode,
                                keymapMode = keymapBridge.keymapMode,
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

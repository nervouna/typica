package io.damao.typica.editor

import android.view.KeyEvent
import uniffi.typica_ffi.FfiCommandInvocation
import uniffi.typica_ffi.FfiImeSignal
import uniffi.typica_ffi.FfiKeyModifiers
import uniffi.typica_ffi.FfiKeymapEngine
import uniffi.typica_ffi.FfiKeymapMode
import uniffi.typica_ffi.FfiKeymapOutput
import uniffi.typica_ffi.FfiVimMode

data class HardwareKeyInput(
    val key: String,
    val ctrl: Boolean = false,
    val alt: Boolean = false,
    val shift: Boolean = false,
    val meta: Boolean = false,
) {
    val modifiers: FfiKeyModifiers
        get() = FfiKeyModifiers(ctrl = ctrl, alt = alt, shift = shift, meta = meta)

    companion object {
        fun fromAndroidKeyEvent(event: KeyEvent): HardwareKeyInput? {
            if (event.action != KeyEvent.ACTION_DOWN) {
                return null
            }
            val ctrl = event.isCtrlPressed
            val alt = event.isAltPressed
            val shift = event.isShiftPressed
            val meta = event.isMetaPressed
            val mappedSpecial = when (event.keyCode) {
                KeyEvent.KEYCODE_ESCAPE -> "escape"
                KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> "enter"
                KeyEvent.KEYCODE_TAB -> "tab"
                KeyEvent.KEYCODE_DEL -> "backspace"
                KeyEvent.KEYCODE_FORWARD_DEL -> "delete"
                KeyEvent.KEYCODE_SPACE -> "space"
                KeyEvent.KEYCODE_DPAD_LEFT -> "left"
                KeyEvent.KEYCODE_DPAD_RIGHT -> "right"
                KeyEvent.KEYCODE_DPAD_UP -> "up"
                KeyEvent.KEYCODE_DPAD_DOWN -> "down"
                KeyEvent.KEYCODE_MOVE_HOME -> "home"
                KeyEvent.KEYCODE_MOVE_END -> "end"
                KeyEvent.KEYCODE_PAGE_UP -> "pageup"
                KeyEvent.KEYCODE_PAGE_DOWN -> "pagedown"
                KeyEvent.KEYCODE_F1 -> "f1"
                KeyEvent.KEYCODE_F2 -> "f2"
                KeyEvent.KEYCODE_F3 -> "f3"
                KeyEvent.KEYCODE_F4 -> "f4"
                KeyEvent.KEYCODE_F5 -> "f5"
                KeyEvent.KEYCODE_F6 -> "f6"
                KeyEvent.KEYCODE_F7 -> "f7"
                KeyEvent.KEYCODE_F8 -> "f8"
                KeyEvent.KEYCODE_F9 -> "f9"
                KeyEvent.KEYCODE_F10 -> "f10"
                KeyEvent.KEYCODE_F11 -> "f11"
                KeyEvent.KEYCODE_F12 -> "f12"
                else -> null
            }
            if (mappedSpecial != null) {
                return HardwareKeyInput(key = mappedSpecial, ctrl = ctrl, alt = alt, shift = shift, meta = meta)
            }
            val unicode = if (ctrl || alt || meta) {
                event.getUnicodeChar(0)
            } else {
                event.unicodeChar
            }
            if (unicode >= 0x20 && unicode != 0x7F) {
                val ch = String(Character.toChars(unicode))
                val keyName = if (ch == " ") "space" else ch
                return HardwareKeyInput(key = keyName, ctrl = ctrl, alt = alt, shift = shift, meta = meta)
            }
            return null
        }
    }
}

data class KeymapInterceptResult(
    val consumed: Boolean,
    val commands: List<String>,
    val invocations: List<FfiCommandInvocation>,
    val pendingHint: String?,
    val imeSignal: FfiImeSignal?,
    val vimMode: FfiVimMode,
    val commandBuffer: String,
) {
    companion object {
        fun passThrough(vimMode: FfiVimMode, commandBuffer: String): KeymapInterceptResult {
            return KeymapInterceptResult(
                consumed = false,
                commands = emptyList(),
                invocations = emptyList(),
                pendingHint = null,
                imeSignal = null,
                vimMode = vimMode,
                commandBuffer = commandBuffer,
            )
        }

        fun fromFfi(output: FfiKeymapOutput): KeymapInterceptResult {
            return KeymapInterceptResult(
                consumed = output.consumed,
                commands = output.commands,
                invocations = output.invocations,
                pendingHint = output.pendingHint,
                imeSignal = output.imeSignal,
                vimMode = output.vimMode,
                commandBuffer = output.commandBuffer,
            )
        }
    }
}

class AndroidKeymapBridge(
    initialMode: FfiKeymapMode = FfiKeymapMode.DEFAULT,
    initialOverridesJson: String? = null,
) : AutoCloseable {
    private val engine = FfiKeymapEngine(initialMode)

    var keymapMode: FfiKeymapMode = initialMode
        private set
    var overridesJson: String? = null
        private set
    var overridesAreLocallyApproved: Boolean = false
        private set
    var vimMode: FfiVimMode = engine.vimMode()
        private set
    var pendingHint: String? = null
        private set
    var commandBuffer: String = engine.commandBuffer()
        private set
    var preferredAsciiIme: Boolean = initialMode == FfiKeymapMode.VIM && vimMode != FfiVimMode.INSERT
        private set

    init {
        if (initialOverridesJson != null) {
            applyOverridesJson(initialOverridesJson)
        }
    }

    fun setMode(mode: FfiKeymapMode) {
        if (keymapMode == mode) {
            return
        }
        engine.setMode(mode)
        keymapMode = mode
        vimMode = engine.vimMode()
        pendingHint = null
        commandBuffer = engine.commandBuffer()
        preferredAsciiIme = mode == FfiKeymapMode.VIM && vimMode != FfiVimMode.INSERT
    }

    fun setOverridesJson(json: String) {
        engine.setOverridesJson(json)
        overridesJson = normalizeOverridesJson(json)
        overridesAreLocallyApproved = true
    }

    fun setRemoteOverridesJson(json: String, locallyApproved: Boolean) {
        engine.setRemoteOverridesJson(json, locallyApproved)
        overridesJson = normalizeOverridesJson(json)
        overridesAreLocallyApproved = locallyApproved
    }

    fun applyOverridesJson(json: String?) {
        val normalized = normalizeOverridesJson(json)
        if (normalized != null) {
            if (normalized == overridesJson && overridesAreLocallyApproved) {
                return
            }
            engine.setOverridesJson(normalized)
            overridesJson = normalized
            overridesAreLocallyApproved = true
        } else {
            if (overridesJson == null) {
                return
            }
            engine.setOverridesJson(EMPTY_OVERRIDES_JSON)
            overridesJson = null
            overridesAreLocallyApproved = false
        }
    }

    fun applyRemoteOverridesJson(json: String?, locallyApproved: Boolean) {
        val normalized = normalizeOverridesJson(json)
        if (normalized != null) {
            if (normalized == overridesJson && overridesAreLocallyApproved == locallyApproved) {
                return
            }
            engine.setRemoteOverridesJson(normalized, locallyApproved)
            overridesJson = normalized
            overridesAreLocallyApproved = locallyApproved
        } else {
            if (overridesJson == null) {
                return
            }
            engine.setRemoteOverridesJson(EMPTY_OVERRIDES_JSON, locallyApproved)
            overridesJson = null
            overridesAreLocallyApproved = false
        }
    }

    fun applyConfig(mode: FfiKeymapMode, overridesJson: String?) {
        setMode(mode)
        applyOverridesJson(overridesJson)
    }

    fun applyConfig(mode: FfiKeymapMode, overridesJson: String?, locallyApproved: Boolean) {
        setMode(mode)
        applyRemoteOverridesJson(overridesJson, locallyApproved)
    }

    companion object {
        private const val EMPTY_OVERRIDES_JSON = "{\"version\":1}"

        fun normalizeOverridesJson(raw: String?): String? {
            val trimmed = raw?.trim()?.takeIf { it.isNotEmpty() && it != "null" } ?: return null
            return if (trimmed == EMPTY_OVERRIDES_JSON) null else trimmed
        }
    }

    fun processKey(
        input: HardwareKeyInput,
        hasActiveComposition: Boolean,
    ): KeymapInterceptResult {
        if (hasActiveComposition) {
            return KeymapInterceptResult.passThrough(vimMode = vimMode, commandBuffer = commandBuffer)
        }
        val output = engine.processKey(input.key, input.modifiers)
        vimMode = output.vimMode
        pendingHint = output.pendingHint
        commandBuffer = output.commandBuffer
        when (output.imeSignal) {
            FfiImeSignal.SWITCH_TO_ASCII_AND_SAVE -> preferredAsciiIme = true
            FfiImeSignal.RESTORE_SAVED_INPUT_SOURCE -> preferredAsciiIme = false
            null -> {}
        }
        return KeymapInterceptResult.fromFfi(output)
    }

    override fun close() {
        engine.close()
    }
}

data class TextBufferState(
    val text: String,
    val cursor: Int,
    val selectionEnd: Int = cursor,
) {
    fun collapseTo(nextCursor: Int): TextBufferState {
        val clamped = nextCursor.coerceIn(0, text.length)
        return copy(cursor = clamped, selectionEnd = clamped)
    }
}

object TextBufferCommandApplier {
    fun applyAll(state: TextBufferState, commands: List<String>): TextBufferState {
        return commands.fold(state) { acc, cmd -> apply(acc, cmd) }
    }

    fun apply(state: TextBufferState, commandId: String): TextBufferState {
        val text = state.text
        val len = text.length
        val cursor = state.cursor.coerceIn(0, len)
        return when (commandId) {
            "emacs.move_forward_char", "vim.move_right", "editor.move_right" ->
                state.collapseTo((cursor + 1).coerceAtMost(len))
            "emacs.move_backward_char", "vim.move_left", "editor.move_left" ->
                state.collapseTo((cursor - 1).coerceAtLeast(0))
            "emacs.move_line_start", "vim.move_line_start", "editor.move_line_start" -> {
                val lineStart = text.lastIndexOf('\n', (cursor - 1).coerceAtLeast(0)).let { if (it < 0) 0 else it + 1 }
                state.collapseTo(if (cursor == 0) 0 else lineStart)
            }
            "emacs.move_line_end", "vim.move_line_end", "editor.move_line_end" -> {
                val lineEnd = text.indexOf('\n', cursor).let { if (it < 0) len else it }
                state.collapseTo(lineEnd)
            }
            "emacs.move_next_line", "vim.move_down", "editor.move_down" ->
                moveVertical(text, cursor, 1)
            "emacs.move_prev_line", "vim.move_up", "editor.move_up" ->
                moveVertical(text, cursor, -1)
            "emacs.move_doc_start", "vim.move_doc_start", "editor.move_doc_start" ->
                state.collapseTo(0)
            "emacs.move_doc_end", "vim.move_doc_end", "editor.move_doc_end" ->
                state.collapseTo(len)
            "emacs.kill_line" -> {
                val lineEnd = text.indexOf('\n', cursor).let { if (it < 0) len else it }
                val updated = if (lineEnd == cursor && cursor < len && text[cursor] == '\n') {
                    text.removeRange(cursor, cursor + 1)
                } else {
                    text.removeRange(cursor, lineEnd)
                }
                TextBufferState(text = updated, cursor = cursor.coerceIn(0, updated.length))
            }
            "vim.delete_line" -> {
                val lineStart = if (cursor == 0) 0 else text.lastIndexOf('\n', cursor - 1).let { if (it < 0) 0 else it + 1 }
                val lineEnd = text.indexOf('\n', cursor).let { if (it < 0) len else it + 1 }
                val updated = text.removeRange(lineStart, lineEnd)
                TextBufferState(text = updated, cursor = lineStart.coerceIn(0, updated.length))
            }
            else -> state
        }
    }

    private fun moveVertical(text: String, cursor: Int, deltaLines: Int): TextBufferState {
        val len = text.length
        val currentStart = if (cursor == 0) 0 else text.lastIndexOf('\n', cursor - 1).let { if (it < 0) 0 else it + 1 }
        val column = cursor - currentStart
        return if (deltaLines > 0) {
            val currentEnd = text.indexOf('\n', cursor)
            if (currentEnd < 0) {
                TextBufferState(text, len)
            } else {
                val nextStart = currentEnd + 1
                val nextEnd = text.indexOf('\n', nextStart).let { if (it < 0) len else it }
                TextBufferState(text, (nextStart + column).coerceAtMost(nextEnd))
            }
        } else {
            if (currentStart == 0) {
                TextBufferState(text, 0)
            } else {
                val prevEnd = currentStart - 1
                val prevStart = if (prevEnd == 0) 0 else text.lastIndexOf('\n', prevEnd - 1).let { if (it < 0) 0 else it + 1 }
                TextBufferState(text, (prevStart + column).coerceAtMost(prevEnd))
            }
        }
    }
}

package io.damao.typica

import io.damao.typica.data.TypicaRepository
import io.damao.typica.editor.AndroidKeymapBridge
import io.damao.typica.editor.HardwareKeyInput
import io.damao.typica.editor.TextBufferState
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.ui.editor.InMemoryEditorCommandHost
import io.damao.typica.ui.editor.KeymapInvocationDispatcher
import io.damao.typica.ui.editor.KeymapInvocationSession
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.typica_ffi.FfiCommandInvocation
import uniffi.typica_ffi.FfiKeymapMode
import uniffi.typica_ffi.FfiVimMode

class VimVisualOperatorsAndExCommandTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun vimBigWordParagraphBracketAndFindMotionsWorkStandaloneAndWithOperators() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.VIM)
        val session = KeymapInvocationSession()
        try {
            var buffer = TextBufferState(text = "foo-bar baz_qux  end!", cursor = 0)

            fun sendKeys(vararg keys: HardwareKeyInput) {
                for (key in keys) {
                    val prevMode = bridge.vimMode
                    val res = bridge.processKey(key, hasActiveComposition = false)
                    buffer = session.dispatch(
                        initialState = buffer,
                        result = res,
                        previousVimMode = prevMode,
                        keymapMode = bridge.keymapMode,
                    )
                }
            }

            sendKeys(HardwareKeyInput("W", shift = true))
            assertEquals(8, buffer.cursor)
            sendKeys(HardwareKeyInput("E", shift = true))
            assertEquals(14, buffer.cursor)
            sendKeys(HardwareKeyInput("B", shift = true))
            assertEquals(8, buffer.cursor)
            sendKeys(HardwareKeyInput("B", shift = true))
            assertEquals(0, buffer.cursor)

            sendKeys(HardwareKeyInput("d"), HardwareKeyInput("W", shift = true))
            assertEquals("baz_qux  end!", buffer.text)
            assertEquals(0, buffer.cursor)

            buffer = TextBufferState(text = "foo-bar baz", cursor = 0)
            sendKeys(HardwareKeyInput("c"), HardwareKeyInput("W", shift = true))
            assertEquals(FfiVimMode.INSERT, bridge.vimMode)
            assertEquals(" baz", buffer.text)
            sendKeys(HardwareKeyInput("escape"))
            assertEquals(FfiVimMode.NORMAL, bridge.vimMode)

            buffer = TextBufferState(text = "alpha beta-gamma", cursor = 6)
            sendKeys(HardwareKeyInput("d"), HardwareKeyInput("E", shift = true))
            assertEquals("alpha ", buffer.text)

            buffer = TextBufferState(text = "one two-three four", cursor = 14)
            sendKeys(HardwareKeyInput("d"), HardwareKeyInput("B", shift = true))
            assertEquals("one four", buffer.text)
            assertEquals(4, buffer.cursor)

            buffer = TextBufferState(text = "p1a\np1b\n\np2a\np2b", cursor = 0)
            sendKeys(HardwareKeyInput("}"))
            assertEquals(8, buffer.cursor)
            sendKeys(HardwareKeyInput("}"))
            assertEquals(16, buffer.cursor)
            sendKeys(HardwareKeyInput("{"))
            assertEquals(8, buffer.cursor)
            sendKeys(HardwareKeyInput("{"))
            assertEquals(0, buffer.cursor)

            buffer = TextBufferState(text = "p1a\np1b\n\np2a\np2b", cursor = 0)
            sendKeys(HardwareKeyInput("d"), HardwareKeyInput("}"))
            assertEquals("p2a\np2b", buffer.text)
            assertEquals(0, buffer.cursor)

            buffer = TextBufferState(text = "p1a\n\np2a\np2b", cursor = 9)
            sendKeys(HardwareKeyInput("d"), HardwareKeyInput("{"))
            assertEquals("p1a\n", buffer.text)

            buffer = TextBufferState(text = "say (a [b] c) end", cursor = 4)
            sendKeys(HardwareKeyInput("%"))
            assertEquals(12, buffer.cursor)
            sendKeys(HardwareKeyInput("%"))
            assertEquals(4, buffer.cursor)

            sendKeys(HardwareKeyInput("d"), HardwareKeyInput("%"))
            assertEquals("say  end", buffer.text)
            assertEquals(4, buffer.cursor)

            buffer = TextBufferState(text = "abc", cursor = 0)
            sendKeys(HardwareKeyInput("d"), HardwareKeyInput("%"))
            assertEquals("abc", buffer.text)
            assertEquals(0, buffer.cursor)

            buffer = TextBufferState(text = "abacada", cursor = 0)
            sendKeys(HardwareKeyInput("f"), HardwareKeyInput("a"))
            assertEquals(2, buffer.cursor)
            sendKeys(HardwareKeyInput(";"))
            assertEquals(4, buffer.cursor)
            sendKeys(HardwareKeyInput(","))
            assertEquals(2, buffer.cursor)
            sendKeys(HardwareKeyInput("t"), HardwareKeyInput("d"))
            assertEquals(4, buffer.cursor)
            sendKeys(HardwareKeyInput("F", shift = true), HardwareKeyInput("b"))
            assertEquals(1, buffer.cursor)
            sendKeys(HardwareKeyInput("T", shift = true), HardwareKeyInput("a"))
            assertEquals(1, buffer.cursor)

            buffer = TextBufferState(text = "abacada", cursor = 0)
            sendKeys(HardwareKeyInput("d"), HardwareKeyInput("f"), HardwareKeyInput("c"))
            assertEquals("ada", buffer.text)
            assertEquals(0, buffer.cursor)

            buffer = TextBufferState(text = "abacada", cursor = 0)
            sendKeys(HardwareKeyInput("d"), HardwareKeyInput("t"), HardwareKeyInput("c"))
            assertEquals("cada", buffer.text)
            assertEquals(0, buffer.cursor)

            buffer = TextBufferState(text = "abacada", cursor = 6)
            sendKeys(HardwareKeyInput("d"), HardwareKeyInput("F", shift = true), HardwareKeyInput("c"))
            assertEquals("abaa", buffer.text)

            buffer = TextBufferState(text = "abacada", cursor = 6)
            sendKeys(HardwareKeyInput("d"), HardwareKeyInput("T", shift = true), HardwareKeyInput("c"))
            assertEquals("abaca", buffer.text)

            buffer = TextBufferState(text = "abacada", cursor = 0)
            sendKeys(HardwareKeyInput("f"), HardwareKeyInput("a"))
            assertEquals(2, buffer.cursor)
            sendKeys(HardwareKeyInput("d"), HardwareKeyInput(";"))
            assertEquals("abda", buffer.text)
            assertEquals(2, buffer.cursor)
            sendKeys(HardwareKeyInput("l"))
            assertEquals(3, buffer.cursor)
            sendKeys(HardwareKeyInput("d"), HardwareKeyInput(","))
            assertEquals("a", buffer.text)

            buffer = TextBufferState(text = "abc", cursor = 0)
            sendKeys(HardwareKeyInput("d"), HardwareKeyInput("f"), HardwareKeyInput("z"))
            assertEquals("abc", buffer.text)
            sendKeys(HardwareKeyInput("d"), HardwareKeyInput("t"), HardwareKeyInput("z"))
            assertEquals("abc", buffer.text)
        } finally {
            bridge.close()
        }
    }

    @Test
    fun vimVisualModesSupportCharLineSwitchingTextObjectsAndOperators() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.VIM)
        val session = KeymapInvocationSession()
        try {
            var buffer = TextBufferState(text = "abcd", cursor = 0)

            fun sendKeys(vararg keys: HardwareKeyInput) {
                for (key in keys) {
                    val prevMode = bridge.vimMode
                    val res = bridge.processKey(key, hasActiveComposition = false)
                    buffer = session.dispatch(
                        initialState = buffer,
                        result = res,
                        previousVimMode = prevMode,
                        keymapMode = bridge.keymapMode,
                    )
                }
            }

            sendKeys(HardwareKeyInput("v"))
            assertEquals(FfiVimMode.VISUAL, bridge.vimMode)
            assertEquals(0, buffer.cursor)
            assertEquals(1, buffer.selectionEnd)

            sendKeys(HardwareKeyInput("l"), HardwareKeyInput("l"))
            assertEquals(0, buffer.cursor)
            assertEquals(3, buffer.selectionEnd)

            sendKeys(HardwareKeyInput("h"))
            assertEquals(0, buffer.cursor)
            assertEquals(2, buffer.selectionEnd)

            sendKeys(HardwareKeyInput("escape"))
            assertEquals(FfiVimMode.NORMAL, bridge.vimMode)
            assertEquals(buffer.cursor, buffer.selectionEnd)

            buffer = TextBufferState(text = "abcd", cursor = 3)
            sendKeys(HardwareKeyInput("v"), HardwareKeyInput("h"), HardwareKeyInput("h"))
            assertEquals(1, buffer.cursor)
            assertEquals(4, buffer.selectionEnd)
            sendKeys(HardwareKeyInput("l"))
            assertEquals(2, buffer.cursor)
            assertEquals(4, buffer.selectionEnd)
            sendKeys(HardwareKeyInput("d"))
            assertEquals(FfiVimMode.NORMAL, bridge.vimMode)
            assertEquals("ab", buffer.text)
            assertEquals("cd", session.registerText("\""))

            buffer = TextBufferState(text = "line1\nline2\nline3\nline4", cursor = 0)
            sendKeys(HardwareKeyInput("V", shift = true))
            assertEquals(FfiVimMode.VISUAL_LINE, bridge.vimMode)
            assertEquals(0, buffer.cursor)
            assertEquals(6, buffer.selectionEnd)

            sendKeys(HardwareKeyInput("j"), HardwareKeyInput("j"))
            assertEquals(0, buffer.cursor)
            assertEquals(18, buffer.selectionEnd)

            sendKeys(HardwareKeyInput("k"))
            assertEquals(0, buffer.cursor)
            assertEquals(12, buffer.selectionEnd)

            sendKeys(HardwareKeyInput("v"))
            assertEquals(FfiVimMode.VISUAL, bridge.vimMode)
            sendKeys(HardwareKeyInput("V", shift = true))
            assertEquals(FfiVimMode.VISUAL_LINE, bridge.vimMode)
            assertEquals(0, buffer.cursor)
            assertEquals(12, buffer.selectionEnd)

            sendKeys(HardwareKeyInput("d"))
            assertEquals(FfiVimMode.NORMAL, bridge.vimMode)
            assertEquals("line3\nline4", buffer.text)
            assertEquals(0, buffer.cursor)

            buffer = TextBufferState(text = "one\ntwo\nthree", cursor = 0)
            sendKeys(HardwareKeyInput("V", shift = true), HardwareKeyInput("j"), HardwareKeyInput(">", shift = true))
            assertEquals(FfiVimMode.NORMAL, bridge.vimMode)
            assertEquals("  one\n  two\nthree", buffer.text)

            sendKeys(HardwareKeyInput("V", shift = true), HardwareKeyInput("j"), HardwareKeyInput("<", shift = true))
            assertEquals(FfiVimMode.NORMAL, bridge.vimMode)
            assertEquals("one\ntwo\nthree", buffer.text)

            buffer = TextBufferState(text = "say (hello world) ok", cursor = 6)
            sendKeys(HardwareKeyInput("v"), HardwareKeyInput("i"), HardwareKeyInput("(", shift = true))
            assertEquals(5, buffer.cursor)
            assertEquals(16, buffer.selectionEnd)
            sendKeys(HardwareKeyInput("y"))
            assertEquals(FfiVimMode.NORMAL, bridge.vimMode)
            assertEquals("hello world", session.registerText("\""))
            assertEquals("say (hello world) ok", buffer.text)

            buffer = TextBufferState(text = "alpha beta", cursor = 1)
            sendKeys(HardwareKeyInput("v"), HardwareKeyInput("l"), HardwareKeyInput("c"))
            assertEquals(FfiVimMode.INSERT, bridge.vimMode)
            assertEquals("aha beta", buffer.text)
            sendKeys(HardwareKeyInput("escape"))
        } finally {
            bridge.close()
        }
    }

    @Test
    fun vimRegistersYankPutChangeLineIndentReplaceRepeatAndUndoRedoWork() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.VIM)
        val host = InMemoryEditorCommandHost()
        val session = KeymapInvocationSession(host)
        try {
            var buffer = TextBufferState(text = "alpha\nbeta\ngamma", cursor = 0)

            fun sendKeys(vararg keys: HardwareKeyInput) {
                for (key in keys) {
                    val prevMode = bridge.vimMode
                    val res = bridge.processKey(key, hasActiveComposition = false)
                    if (!res.consumed && bridge.vimMode == FfiVimMode.INSERT && key.key.length == 1 && !key.ctrl && !key.alt && !key.meta) {
                        val before = buffer
                        val selStart = minOf(buffer.cursor, buffer.selectionEnd).coerceIn(0, buffer.text.length)
                        val selEnd = maxOf(buffer.cursor, buffer.selectionEnd).coerceIn(selStart, buffer.text.length)
                        val updated = buffer.text.replaceRange(selStart, selEnd, key.key)
                        buffer = TextBufferState(updated, selStart + key.key.length)
                        session.recordExternalEdit(before, buffer)
                    } else {
                        buffer = session.dispatch(
                            initialState = buffer,
                            result = res,
                            previousVimMode = prevMode,
                            keymapMode = bridge.keymapMode,
                        )
                    }
                }
            }

            sendKeys(HardwareKeyInput("\"", shift = true), HardwareKeyInput("a"), HardwareKeyInput("y"), HardwareKeyInput("y"))
            assertEquals("alpha\n", session.registerText("a"))
            assertEquals("alpha\n", session.registerText("0"))
            assertEquals("alpha\nbeta\ngamma", buffer.text)

            sendKeys(HardwareKeyInput("j"), HardwareKeyInput("d"), HardwareKeyInput("d"))
            assertEquals("alpha\ngamma", buffer.text)
            assertEquals("beta\n", session.registerText("\""))

            sendKeys(HardwareKeyInput("\"", shift = true), HardwareKeyInput("a"), HardwareKeyInput("P", shift = true))
            assertEquals("alpha\nalpha\ngamma", buffer.text)

            sendKeys(HardwareKeyInput("\"", shift = true), HardwareKeyInput("0"), HardwareKeyInput("p"))
            assertEquals("alpha\nalpha\nalpha\ngamma", buffer.text)

            sendKeys(HardwareKeyInput("u"))
            assertEquals("alpha\nalpha\ngamma", buffer.text)
            sendKeys(HardwareKeyInput("r", ctrl = true))
            assertEquals("alpha\nalpha\nalpha\ngamma", buffer.text)

            sendKeys(HardwareKeyInput("p"))
            assertEquals("alpha\nalpha\nalpha\nbeta\ngamma", buffer.text)

            buffer = TextBufferState(text = "one\ntwo\nthree", cursor = 4)
            sendKeys(HardwareKeyInput("c"), HardwareKeyInput("c"))
            assertEquals(FfiVimMode.INSERT, bridge.vimMode)
            assertEquals("one\n\nthree", buffer.text)
            assertEquals(4, buffer.cursor)
            sendKeys(HardwareKeyInput("X"), HardwareKeyInput("escape"))
            assertEquals(FfiVimMode.NORMAL, bridge.vimMode)
            assertEquals("one\nX\nthree", buffer.text)

            sendKeys(HardwareKeyInput("j"), HardwareKeyInput("."))
            assertEquals("one\nX\nX", buffer.text)

            sendKeys(HardwareKeyInput("u"))
            assertEquals("one\nX\nthree", buffer.text)

            buffer = TextBufferState(text = "one two three", cursor = 0)
            sendKeys(HardwareKeyInput("y"), HardwareKeyInput("w"))
            assertEquals("one ", session.registerText("\""))
            sendKeys(HardwareKeyInput("p"))
            assertEquals("oone ne two three", buffer.text)

            buffer = TextBufferState(text = "alpha\nbeta", cursor = 0)
            sendKeys(HardwareKeyInput(">", shift = true), HardwareKeyInput(">", shift = true))
            assertEquals("  alpha\nbeta", buffer.text)
            sendKeys(HardwareKeyInput("<", shift = true), HardwareKeyInput("<", shift = true))
            assertEquals("alpha\nbeta", buffer.text)

            sendKeys(HardwareKeyInput("2"), HardwareKeyInput(">", shift = true), HardwareKeyInput("j"))
            assertEquals("  alpha\n  beta", buffer.text)

            buffer = TextBufferState(text = "abcd", cursor = 0)
            sendKeys(HardwareKeyInput("2"), HardwareKeyInput("r"), HardwareKeyInput("Z", shift = true))
            assertEquals("ZZcd", buffer.text)
            assertEquals(0, buffer.cursor)

            sendKeys(HardwareKeyInput("l"), HardwareKeyInput("l"), HardwareKeyInput("."))
            assertEquals("ZZZZ", buffer.text)

            buffer = TextBufferState(text = "clip line\nsecond", cursor = 0)
            sendKeys(HardwareKeyInput("\"", shift = true), HardwareKeyInput("+", shift = true), HardwareKeyInput("y"), HardwareKeyInput("y"))
            assertEquals("clip line\n", host.clipboardText)
        } finally {
            bridge.close()
        }
    }

    @Test
    fun vimExCommandForwardsSaveLockAndExportToTypicaWorkspaceState() {
        val blobsDir = tempFolder.newFolder("blobs-ex-cmd").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                state.setupVault("correct horse battery staple")
                val vaultFolder = state.createFolder("Vault", isVault = true)
                requireNotNull(vaultFolder)
                val secretNote = state.createNote(
                    title = "Secret Ex",
                    content = "Initial secret",
                    folderId = vaultFolder.id,
                    encrypt = true,
                )
                requireNotNull(secretNote)
                state.selectItem(secretNote.item.id)
                state.updateEditorContent("Updated via ex write", 0, 0)
                assertTrue(state.uiState.value.editorDraft.isDirty)

                val bridge = AndroidKeymapBridge(FfiKeymapMode.VIM)
                val session = KeymapInvocationSession()
                try {
                    fun runExCommand(raw: String) {
                        val openRes = bridge.processKey(HardwareKeyInput(":"), hasActiveComposition = false)
                        assertEquals(listOf("vim.enter_command"), openRes.commands)
                        var current = TextBufferState(
                            text = state.uiState.value.editorDraft.content,
                            cursor = state.uiState.value.editorDraft.selectionStart,
                            selectionEnd = state.uiState.value.editorDraft.selectionEnd,
                        )
                        current = session.dispatch(
                            initialState = current,
                            result = openRes,
                            previousVimMode = FfiVimMode.NORMAL,
                            keymapMode = FfiKeymapMode.VIM,
                            onExecuteCommand = state::dispatchCommand,
                        )
                        for (ch in raw) {
                            val keyRes = bridge.processKey(HardwareKeyInput(ch.toString()), hasActiveComposition = false)
                            assertTrue(keyRes.consumed)
                        }
                        val enterRes = bridge.processKey(HardwareKeyInput("enter"), hasActiveComposition = false)
                        assertEquals(listOf("vim.ex_command"), enterRes.commands)
                        val updated = session.dispatch(
                            initialState = current,
                            result = enterRes,
                            previousVimMode = FfiVimMode.COMMAND,
                            keymapMode = FfiKeymapMode.VIM,
                            onExecuteCommand = state::dispatchCommand,
                        )
                        if (updated.cursor != current.cursor || updated.selectionEnd != current.selectionEnd) {
                            state.updateEditorSelection(updated.cursor, updated.selectionEnd)
                        }
                    }

                    runExCommand("w")
                    assertFalse(state.uiState.value.editorDraft.isDirty)
                    assertEquals("Updated via ex write", repo.getItem(secretNote.item.id)?.item?.contentInline)

                    state.updateEditorContent("Second write alias", 0, 0)
                    assertTrue(state.uiState.value.editorDraft.isDirty)
                    runExCommand("write")
                    assertFalse(state.uiState.value.editorDraft.isDirty)
                    assertEquals("Second write alias", repo.getItem(secretNote.item.id)?.item?.contentInline)

                    runExCommand("export")
                    assertTrue(state.uiState.value.isExportSheetVisible)
                    state.closeExportSheet()
                    assertFalse(state.uiState.value.isExportSheetVisible)

                    runExCommand("lock")
                    assertFalse(state.uiState.value.vaultUnlocked)
                    assertTrue(state.uiState.value.editorDraft.isLocked)

                    val directForwarded = mutableListOf<String>()
                    val directBuf = TextBufferState(text = "l1\nl2\nl3", cursor = 0)
                    val lineResult = KeymapInvocationDispatcher.applyInvocation(
                        directBuf,
                        FfiCommandInvocation(
                            commandId = "vim.ex_command",
                            count = 1u,
                            register = null,
                            operator = null,
                            target = null,
                            charArg = null,
                            textArg = "3",
                            argsJson = null,
                        ),
                    )
                    assertTrue(lineResult.handled)
                    assertEquals(6, lineResult.state.cursor)

                    KeymapInvocationDispatcher.dispatchResultWithOutcome(
                        readState = { directBuf },
                        result = io.damao.typica.editor.KeymapInterceptResult(
                            consumed = true,
                            commands = listOf("vim.ex_command"),
                            invocations = listOf(
                                FfiCommandInvocation(
                                    commandId = "vim.ex_command",
                                    count = 1u,
                                    register = null,
                                    operator = null,
                                    target = null,
                                    charArg = null,
                                    textArg = "lock",
                                    argsJson = null,
                                )
                            ),
                            pendingHint = null,
                            imeSignal = null,
                            vimMode = FfiVimMode.NORMAL,
                            commandBuffer = "",
                        ),
                        applyOutcome = {},
                        onExecuteCommand = { directForwarded.add(it) },
                    )
                    assertEquals(listOf("app.lock_vault"), directForwarded)
                } finally {
                    bridge.close()
                }
            }
        }
    }

    @Test
    fun editorCommandsHandleSelectAllCopyCutPasteUndoRedoNewlineCancelAndPaging() {
        val host = InMemoryEditorCommandHost()
        val session = KeymapInvocationSession(host)

        fun apply(
            commandId: String,
            state: TextBufferState,
            count: UInt = 1u,
        ): TextBufferState {
            val outcome = session.applyInvocation(
                state = state,
                invocation = FfiCommandInvocation(
                    commandId = commandId,
                    count = count,
                    register = null,
                    operator = null,
                    target = null,
                    charArg = null,
                    textArg = null,
                    argsJson = null,
                ),
            )
            assertTrue(outcome.handled)
            return outcome.state
        }

        var state = TextBufferState(text = "hello world", cursor = 6, selectionEnd = 11)
        state = apply("editor.copy", state)
        assertEquals("world", host.clipboardText)
        assertEquals("hello world", state.text)

        state = apply("editor.cut", state)
        assertEquals("world", host.clipboardText)
        assertEquals("hello ", state.text)
        assertEquals(6, state.cursor)

        state = apply("editor.paste", state)
        assertEquals("hello world", state.text)
        assertEquals(11, state.cursor)

        state = apply("editor.undo", state)
        assertEquals("hello ", state.text)
        state = apply("editor.undo", state)
        assertEquals("hello world", state.text)
        state = apply("editor.redo", state)
        assertEquals("hello ", state.text)

        state = apply("editor.select_all", state)
        assertEquals(0, state.cursor)
        assertEquals(6, state.selectionEnd)

        state = apply("editor.cancel", state)
        assertEquals(0, state.cursor)
        assertEquals(0, state.selectionEnd)

        state = apply("editor.insert_newline", TextBufferState(text = "ab", cursor = 1))
        assertEquals("a\nb", state.text)
        assertEquals(2, state.cursor)

        val multiLineText = (1..40).joinToString("\n") { "line $it" }
        var paged = TextBufferState(text = multiLineText, cursor = 0)
        paged = apply("editor.page_down", paged)
        assertEquals(listOf(1), host.scrollEvents)
        assertTrue(paged.cursor > 0)
        assertEquals(paged.cursor, paged.selectionEnd)

        paged = apply("editor.page_up", paged)
        assertEquals(listOf(1, -1), host.scrollEvents)
        assertEquals(0, paged.cursor)
    }

    @Test
    fun vimDotRepeatPreservesVisualCharwiseAndLinewiseDimensions() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.VIM)
        val session = KeymapInvocationSession()
        try {
            var buffer = TextBufferState(text = "abcdef\nghijkl", cursor = 0)

            fun sendKeys(vararg keys: HardwareKeyInput) {
                for (key in keys) {
                    val prevMode = bridge.vimMode
                    val res = bridge.processKey(key, hasActiveComposition = false)
                    if (!res.consumed && bridge.vimMode == FfiVimMode.INSERT && key.key.length == 1 && !key.ctrl && !key.alt && !key.meta) {
                        val before = buffer
                        val selStart = minOf(buffer.cursor, buffer.selectionEnd).coerceIn(0, buffer.text.length)
                        val selEnd = maxOf(buffer.cursor, buffer.selectionEnd).coerceIn(selStart, buffer.text.length)
                        val updated = buffer.text.replaceRange(selStart, selEnd, key.key)
                        buffer = TextBufferState(updated, selStart + key.key.length)
                        session.recordExternalEdit(before, buffer)
                    } else {
                        buffer = session.dispatch(
                            initialState = buffer,
                            result = res,
                            previousVimMode = prevMode,
                            keymapMode = bridge.keymapMode,
                        )
                    }
                }
            }

            sendKeys(HardwareKeyInput("v"), HardwareKeyInput("l"), HardwareKeyInput("d"))
            assertEquals("cdef\nghijkl", buffer.text)
            assertEquals(0, buffer.cursor)

            sendKeys(HardwareKeyInput("j"), HardwareKeyInput("."))
            assertEquals("cdef\nijkl", buffer.text)

            buffer = TextBufferState(text = "alpha beta", cursor = 0)
            sendKeys(
                HardwareKeyInput("v"),
                HardwareKeyInput("l"),
                HardwareKeyInput("c"),
                HardwareKeyInput("X", shift = true),
                HardwareKeyInput("Y", shift = true),
                HardwareKeyInput("escape"),
            )
            assertEquals("XYpha beta", buffer.text)
            assertEquals(1, buffer.cursor)

            sendKeys(HardwareKeyInput("w"), HardwareKeyInput("."))
            assertEquals("XYpha XYta", buffer.text)

            buffer = TextBufferState(text = "l1\nl2\nl3\nl4\nl5", cursor = 0)
            sendKeys(HardwareKeyInput("V", shift = true), HardwareKeyInput("j"), HardwareKeyInput("d"))
            assertEquals("l3\nl4\nl5", buffer.text)
            assertEquals(0, buffer.cursor)

            sendKeys(HardwareKeyInput("."))
            assertEquals("l5", buffer.text)

            buffer = TextBufferState(text = "a\nb\nc\nd", cursor = 0)
            sendKeys(HardwareKeyInput("V", shift = true), HardwareKeyInput("j"), HardwareKeyInput(">", shift = true))
            assertEquals("  a\n  b\nc\nd", buffer.text)

            sendKeys(HardwareKeyInput("j"), HardwareKeyInput("j"), HardwareKeyInput("."))
            assertEquals("  a\n  b\n  c\n  d", buffer.text)

            buffer = TextBufferState(text = "one\ntwo\nthree\nfour\nfive", cursor = 0)
            sendKeys(
                HardwareKeyInput("V", shift = true),
                HardwareKeyInput("j"),
                HardwareKeyInput("c"),
                HardwareKeyInput("A", shift = true),
                HardwareKeyInput("escape"),
            )
            assertEquals("A\nthree\nfour\nfive", buffer.text)

            sendKeys(HardwareKeyInput("j"), HardwareKeyInput("."))
            assertEquals("A\nA\nfive", buffer.text)
        } finally {
            bridge.close()
        }
    }

    @Test
    fun vimLinewisePutRepeatsLastLineWithoutTrailingNewlineAndBlackHolePreservesRegisters() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.VIM)
        val session = KeymapInvocationSession()
        try {
            var buffer = TextBufferState(text = "one\ntwo", cursor = 4)

            fun sendKeys(vararg keys: HardwareKeyInput) {
                for (key in keys) {
                    val prevMode = bridge.vimMode
                    val res = bridge.processKey(key, hasActiveComposition = false)
                    buffer = session.dispatch(
                        initialState = buffer,
                        result = res,
                        previousVimMode = prevMode,
                        keymapMode = bridge.keymapMode,
                    )
                }
            }

            sendKeys(HardwareKeyInput("y"), HardwareKeyInput("y"))
            assertEquals("two", session.registerText("\""))
            assertEquals("two", session.registerText("0"))

            sendKeys(HardwareKeyInput("2"), HardwareKeyInput("p"))
            assertEquals("one\ntwo\ntwo\ntwo", buffer.text)

            buffer = TextBufferState(text = "one\ntwo", cursor = 4)
            sendKeys(HardwareKeyInput("y"), HardwareKeyInput("y"))
            sendKeys(HardwareKeyInput("2"), HardwareKeyInput("P", shift = true))
            assertEquals("one\ntwo\ntwo\ntwo", buffer.text)

            buffer = TextBufferState(text = "keep\ndrop\nlast", cursor = 0)
            sendKeys(HardwareKeyInput("y"), HardwareKeyInput("y"))
            assertEquals("keep\n", session.registerText("\""))
            assertEquals("keep\n", session.registerText("0"))

            sendKeys(
                HardwareKeyInput("j"),
                HardwareKeyInput("\"", shift = true),
                HardwareKeyInput("_", shift = true),
                HardwareKeyInput("y"),
                HardwareKeyInput("y"),
            )
            assertEquals("keep\n", session.registerText("\""))
            assertEquals("keep\n", session.registerText("0"))
            assertNull(session.registerText("_"))

            sendKeys(
                HardwareKeyInput("\"", shift = true),
                HardwareKeyInput("_", shift = true),
                HardwareKeyInput("d"),
                HardwareKeyInput("d"),
            )
            assertEquals("keep\nlast", buffer.text)
            assertEquals("keep\n", session.registerText("\""))
            assertEquals("keep\n", session.registerText("0"))
            assertNull(session.registerText("_"))
        } finally {
            bridge.close()
        }
    }

    @Test
    fun vimChangeEmptyParensEntersInsertAndDotRepeatsAndTillRepeatsSkipAdjacentTarget() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.VIM)
        val session = KeymapInvocationSession()
        try {
            var buffer = TextBufferState(text = "() ()", cursor = 0)

            fun sendKeys(vararg keys: HardwareKeyInput) {
                for (key in keys) {
                    val prevMode = bridge.vimMode
                    val res = bridge.processKey(key, hasActiveComposition = false)
                    if (!res.consumed && bridge.vimMode == FfiVimMode.INSERT && key.key.length == 1 && !key.ctrl && !key.alt && !key.meta) {
                        val before = buffer
                        val selStart = minOf(buffer.cursor, buffer.selectionEnd).coerceIn(0, buffer.text.length)
                        val selEnd = maxOf(buffer.cursor, buffer.selectionEnd).coerceIn(selStart, buffer.text.length)
                        val updated = buffer.text.replaceRange(selStart, selEnd, key.key)
                        buffer = TextBufferState(updated, selStart + key.key.length)
                        session.recordExternalEdit(before, buffer)
                    } else {
                        buffer = session.dispatch(
                            initialState = buffer,
                            result = res,
                            previousVimMode = prevMode,
                            keymapMode = bridge.keymapMode,
                        )
                    }
                }
            }

            sendKeys(HardwareKeyInput("c"), HardwareKeyInput("i"), HardwareKeyInput("(", shift = true))
            assertEquals(FfiVimMode.INSERT, bridge.vimMode)
            assertEquals("() ()", buffer.text)
            assertEquals(1, buffer.cursor)

            sendKeys(HardwareKeyInput("a"), HardwareKeyInput("b"), HardwareKeyInput("escape"))
            assertEquals(FfiVimMode.NORMAL, bridge.vimMode)
            assertEquals("(ab) ()", buffer.text)
            assertEquals(2, buffer.cursor)

            sendKeys(HardwareKeyInput("f"), HardwareKeyInput("(", shift = true), HardwareKeyInput("."))
            assertEquals("(ab) (ab)", buffer.text)
            assertEquals(7, buffer.cursor)

            sendKeys(HardwareKeyInput("u"))
            assertEquals("(ab) ()", buffer.text)

            buffer = TextBufferState(text = "ab,cd,ef", cursor = 0)
            sendKeys(HardwareKeyInput("t"), HardwareKeyInput(","))
            assertEquals(1, buffer.cursor)
            sendKeys(HardwareKeyInput(";"))
            assertEquals(4, buffer.cursor)
            sendKeys(HardwareKeyInput(";"))
            assertEquals(4, buffer.cursor)
            sendKeys(HardwareKeyInput(","))
            assertEquals(3, buffer.cursor)
            sendKeys(HardwareKeyInput(","))
            assertEquals(3, buffer.cursor)

            buffer = TextBufferState(text = ",ab,cd,ef", cursor = 7)
            sendKeys(HardwareKeyInput("T", shift = true), HardwareKeyInput(","))
            assertEquals(7, buffer.cursor)
            sendKeys(HardwareKeyInput(";"))
            assertEquals(4, buffer.cursor)
            sendKeys(HardwareKeyInput(";"))
            assertEquals(1, buffer.cursor)
            sendKeys(HardwareKeyInput(","))
            assertEquals(2, buffer.cursor)
            sendKeys(HardwareKeyInput(","))
            assertEquals(5, buffer.cursor)

            buffer = TextBufferState(text = "ab,cd,ef", cursor = 0)
            sendKeys(HardwareKeyInput("t"), HardwareKeyInput(","))
            assertEquals(1, buffer.cursor)
            sendKeys(HardwareKeyInput("d"), HardwareKeyInput(";"))
            assertEquals("a,ef", buffer.text)
            assertEquals(1, buffer.cursor)
        } finally {
            bridge.close()
        }
    }
}

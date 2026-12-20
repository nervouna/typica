package io.damao.typica

import androidx.compose.ui.input.key.Key
import io.damao.typica.data.TypicaRepository
import io.damao.typica.editor.AndroidKeymapBridge
import io.damao.typica.editor.HardwareKeyInput
import io.damao.typica.editor.TextBufferState
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.ui.editor.ExternalEditTracker
import io.damao.typica.ui.editor.InMemoryEditorCommandHost
import io.damao.typica.ui.editor.KeyboardQuitSignalTracker
import io.damao.typica.ui.editor.KeymapInvocationSession
import io.damao.typica.ui.handleCommandPaletteEmacsQuitKey
import io.damao.typica.ui.handleEditorFindBarEmacsIsearchKey
import io.damao.typica.ui.handleWorkspaceShortcutKey
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.typica_ffi.FfiCommandInvocation
import uniffi.typica_ffi.FfiKeymapMode

class EmacsEditingAndKeymapTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun emacsMarkRingPushPopExchangeCapacityEditAdjustmentAndDocumentResetWork() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.EMACS)
        val host = InMemoryEditorCommandHost()
        val session = KeymapInvocationSession(host)
        try {
            var buffer = TextBufferState(text = "0123456789abcdefghij", cursor = 2)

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

            assertFalse(session.isEmacsMarkActive())
            assertNull(session.emacsMark())

            sendKeys(HardwareKeyInput("space", ctrl = true))
            assertTrue(session.isEmacsMarkActive())
            assertEquals(2, session.emacsMark())

            sendKeys(HardwareKeyInput("space", ctrl = true))
            assertEquals(2, session.emacsMark())
            assertTrue(session.isEmacsMarkActive())

            buffer = buffer.collapseTo(7)
            sendKeys(HardwareKeyInput("space", ctrl = true))
            assertEquals(7, session.emacsMark())

            buffer = buffer.collapseTo(15)
            sendKeys(HardwareKeyInput("x", ctrl = true), HardwareKeyInput("x", ctrl = true))
            assertEquals(7, buffer.cursor)
            assertEquals(15, session.emacsMark())
            assertTrue(session.isEmacsMarkActive())

            sendKeys(HardwareKeyInput("g", ctrl = true))
            assertFalse(session.isEmacsMarkActive())
            assertEquals(7, buffer.cursor)

            sendKeys(HardwareKeyInput("x", ctrl = true), HardwareKeyInput("x", ctrl = true))
            assertEquals(15, buffer.cursor)
            assertEquals(7, session.emacsMark())
            assertTrue(session.isEmacsMarkActive())

            sendKeys(HardwareKeyInput("u", ctrl = true), HardwareKeyInput("space", ctrl = true))
            assertEquals(7, buffer.cursor)
            assertEquals(2, session.emacsMark())
            assertTrue(session.isEmacsMarkActive())

            sendKeys(HardwareKeyInput("u", ctrl = true), HardwareKeyInput("space", ctrl = true))
            assertEquals(2, buffer.cursor)
            assertNull(session.emacsMark())
            assertFalse(session.isEmacsMarkActive())

            buffer = buffer.collapseTo(19)
            sendKeys(HardwareKeyInput("u", ctrl = true), HardwareKeyInput("space", ctrl = true))
            assertEquals(19, buffer.cursor)

            for (offset in 0 until 20) {
                buffer = buffer.collapseTo(offset)
                sendKeys(HardwareKeyInput("space", ctrl = true))
            }
            assertEquals(19, session.emacsMark())
            repeat(16) {
                sendKeys(HardwareKeyInput("u", ctrl = true), HardwareKeyInput("space", ctrl = true))
            }
            assertEquals(4, buffer.cursor)
            assertNull(session.emacsMark())
            assertFalse(session.isEmacsMarkActive())

            buffer = TextBufferState(text = "abcdef", cursor = 5)
            sendKeys(HardwareKeyInput("space", ctrl = true))
            assertEquals(5, session.emacsMark())
            val beforeInsert = buffer
            buffer = TextBufferState(text = "XYabcdef", cursor = 2)
            session.recordExternalEdit(beforeInsert, buffer)
            assertEquals(7, session.emacsMark())
            assertTrue(session.isEmacsMarkActive())

            buffer = TextBufferState(text = "short", cursor = 0)
            sendKeys(HardwareKeyInput("u", ctrl = true), HardwareKeyInput("space", ctrl = true))
            assertEquals(5, buffer.cursor)

            buffer = TextBufferState(text = "alpha beta", cursor = 4)
            sendKeys(HardwareKeyInput("space", ctrl = true))
            sendKeys(HardwareKeyInput("f", ctrl = true), HardwareKeyInput("w", alt = true))
            assertEquals(listOf("a"), session.emacsKillRingSnapshot())

            session.resetDocumentState()
            assertNull(session.emacsMark())
            assertFalse(session.isEmacsMarkActive())
            assertFalse(session.isEmacsYankPopEligible())
            assertEquals(listOf("a"), session.emacsKillRingSnapshot())
        } finally {
            bridge.close()
        }
    }

    @Test
    fun emacsKillLineKillRegionCopyRegionYankAndYankPopCyclingWork() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.EMACS)
        val host = InMemoryEditorCommandHost()
        val session = KeymapInvocationSession(host)
        try {
            var buffer = TextBufferState(text = "hello world!", cursor = 0)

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

            sendKeys(HardwareKeyInput("space", ctrl = true))
            repeat(5) {
                sendKeys(HardwareKeyInput("f", ctrl = true))
            }
            assertEquals(5, buffer.cursor)
            assertTrue(session.isEmacsMarkActive())

            sendKeys(HardwareKeyInput("w", ctrl = true))
            assertEquals(" world!", buffer.text)
            assertEquals(0, buffer.cursor)
            assertFalse(session.isEmacsMarkActive())
            assertEquals("hello", host.clipboardText)
            assertEquals(listOf("hello"), session.emacsKillRingSnapshot())

            buffer = buffer.collapseTo(3)
            sendKeys(HardwareKeyInput("w", ctrl = true))
            assertEquals(" world!", buffer.text)
            assertEquals(1, session.emacsKillRingSnapshot().size)

            buffer = buffer.collapseTo(7)
            sendKeys(HardwareKeyInput("space", ctrl = true))
            buffer = buffer.collapseTo(1)
            sendKeys(HardwareKeyInput("w", alt = true))
            assertEquals(" world!", buffer.text)
            assertEquals(1, buffer.cursor)
            assertFalse(session.isEmacsMarkActive())
            assertEquals("world!", host.clipboardText)
            assertEquals(listOf("hello", "world!"), session.emacsKillRingSnapshot())

            buffer = TextBufferState(text = " world!", cursor = 1, selectionEnd = 6)
            sendKeys(HardwareKeyInput("w", alt = true))
            assertEquals(" world!", buffer.text)
            assertEquals(1, buffer.cursor)
            assertEquals(1, buffer.selectionEnd)
            assertEquals("world", host.clipboardText)
            assertEquals(listOf("hello", "world!", "world"), session.emacsKillRingSnapshot())

            buffer = TextBufferState(text = " world!", cursor = 1, selectionEnd = 6)
            sendKeys(HardwareKeyInput("w", ctrl = true))
            assertEquals(" !", buffer.text)
            assertEquals(1, buffer.cursor)
            assertEquals("world", host.clipboardText)

            val freshSession = KeymapInvocationSession(host)
            host.clipboardText = " sys"
            buffer = TextBufferState(text = "base", cursor = 4)
            buffer = freshSession.dispatch(
                initialState = buffer,
                result = bridge.processKey(HardwareKeyInput("y", ctrl = true), hasActiveComposition = false),
                keymapMode = bridge.keymapMode,
            )
            assertEquals("base sys", buffer.text)
            assertEquals(8, buffer.cursor)
            assertFalse(freshSession.isEmacsYankPopEligible())

            buffer = freshSession.dispatch(
                initialState = buffer,
                result = bridge.processKey(HardwareKeyInput("y", alt = true), hasActiveComposition = false),
                keymapMode = bridge.keymapMode,
            )
            assertEquals("base sys", buffer.text)

            val ringSession = KeymapInvocationSession(host)
            buffer = TextBufferState(text = "one\ntwo\nthree\n", cursor = 0)

            fun sendRingKeys(vararg keys: HardwareKeyInput) {
                for (key in keys) {
                    val prevMode = bridge.vimMode
                    val res = bridge.processKey(key, hasActiveComposition = false)
                    buffer = ringSession.dispatch(
                        initialState = buffer,
                        result = res,
                        previousVimMode = prevMode,
                        keymapMode = bridge.keymapMode,
                    )
                }
            }

            sendRingKeys(HardwareKeyInput("k", ctrl = true))
            assertEquals("\ntwo\nthree\n", buffer.text)
            assertEquals("one", host.clipboardText)
            sendRingKeys(HardwareKeyInput("k", ctrl = true))
            assertEquals("two\nthree\n", buffer.text)
            assertEquals("\n", host.clipboardText)
            sendRingKeys(HardwareKeyInput("u", ctrl = true), HardwareKeyInput("2"), HardwareKeyInput("k", ctrl = true))
            assertEquals("", buffer.text)
            assertEquals("two\nthree\n", host.clipboardText)
            sendRingKeys(HardwareKeyInput("k", ctrl = true))
            assertEquals(listOf("one", "\n", "two\nthree\n"), ringSession.emacsKillRingSnapshot())

            buffer = TextBufferState(text = "alpha\nbeta\ngamma\n", cursor = 0)
            val cycleSession = KeymapInvocationSession(host)
            fun sendCycleKeys(vararg keys: HardwareKeyInput) {
                for (key in keys) {
                    val prevMode = bridge.vimMode
                    val res = bridge.processKey(key, hasActiveComposition = false)
                    buffer = cycleSession.dispatch(
                        initialState = buffer,
                        result = res,
                        previousVimMode = prevMode,
                        keymapMode = bridge.keymapMode,
                    )
                }
            }

            sendCycleKeys(HardwareKeyInput("k", ctrl = true))
            buffer = buffer.collapseTo(1)
            sendCycleKeys(HardwareKeyInput("k", ctrl = true))
            buffer = buffer.collapseTo(2)
            sendCycleKeys(HardwareKeyInput("k", ctrl = true))
            assertEquals("\n\n\n", buffer.text)
            assertEquals(listOf("alpha", "beta", "gamma"), cycleSession.emacsKillRingSnapshot())

            buffer = buffer.collapseTo(3)
            sendCycleKeys(HardwareKeyInput("y", ctrl = true))
            assertEquals("\n\n\ngamma", buffer.text)
            assertEquals(8, buffer.cursor)
            assertTrue(cycleSession.isEmacsYankPopEligible())

            sendCycleKeys(HardwareKeyInput("y", alt = true))
            assertEquals("\n\n\nbeta", buffer.text)
            assertEquals(7, buffer.cursor)
            assertTrue(cycleSession.isEmacsYankPopEligible())

            sendCycleKeys(HardwareKeyInput("y", alt = true))
            assertEquals("\n\n\nalpha", buffer.text)
            assertEquals(8, buffer.cursor)

            sendCycleKeys(HardwareKeyInput("y", alt = true))
            assertEquals("\n\n\ngamma", buffer.text)
            assertEquals(8, buffer.cursor)

            sendCycleKeys(HardwareKeyInput("u", ctrl = true), HardwareKeyInput("2"), HardwareKeyInput("y", alt = true))
            assertEquals("\n\n\nalpha", buffer.text)
            assertEquals(8, buffer.cursor)

            sendCycleKeys(HardwareKeyInput("u", ctrl = true), HardwareKeyInput("3"), HardwareKeyInput("y", alt = true))
            assertEquals("\n\n\nalpha", buffer.text)
            assertTrue(cycleSession.isEmacsYankPopEligible())

            sendCycleKeys(HardwareKeyInput("b", ctrl = true))
            assertFalse(cycleSession.isEmacsYankPopEligible())
            sendCycleKeys(HardwareKeyInput("y", alt = true))
            assertEquals("\n\n\nalpha", buffer.text)

            buffer = buffer.collapseTo(8)
            sendCycleKeys(HardwareKeyInput("y", ctrl = true))
            assertTrue(cycleSession.isEmacsYankPopEligible())
            val beforeType = buffer
            buffer = TextBufferState(text = buffer.text + "!", cursor = buffer.cursor + 1)
            cycleSession.recordExternalEdit(beforeType, buffer)
            assertFalse(cycleSession.isEmacsYankPopEligible())
            sendCycleKeys(HardwareKeyInput("y", alt = true))
            assertEquals("\n\n\nalphaalpha!", buffer.text)

            val singleSession = KeymapInvocationSession(host)
            buffer = TextBufferState(text = "solo\n", cursor = 0)
            buffer = singleSession.dispatch(
                initialState = buffer,
                result = bridge.processKey(HardwareKeyInput("k", ctrl = true), hasActiveComposition = false),
                keymapMode = bridge.keymapMode,
            )
            buffer = buffer.collapseTo(1)
            buffer = singleSession.dispatch(
                initialState = buffer,
                result = bridge.processKey(HardwareKeyInput("y", ctrl = true), hasActiveComposition = false),
                keymapMode = bridge.keymapMode,
            )
            assertEquals("\nsolo", buffer.text)
            buffer = singleSession.dispatch(
                initialState = buffer,
                result = bridge.processKey(HardwareKeyInput("y", alt = true), hasActiveComposition = false),
                keymapMode = bridge.keymapMode,
            )
            assertEquals("\nsolo", buffer.text)

            val cjkSession = KeymapInvocationSession(host)
            buffer = TextBufferState(text = "你好世界🙂abc", cursor = 2)
            fun sendCjkKeys(vararg keys: HardwareKeyInput) {
                for (key in keys) {
                    val prevMode = bridge.vimMode
                    val res = bridge.processKey(key, hasActiveComposition = false)
                    buffer = cjkSession.dispatch(
                        initialState = buffer,
                        result = res,
                        previousVimMode = prevMode,
                        keymapMode = bridge.keymapMode,
                    )
                }
            }
            sendCjkKeys(HardwareKeyInput("space", ctrl = true))
            buffer = buffer.collapseTo(6)
            sendCjkKeys(HardwareKeyInput("w", alt = true))
            assertEquals("世界🙂", host.clipboardText)
            buffer = buffer.collapseTo(6)
            sendCjkKeys(HardwareKeyInput("space", ctrl = true))
            buffer = buffer.collapseTo(9)
            sendCjkKeys(HardwareKeyInput("w", ctrl = true))
            assertEquals("你好世界🙂", buffer.text)
            assertEquals("abc", host.clipboardText)
            sendCjkKeys(HardwareKeyInput("y", ctrl = true))
            assertEquals("你好世界🙂abc", buffer.text)
            sendCjkKeys(HardwareKeyInput("y", alt = true))
            assertEquals("你好世界🙂世界🙂", buffer.text)
            assertEquals(10, buffer.cursor)
        } finally {
            bridge.close()
        }
    }

    @Test
    fun emacsScrollUpScrollDownRecenterAndUndoWork() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.EMACS)
        val host = InMemoryEditorCommandHost()
        host.pageLines = 4
        val session = KeymapInvocationSession(host)
        try {
            val lines = (1..20).joinToString("\n") { "line $it" }
            var buffer = TextBufferState(text = lines, cursor = 0)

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

            sendKeys(HardwareKeyInput("v", ctrl = true))
            assertEquals(listOf(1), host.scrollEvents)
            val expectedLine5Offset = lines.indexOf("line 5")
            assertEquals(expectedLine5Offset, buffer.cursor)

            sendKeys(HardwareKeyInput("u", ctrl = true), HardwareKeyInput("2"), HardwareKeyInput("v", ctrl = true))
            assertEquals(listOf(1, 2), host.scrollEvents)
            val expectedLine13Offset = lines.indexOf("line 13")
            assertEquals(expectedLine13Offset, buffer.cursor)

            sendKeys(HardwareKeyInput("v", alt = true))
            assertEquals(listOf(1, 2, -1), host.scrollEvents)
            val expectedLine9Offset = lines.indexOf("line 9")
            assertEquals(expectedLine9Offset, buffer.cursor)

            buffer = TextBufferState(text = "alpha\nbeta\ngamma", cursor = 0)
            sendKeys(HardwareKeyInput("k", ctrl = true))
            assertEquals("\nbeta\ngamma", buffer.text)
            sendKeys(HardwareKeyInput("space", ctrl = true))
            buffer = buffer.collapseTo(5)
            sendKeys(HardwareKeyInput("y", ctrl = true))
            assertEquals("\nbetaalpha\ngamma", buffer.text)
            assertTrue(session.isEmacsYankPopEligible())

            sendKeys(HardwareKeyInput("l", ctrl = true))
            assertEquals(1, host.recenterCount)
            assertFalse(session.isEmacsYankPopEligible())
            assertEquals("\nbetaalpha\ngamma", buffer.text)
            assertEquals(10, buffer.cursor)

            sendKeys(HardwareKeyInput("/", ctrl = true))
            assertEquals("\nbeta\ngamma", buffer.text)
            sendKeys(HardwareKeyInput("_", ctrl = true))
            assertEquals("alpha\nbeta\ngamma", buffer.text)

            sendKeys(HardwareKeyInput("k", ctrl = true))
            assertEquals("\nbeta\ngamma", buffer.text)
            sendKeys(HardwareKeyInput("y", ctrl = true))
            assertEquals("alpha\nbeta\ngamma", buffer.text)
            sendKeys(HardwareKeyInput("x", ctrl = true), HardwareKeyInput("u"))
            assertEquals("\nbeta\ngamma", buffer.text)
            sendKeys(HardwareKeyInput("y", ctrl = true))
            assertEquals("alpha\nbeta\ngamma", buffer.text)
            sendKeys(HardwareKeyInput("u", ctrl = true), HardwareKeyInput("2"), HardwareKeyInput("/", ctrl = true))
            assertEquals("alpha\nbeta\ngamma", buffer.text)

            val recenterWithSelection = session.applyInvocation(
                state = TextBufferState(text = "hello", cursor = 1, selectionEnd = 4),
                invocation = FfiCommandInvocation(
                    commandId = "emacs.recenter",
                    count = 1u,
                    register = null,
                    operator = null,
                    target = null,
                    charArg = null,
                    textArg = null,
                    argsJson = null,
                ),
            )
            assertTrue(recenterWithSelection.handled)
            assertEquals(2, host.recenterCount)
            assertEquals(1, recenterWithSelection.state.cursor)
            assertEquals(4, recenterWithSelection.state.selectionEnd)
        } finally {
            bridge.close()
        }
    }

    @Test
    fun emacsKeyboardQuitClearsActiveMarkSelectionAndTransientOverlays() {
        val blobsDir = tempFolder.newFolder("blobs-emacs-quit").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                state.setKeymapMode(FfiKeymapMode.EMACS)
                val note = state.createNote(title = "Emacs Quit Note", content = "alpha beta gamma")
                requireNotNull(note)
                state.selectItem(note.item.id)
                state.updateEditorFocus(true)
                state.openEditorFind(includeReplace = true)
                state.openCommandPalette()
                assertTrue(state.uiState.value.isEditorFindVisible)
                assertTrue(state.uiState.value.isEditorReplaceVisible)
                assertTrue(state.uiState.value.isCommandPaletteVisible)

                val bridge = AndroidKeymapBridge(FfiKeymapMode.EMACS)
                val host = InMemoryEditorCommandHost()
                val session = KeymapInvocationSession(host)
                try {
                    var buffer = TextBufferState(text = "alpha beta gamma", cursor = 0)

                    fun sendKeys(vararg keys: HardwareKeyInput) {
                        for (key in keys) {
                            val prevMode = bridge.vimMode
                            val res = bridge.processKey(key, hasActiveComposition = false)
                            buffer = session.dispatch(
                                initialState = buffer,
                                result = res,
                                previousVimMode = prevMode,
                                keymapMode = bridge.keymapMode,
                                onExecuteCommand = state::dispatchCommand,
                            )
                        }
                    }

                    sendKeys(HardwareKeyInput("space", ctrl = true))
                    repeat(5) {
                        sendKeys(HardwareKeyInput("f", ctrl = true))
                    }
                    buffer = TextBufferState(text = buffer.text, cursor = 0, selectionEnd = 5)
                    assertTrue(session.isEmacsMarkActive())

                    val pendingPrefix = bridge.processKey(HardwareKeyInput("x", ctrl = true), hasActiveComposition = false)
                    assertTrue(pendingPrefix.consumed)
                    assertEquals("C-x", pendingPrefix.pendingHint)

                    sendKeys(HardwareKeyInput("g", ctrl = true))
                    assertNull(bridge.pendingHint)
                    assertFalse(session.isEmacsMarkActive())
                    assertEquals(0, buffer.cursor)
                    assertEquals(0, buffer.selectionEnd)
                    assertFalse(state.uiState.value.isEditorFindVisible)
                    assertFalse(state.uiState.value.isEditorReplaceVisible)
                    assertFalse(state.uiState.value.isCommandPaletteVisible)

                    assertFalse(
                        handleWorkspaceShortcutKey(
                            key = Key.G,
                            isKeyDown = true,
                            isShortcutModifierPressed = true,
                            workspaceState = state,
                            isCtrlPressed = true,
                        ),
                    )

                    state.updateEditorFocus(false)
                    state.openEditorFind(includeReplace = false)
                    assertTrue(state.uiState.value.isEditorFindVisible)
                    assertTrue(
                        handleEditorFindBarEmacsIsearchKey(
                            key = Key.G,
                            isKeyDown = true,
                            isCtrlPressed = true,
                            isAltPressed = false,
                            isShiftPressed = false,
                            isMetaPressed = false,
                            state = state.uiState.value,
                            onExecuteCommand = state::dispatchCommand,
                        ),
                    )
                    assertFalse(state.uiState.value.isEditorFindVisible)

                    state.openEditorFind(includeReplace = true)
                    assertTrue(
                        handleWorkspaceShortcutKey(
                            key = Key.G,
                            isKeyDown = true,
                            isShortcutModifierPressed = true,
                            workspaceState = state,
                            isCtrlPressed = true,
                        ),
                    )
                    assertFalse(state.uiState.value.isEditorFindVisible)
                    assertFalse(state.uiState.value.isEditorReplaceVisible)

                    state.openCommandPalette()
                    assertTrue(state.uiState.value.isCommandPaletteVisible)
                    assertTrue(
                        handleCommandPaletteEmacsQuitKey(
                            key = Key.G,
                            isKeyDown = true,
                            isCtrlPressed = true,
                            isAltPressed = false,
                            isShiftPressed = false,
                            isMetaPressed = false,
                            keymapMode = state.uiState.value.keymapMode,
                            isAppLocked = state.uiState.value.isAppLocked,
                            onExecuteCommand = state::dispatchCommand,
                        ),
                    )
                    assertFalse(state.uiState.value.isCommandPaletteVisible)

                    state.openEditorFind(includeReplace = false)
                    state.setLocalPin("1234")
                    state.lockApp()
                    assertFalse(
                        handleEditorFindBarEmacsIsearchKey(
                            key = Key.G,
                            isKeyDown = true,
                            isCtrlPressed = true,
                            isAltPressed = false,
                            isShiftPressed = false,
                            isMetaPressed = false,
                            state = state.uiState.value,
                            onExecuteCommand = state::dispatchCommand,
                        ),
                    )
                    assertFalse(
                        handleCommandPaletteEmacsQuitKey(
                            key = Key.G,
                            isKeyDown = true,
                            isCtrlPressed = true,
                            isAltPressed = false,
                            isShiftPressed = false,
                            isMetaPressed = false,
                            keymapMode = FfiKeymapMode.EMACS,
                            isAppLocked = true,
                            onExecuteCommand = state::dispatchCommand,
                        ),
                    )
                } finally {
                    bridge.close()
                }
            }
        }
    }

    @Test
    fun emacsMarksAdjustAcrossSessionDispatchedEditsWithoutDoubleAdjusting() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.EMACS)
        val host = InMemoryEditorCommandHost()
        val session = KeymapInvocationSession(host)
        try {
            fun invocation(cmdId: String, count: UInt = 1u) = FfiCommandInvocation(
                commandId = cmdId,
                count = count,
                register = null,
                operator = null,
                target = null,
                charArg = null,
                textArg = null,
                argsJson = null,
            )

            var buffer = TextBufferState(text = "abcdef", cursor = 5)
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

            sendKeys(HardwareKeyInput("space", ctrl = true))
            assertEquals(5, session.emacsMark())
            assertTrue(session.isEmacsMarkActive())
            sendKeys(HardwareKeyInput("a", ctrl = true))
            assertEquals(0, buffer.cursor)
            sendKeys(HardwareKeyInput("d", ctrl = true))
            assertEquals("bcdef", buffer.text)
            assertEquals(4, session.emacsMark())
            assertTrue(session.isEmacsMarkActive())
            sendKeys(HardwareKeyInput("w", ctrl = true))
            assertEquals("f", buffer.text)
            assertEquals("bcde", host.clipboardText)
            assertFalse(session.isEmacsMarkActive())

            session.resetDocumentState()
            buffer = TextBufferState(text = "aaaa", cursor = 3)
            sendKeys(HardwareKeyInput("space", ctrl = true))
            sendKeys(HardwareKeyInput("a", ctrl = true))
            sendKeys(HardwareKeyInput("d", ctrl = true))
            assertEquals("aaa", buffer.text)
            assertEquals(2, session.emacsMark())

            session.resetDocumentState()
            buffer = TextBufferState(text = "abcdef", cursor = 5)
            sendKeys(HardwareKeyInput("space", ctrl = true))
            buffer = buffer.collapseTo(0)
            buffer = session.applyInvocation(buffer, invocation("editor.insert_newline")).state
            assertEquals("\nabcdef", buffer.text)
            assertEquals(6, session.emacsMark())
            sendKeys(HardwareKeyInput("/", ctrl = true))
            assertEquals("abcdef", buffer.text)
            assertEquals(5, session.emacsMark())

            host.clipboardText = "XY"
            buffer = buffer.collapseTo(0)
            buffer = session.applyInvocation(buffer, invocation("editor.paste")).state
            assertEquals("XYabcdef", buffer.text)
            assertEquals(7, session.emacsMark())
            buffer = buffer.collapseTo(2)
            buffer = session.applyInvocation(buffer, invocation("editor.delete_backward")).state
            assertEquals("Xabcdef", buffer.text)
            assertEquals(6, session.emacsMark())

            session.resetDocumentState()
            buffer = TextBufferState(text = "hello world", cursor = 8)
            sendKeys(HardwareKeyInput("space", ctrl = true))
            assertEquals(8, session.emacsMark())
            buffer = TextBufferState(text = buffer.text, cursor = 0, selectionEnd = 5)
            buffer = session.applyInvocation(buffer, invocation("editor.toggle_bold")).state
            assertEquals("**hello** world", buffer.text)
            assertEquals(12, session.emacsMark())

            session.resetDocumentState()
            buffer = TextBufferState(text = "abcdef", cursor = 5)
            sendKeys(HardwareKeyInput("space", ctrl = true))
            buffer = buffer.collapseTo(0)
            sendKeys(HardwareKeyInput("d", ctrl = true))
            assertEquals("bcdef", buffer.text)
            assertEquals(4, session.emacsMark())
            sendKeys(HardwareKeyInput("/", ctrl = true))
            assertEquals("abcdef", buffer.text)
            assertEquals(5, session.emacsMark())
            buffer = session.applyInvocation(buffer, invocation("editor.redo")).state
            assertEquals("bcdef", buffer.text)
            assertEquals(4, session.emacsMark())

            val killYankSession = KeymapInvocationSession(host)
            buffer = TextBufferState(text = "one\nalpha beta\ngamma", cursor = 0)
            buffer = killYankSession.dispatch(
                initialState = buffer,
                result = bridge.processKey(HardwareKeyInput("k", ctrl = true), hasActiveComposition = false),
                keymapMode = bridge.keymapMode,
            )
            assertEquals("\nalpha beta\ngamma", buffer.text)
            buffer = TextBufferState(text = "alpha beta\ngamma", cursor = 12)
            buffer = killYankSession.dispatch(
                initialState = buffer,
                result = bridge.processKey(HardwareKeyInput("space", ctrl = true), hasActiveComposition = false),
                keymapMode = bridge.keymapMode,
            )
            assertEquals(12, killYankSession.emacsMark())
            buffer = buffer.collapseTo(0)
            buffer = killYankSession.dispatch(
                initialState = buffer,
                result = bridge.processKey(HardwareKeyInput("k", ctrl = true), hasActiveComposition = false),
                keymapMode = bridge.keymapMode,
            )
            assertEquals("\ngamma", buffer.text)
            assertEquals(2, killYankSession.emacsMark())
            buffer = killYankSession.dispatch(
                initialState = buffer,
                result = bridge.processKey(HardwareKeyInput("y", ctrl = true), hasActiveComposition = false),
                keymapMode = bridge.keymapMode,
            )
            assertEquals("alpha beta\ngamma", buffer.text)
            assertEquals(12, killYankSession.emacsMark())
            buffer = killYankSession.dispatch(
                initialState = buffer,
                result = bridge.processKey(HardwareKeyInput("y", alt = true), hasActiveComposition = false),
                keymapMode = bridge.keymapMode,
            )
            assertEquals("one\ngamma", buffer.text)
            assertEquals(5, killYankSession.emacsMark())
        } finally {
            bridge.close()
        }
    }

    @Test
    fun emacsOverlayKeyboardQuitPropagatesToSessionAndCollapsesSelection() {
        val blobsDir = tempFolder.newFolder("blobs-emacs-overlay-quit").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                state.setKeymapMode(FfiKeymapMode.EMACS)
                val note = state.createNote(title = "Overlay Quit Note", content = "alpha beta gamma")
                requireNotNull(note)
                state.selectItem(note.item.id)
                state.updateEditorFocus(true)

                val bridge = AndroidKeymapBridge(FfiKeymapMode.EMACS)
                val host = InMemoryEditorCommandHost()
                val session = KeymapInvocationSession(host)
                val tracker = KeyboardQuitSignalTracker(state.uiState.value.emacsKeyboardQuitToken)
                try {
                    var buffer = TextBufferState(text = "alpha beta gamma", cursor = 0)

                    fun sendKeys(vararg keys: HardwareKeyInput) {
                        for (key in keys) {
                            val prevMode = bridge.vimMode
                            val res = bridge.processKey(key, hasActiveComposition = false)
                            buffer = session.dispatch(
                                initialState = buffer,
                                result = res,
                                previousVimMode = prevMode,
                                keymapMode = bridge.keymapMode,
                                onExecuteCommand = state::dispatchCommand,
                            )
                        }
                    }

                    sendKeys(HardwareKeyInput("space", ctrl = true))
                    repeat(5) {
                        sendKeys(HardwareKeyInput("f", ctrl = true))
                    }
                    assertTrue(session.isEmacsMarkActive())
                    assertEquals(0, session.emacsMark())
                    assertEquals(5, buffer.cursor)

                    state.dispatchCommand("emacs.isearch_forward")
                    state.updateEditorFocus(false)
                    state.updateEditorFindQuery("gamma")
                    assertTrue(state.uiState.value.isEditorFindVisible)
                    assertEquals(11, state.uiState.value.editorDraft.selectionStart)
                    assertEquals(16, state.uiState.value.editorDraft.selectionEnd)
                    buffer = TextBufferState(text = buffer.text, cursor = 11, selectionEnd = 16)

                    val tokenBeforeFindQuit = state.uiState.value.emacsKeyboardQuitToken
                    assertTrue(
                        handleEditorFindBarEmacsIsearchKey(
                            key = Key.G,
                            isKeyDown = true,
                            isCtrlPressed = true,
                            isAltPressed = false,
                            isShiftPressed = false,
                            isMetaPressed = false,
                            state = state.uiState.value,
                            onExecuteCommand = state::dispatchCommand,
                        ),
                    )
                    assertFalse(state.uiState.value.isEditorFindVisible)
                    assertEquals(tokenBeforeFindQuit + 1L, state.uiState.value.emacsKeyboardQuitToken)
                    assertEquals(11, state.uiState.value.editorDraft.selectionStart)
                    assertEquals(11, state.uiState.value.editorDraft.selectionEnd)

                    assertTrue(
                        tracker.consumeIfChanged(
                            token = state.uiState.value.emacsKeyboardQuitToken,
                            session = session,
                            readState = { buffer },
                            applyState = { next, _ -> buffer = next },
                        ),
                    )
                    assertFalse(session.isEmacsMarkActive())
                    assertEquals(11, buffer.cursor)
                    assertEquals(11, buffer.selectionEnd)
                    assertFalse(
                        tracker.consumeIfChanged(
                            token = state.uiState.value.emacsKeyboardQuitToken,
                            session = session,
                            readState = { buffer },
                            applyState = { next, _ -> buffer = next },
                        ),
                    )

                    sendKeys(HardwareKeyInput("w", ctrl = true))
                    assertEquals("alpha beta gamma", buffer.text)

                    buffer = buffer.collapseTo(0)
                    sendKeys(HardwareKeyInput("space", ctrl = true))
                    repeat(4) {
                        sendKeys(HardwareKeyInput("f", ctrl = true))
                    }
                    assertTrue(session.isEmacsMarkActive())
                    state.openCommandPalette()
                    assertTrue(state.uiState.value.isCommandPaletteVisible)
                    val tokenBeforePaletteQuit = state.uiState.value.emacsKeyboardQuitToken
                    assertTrue(
                        handleCommandPaletteEmacsQuitKey(
                            key = Key.G,
                            isKeyDown = true,
                            isCtrlPressed = true,
                            isAltPressed = false,
                            isShiftPressed = false,
                            isMetaPressed = false,
                            keymapMode = state.uiState.value.keymapMode,
                            isAppLocked = state.uiState.value.isAppLocked,
                            onExecuteCommand = state::dispatchCommand,
                        ),
                    )
                    assertFalse(state.uiState.value.isCommandPaletteVisible)
                    assertEquals(tokenBeforePaletteQuit + 1L, state.uiState.value.emacsKeyboardQuitToken)
                    assertTrue(
                        tracker.consumeIfChanged(
                            token = state.uiState.value.emacsKeyboardQuitToken,
                            session = session,
                            readState = { buffer },
                            applyState = { next, _ -> buffer = next },
                        ),
                    )
                    assertFalse(session.isEmacsMarkActive())
                    sendKeys(HardwareKeyInput("w", ctrl = true))
                    assertEquals("alpha beta gamma", buffer.text)
                } finally {
                    bridge.close()
                }
            }
        }
    }

    @Test
    fun emacsExactCoordinateExternalEditsAdjustMarksOnRepeatedText() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.EMACS)
        val host = InMemoryEditorCommandHost()
        val session = KeymapInvocationSession(host)
        val tracker = ExternalEditTracker()
        try {
            var buffer = TextBufferState(text = "aaaa", cursor = 2)
            buffer = session.dispatch(
                initialState = buffer,
                result = bridge.processKey(HardwareKeyInput("space", ctrl = true), hasActiveComposition = false),
                keymapMode = bridge.keymapMode,
            )
            assertEquals(2, session.emacsMark())

            val beforeInsertAtStart = buffer.collapseTo(0)
            tracker.onBeforeTextChanged(
                text = beforeInsertAtStart.text,
                selectionStart = beforeInsertAtStart.cursor,
                selectionEnd = beforeInsertAtStart.selectionEnd,
                start = 0,
                count = 0,
                after = 1,
                isBlocked = false,
            )
            tracker.onTextChanged(start = 0, before = 0, count = 1, isBlocked = false)
            val insertPending = requireNotNull(tracker.consumePendingEdit())
            assertEquals(0, insertPending.coordinates.editStart)
            assertEquals(0, insertPending.coordinates.deletedLength)
            assertEquals(1, insertPending.coordinates.insertedLength)

            buffer = TextBufferState(text = "aaaaa", cursor = 1)
            session.recordExternalEdit(
                before = insertPending.before,
                after = buffer,
                editStart = insertPending.coordinates.editStart,
                deletedLength = insertPending.coordinates.deletedLength,
                insertedLength = insertPending.coordinates.insertedLength,
            )
            assertEquals(3, session.emacsMark())

            val beforeDeleteAtStart = buffer.collapseTo(1)
            tracker.onBeforeTextChanged(
                text = beforeDeleteAtStart.text,
                selectionStart = beforeDeleteAtStart.cursor,
                selectionEnd = beforeDeleteAtStart.selectionEnd,
                start = 0,
                count = 1,
                after = 0,
                isBlocked = false,
            )
            tracker.onTextChanged(start = 0, before = 1, count = 0, isBlocked = false)
            val deletePending = requireNotNull(tracker.consumePendingEdit())
            buffer = TextBufferState(text = "aaaa", cursor = 0)
            session.recordExternalEdit(
                before = deletePending.before,
                after = buffer,
                editStart = deletePending.coordinates.editStart,
                deletedLength = deletePending.coordinates.deletedLength,
                insertedLength = deletePending.coordinates.insertedLength,
            )
            assertEquals(2, session.emacsMark())

            val beforeInsertAtEnd = buffer.collapseTo(4)
            buffer = TextBufferState(text = "aaaaa", cursor = 5)
            session.recordExternalEdit(
                before = beforeInsertAtEnd,
                after = buffer,
                editStart = 4,
                deletedLength = 0,
                insertedLength = 1,
            )
            assertEquals(2, session.emacsMark())

            val beforeReplaceMiddle = buffer.collapseTo(1)
            tracker.onBeforeTextChanged(
                text = beforeReplaceMiddle.text,
                selectionStart = beforeReplaceMiddle.cursor,
                selectionEnd = beforeReplaceMiddle.selectionEnd,
                start = 1,
                count = 1,
                after = 1,
                isBlocked = false,
            )
            tracker.onTextChanged(start = 1, before = 1, count = 2, isBlocked = false)
            val replacePending = requireNotNull(tracker.consumePendingEdit())
            assertEquals(1, replacePending.coordinates.editStart)
            assertEquals(1, replacePending.coordinates.deletedLength)
            assertEquals(2, replacePending.coordinates.insertedLength)

            buffer = TextBufferState(text = "abbaaa", cursor = 3)
            session.recordExternalEdit(
                before = replacePending.before,
                after = buffer,
                editStart = replacePending.coordinates.editStart,
                deletedLength = replacePending.coordinates.deletedLength,
                insertedLength = replacePending.coordinates.insertedLength,
            )
            assertEquals(3, session.emacsMark())

            tracker.onBeforeTextChanged(
                text = buffer.text,
                selectionStart = buffer.cursor,
                selectionEnd = buffer.selectionEnd,
                start = 0,
                count = 0,
                after = 1,
                isBlocked = true,
            )
            assertNull(tracker.consumePendingEdit())
        } finally {
            bridge.close()
        }
    }

    @Test
    fun emacsOverlayKeyboardQuitInvalidatesYankPopEligibility() {
        val blobsDir = tempFolder.newFolder("blobs-emacs-quit-yank").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                state.setKeymapMode(FfiKeymapMode.EMACS)
                val note = state.createNote(title = "Overlay Quit Yank", content = "one\ntwo\nthree")
                requireNotNull(note)
                state.selectItem(note.item.id)
                state.updateEditorFocus(true)

                val bridge = AndroidKeymapBridge(FfiKeymapMode.EMACS)
                val host = InMemoryEditorCommandHost()
                val session = KeymapInvocationSession(host)
                val tracker = KeyboardQuitSignalTracker(state.uiState.value.emacsKeyboardQuitToken)
                try {
                    var buffer = TextBufferState(text = "one\ntwo\nthree", cursor = 0)

                    fun sendKeys(vararg keys: HardwareKeyInput) {
                        for (key in keys) {
                            val prevMode = bridge.vimMode
                            val res = bridge.processKey(key, hasActiveComposition = false)
                            buffer = session.dispatch(
                                initialState = buffer,
                                result = res,
                                previousVimMode = prevMode,
                                keymapMode = bridge.keymapMode,
                                onExecuteCommand = state::dispatchCommand,
                            )
                        }
                    }

                    sendKeys(HardwareKeyInput("k", ctrl = true))
                    buffer = buffer.collapseTo(1)
                    sendKeys(HardwareKeyInput("k", ctrl = true))
                    assertEquals("\n\nthree", buffer.text)
                    buffer = buffer.collapseTo(2)
                    sendKeys(HardwareKeyInput("y", ctrl = true))
                    assertEquals("\n\ntwothree", buffer.text)
                    assertTrue(session.isEmacsYankPopEligible())

                    state.openEditorFind(includeReplace = false)
                    assertTrue(
                        handleEditorFindBarEmacsIsearchKey(
                            key = Key.G,
                            isKeyDown = true,
                            isCtrlPressed = true,
                            isAltPressed = false,
                            isShiftPressed = false,
                            isMetaPressed = false,
                            state = state.uiState.value,
                            onExecuteCommand = state::dispatchCommand,
                        ),
                    )
                    assertTrue(
                        tracker.consumeIfChanged(
                            token = state.uiState.value.emacsKeyboardQuitToken,
                            session = session,
                            readState = { buffer },
                            applyState = { next, _ -> buffer = next },
                        ),
                    )
                    assertFalse(session.isEmacsYankPopEligible())

                    sendKeys(HardwareKeyInput("y", alt = true))
                    assertEquals("\n\ntwothree", buffer.text)

                    sendKeys(HardwareKeyInput("y", ctrl = true))
                    assertTrue(session.isEmacsYankPopEligible())
                    val directOutcome = session.applyKeyboardQuit(buffer)
                    buffer = directOutcome.state
                    assertFalse(session.isEmacsYankPopEligible())
                    sendKeys(HardwareKeyInput("y", alt = true))
                    assertEquals("\n\ntwotwothree", buffer.text)
                } finally {
                    bridge.close()
                }
            }
        }
    }
}

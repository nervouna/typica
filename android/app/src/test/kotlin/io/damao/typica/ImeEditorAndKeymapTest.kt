package io.damao.typica

import io.damao.typica.editor.AndroidKeymapBridge
import io.damao.typica.editor.EditorPendingEdit
import io.damao.typica.editor.EditorPendingEditApplier
import io.damao.typica.editor.EditorTextPatch
import io.damao.typica.editor.ExternalSyncDecision
import io.damao.typica.editor.HardwareKeyInput
import io.damao.typica.editor.ImeComposingGuard
import io.damao.typica.editor.MarkdownDecorationMapper
import io.damao.typica.editor.MarkdownSpanRole
import io.damao.typica.editor.TextBufferCommandApplier
import io.damao.typica.editor.TextBufferState
import io.damao.typica.ui.editor.KeymapInvocationDispatcher
import io.damao.typica.ui.theme.toTypicaColors
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.typica_ffi.FfiCommandInvocation
import uniffi.typica_ffi.FfiCommandTarget
import uniffi.typica_ffi.FfiImeSignal
import uniffi.typica_ffi.FfiKeymapMode
import uniffi.typica_ffi.FfiVimMode
import uniffi.typica_ffi.FfiVimMotion
import uniffi.typica_ffi.listSensitiveRemoteKeymapCommands
import uniffi.typica_ffi.resolveTheme
import uniffi.typica_ffi.validateRemoteKeymapOverridesJson

class ImeEditorAndKeymapTest {

    @Test
    fun imeComposingGuardTracksSetComposingTextAndCommitText() {
        val guard = ImeComposingGuard()

        val step1 = guard.onSetComposingText(
            currentText = "Hello ",
            selectionStart = 6,
            selectionEnd = 6,
            text = "ni",
            newCursorPosition = 1,
        )
        assertEquals("Hello ni", step1.text)
        assertEquals(6, step1.compositionStart)
        assertEquals(8, step1.compositionEnd)
        assertEquals(8, step1.selectionStart)
        assertEquals(8, step1.selectionEnd)
        assertTrue(guard.hasActiveComposition)

        val step2 = guard.onSetComposingText(
            currentText = step1.text,
            selectionStart = step1.selectionStart,
            selectionEnd = step1.selectionEnd,
            text = "nihao",
            newCursorPosition = 1,
        )
        assertEquals("Hello nihao", step2.text)
        assertEquals(6, step2.compositionStart)
        assertEquals(11, step2.compositionEnd)
        assertTrue(guard.hasActiveComposition)

        val committed = guard.onCommitText(
            currentText = step2.text,
            selectionStart = step2.selectionStart,
            selectionEnd = step2.selectionEnd,
            text = "你好",
            newCursorPosition = 1,
        )
        assertEquals("Hello 你好", committed.text)
        assertNull(committed.compositionStart)
        assertNull(committed.compositionEnd)
        assertEquals(8, committed.selectionStart)
        assertEquals(8, committed.selectionEnd)
        assertFalse(guard.hasActiveComposition)
    }

    @Test
    fun externalComposeStateUpdatesDoNotResetActiveImeComposition() {
        val guard = ImeComposingGuard()
        guard.markDetailSyncToken(10L)
        guard.onSetComposingText(
            currentText = "中文",
            selectionStart = 2,
            selectionEnd = 2,
            text = "ceshi",
            newCursorPosition = 1,
        )

        val duringComposition = guard.evaluateExternalUpdate(
            editorText = "中文ceshi",
            incomingText = "中文",
            incomingSyncToken = 10L,
            isFocused = true,
        )
        assertEquals(ExternalSyncDecision.DEFER_PRESERVE_COMPOSITION, duringComposition)

        val afterSameTextRecompose = guard.evaluateExternalUpdate(
            editorText = "中文ceshi",
            incomingText = "中文ceshi",
            incomingSyncToken = 10L,
            isFocused = true,
        )
        assertEquals(ExternalSyncDecision.DEFER_PRESERVE_COMPOSITION, afterSameTextRecompose)

        val onItemSwitch = guard.evaluateExternalUpdate(
            editorText = "中文ceshi",
            incomingText = "Next note body",
            incomingSyncToken = 11L,
            isFocused = true,
        )
        assertEquals(ExternalSyncDecision.APPLY_FULL_RESET, onItemSwitch)
    }

    @Test
    fun decorationRangesSplitAroundActiveComposingSpan() {
        val nonComposing = ImeComposingGuard.nonComposingRanges(
            spanStart = 0,
            spanEnd = 20,
            composingStart = 6,
            composingEnd = 11,
        )
        assertEquals(listOf(0 until 6, 11 until 20), nonComposing)

        val untouched = ImeComposingGuard.nonComposingRanges(
            spanStart = 0,
            spanEnd = 5,
            composingStart = 6,
            composingEnd = 11,
        )
        assertEquals(listOf(0 until 5), untouched)

        val fullyInside = ImeComposingGuard.nonComposingRanges(
            spanStart = 7,
            spanEnd = 10,
            composingStart = 6,
            composingEnd = 11,
        )
        assertTrue(fullyInside.isEmpty())
    }

    @Test
    fun markdownDecorationMapperMapsSpansAndPreservesRawSourceAndCjkBoundaries() {
        val source = "# 标题Title\n\n**Bold** *em* `code` [[target-id]] ~~old~~"
        val theme = resolveTheme("light")
        val mapper = MarkdownDecorationMapper()

        val planCursorOnLine0 = mapper.buildPlan(
            source = source,
            theme = theme,
            selectionStart = 2,
            selectionEnd = 2,
        )
        assertEquals(source, planCursorOnLine0.source)
        assertTrue(planCursorOnLine0.runs.any { it.role is MarkdownSpanRole.Heading && it.isOnActiveLine })
        assertTrue(planCursorOnLine0.runs.any { it.role == MarkdownSpanRole.Strong && !it.isOnActiveLine })
        assertTrue(planCursorOnLine0.runs.any { it.role == MarkdownSpanRole.Emphasis })
        assertTrue(planCursorOnLine0.runs.any { it.role == MarkdownSpanRole.InlineCode })
        assertTrue(planCursorOnLine0.runs.any { it.role == MarkdownSpanRole.WikiLink })
        assertTrue(planCursorOnLine0.runs.any { it.role == MarkdownSpanRole.Strikethrough })

        val annotated = mapper.toAnnotatedString(
            source = source,
            colors = theme.toTypicaColors(),
            theme = theme,
            selectionStart = 2,
            selectionEnd = 2,
        )
        assertEquals(source, annotated.text)
        assertTrue(annotated.spanStyles.isNotEmpty())

        val boundaries = MarkdownDecorationMapper.cjkLatinBoundaryLocations("测试Markdown排版123")
        assertEquals(listOf(1, 9, 11), boundaries)
    }

    @Test
    fun keymapBridgeGuardsActiveImeAndExecutesVimAndEmacsShortcuts() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.VIM)
        assertEquals(FfiVimMode.NORMAL, bridge.vimMode)

        val blockedDuringComposition = bridge.processKey(
            input = HardwareKeyInput(key = "i"),
            hasActiveComposition = true,
        )
        assertFalse(blockedDuringComposition.consumed)
        assertEquals(FfiVimMode.NORMAL, bridge.vimMode)

        val enterInsert = bridge.processKey(
            input = HardwareKeyInput(key = "i"),
            hasActiveComposition = false,
        )
        assertTrue(enterInsert.consumed)
        assertEquals(FfiVimMode.INSERT, bridge.vimMode)
        assertEquals(FfiImeSignal.RESTORE_SAVED_INPUT_SOURCE, enterInsert.imeSignal)

        val exitInsert = bridge.processKey(
            input = HardwareKeyInput(key = "escape"),
            hasActiveComposition = false,
        )
        assertTrue(exitInsert.consumed)
        assertEquals(FfiVimMode.NORMAL, bridge.vimMode)
        assertEquals(FfiImeSignal.SWITCH_TO_ASCII_AND_SAVE, exitInsert.imeSignal)

        bridge.setMode(FfiKeymapMode.EMACS)
        val chordPrefix = bridge.processKey(
            input = HardwareKeyInput(key = "x", ctrl = true),
            hasActiveComposition = false,
        )
        assertTrue(chordPrefix.consumed)
        assertNotNull(chordPrefix.pendingHint)

        val chordSave = bridge.processKey(
            input = HardwareKeyInput(key = "s", ctrl = true),
            hasActiveComposition = false,
        )
        assertTrue(chordSave.consumed)
        assertTrue(chordSave.commands.contains("emacs.save_buffer"))

        var buffer = TextBufferState(text = "alpha\nbeta\ngamma", cursor = 7)
        val emacsKill = bridge.processKey(HardwareKeyInput(key = "k", ctrl = true), hasActiveComposition = false)
        assertTrue(emacsKill.consumed)
        buffer = TextBufferCommandApplier.applyAll(buffer, emacsKill.commands)
        assertEquals("alpha\nb\ngamma", buffer.text)
        assertEquals(7, buffer.cursor)

        val emacsLineStart = bridge.processKey(HardwareKeyInput(key = "a", ctrl = true), hasActiveComposition = false)
        buffer = TextBufferCommandApplier.applyAll(buffer, emacsLineStart.commands)
        assertEquals(6, buffer.cursor)

        val emacsForward = bridge.processKey(HardwareKeyInput(key = "f", ctrl = true), hasActiveComposition = false)
        buffer = TextBufferCommandApplier.applyAll(buffer, emacsForward.commands)
        assertEquals(7, buffer.cursor)

        val emacsBackward = bridge.processKey(HardwareKeyInput(key = "b", ctrl = true), hasActiveComposition = false)
        buffer = TextBufferCommandApplier.applyAll(buffer, emacsBackward.commands)
        assertEquals(6, buffer.cursor)

        val emacsNextLine = bridge.processKey(HardwareKeyInput(key = "n", ctrl = true), hasActiveComposition = false)
        buffer = TextBufferCommandApplier.applyAll(buffer, emacsNextLine.commands)
        assertEquals(8, buffer.cursor)

        val emacsPrevLine = bridge.processKey(HardwareKeyInput(key = "p", ctrl = true), hasActiveComposition = false)
        buffer = TextBufferCommandApplier.applyAll(buffer, emacsPrevLine.commands)
        assertEquals(6, buffer.cursor)

        val emacsLineEnd = bridge.processKey(HardwareKeyInput(key = "e", ctrl = true), hasActiveComposition = false)
        buffer = TextBufferCommandApplier.applyAll(buffer, emacsLineEnd.commands)
        assertEquals(7, buffer.cursor)

        bridge.setMode(FfiKeymapMode.VIM)
        var vimBuffer = TextBufferState(text = "one\ntwo\nthree", cursor = 4)
        val vimRight = bridge.processKey(HardwareKeyInput(key = "l"), hasActiveComposition = false)
        vimBuffer = TextBufferCommandApplier.applyAll(vimBuffer, vimRight.commands)
        assertEquals(5, vimBuffer.cursor)

        val vimLeft = bridge.processKey(HardwareKeyInput(key = "h"), hasActiveComposition = false)
        vimBuffer = TextBufferCommandApplier.applyAll(vimBuffer, vimLeft.commands)
        assertEquals(4, vimBuffer.cursor)

        val vimEnd = bridge.processKey(HardwareKeyInput(key = "$"), hasActiveComposition = false)
        vimBuffer = TextBufferCommandApplier.applyAll(vimBuffer, vimEnd.commands)
        assertEquals(7, vimBuffer.cursor)

        val vimStart = bridge.processKey(HardwareKeyInput(key = "0"), hasActiveComposition = false)
        vimBuffer = TextBufferCommandApplier.applyAll(vimBuffer, vimStart.commands)
        assertEquals(4, vimBuffer.cursor)

        val vimDown = bridge.processKey(HardwareKeyInput(key = "j"), hasActiveComposition = false)
        vimBuffer = TextBufferCommandApplier.applyAll(vimBuffer, vimDown.commands)
        assertEquals(8, vimBuffer.cursor)

        val vimUp = bridge.processKey(HardwareKeyInput(key = "k"), hasActiveComposition = false)
        vimBuffer = TextBufferCommandApplier.applyAll(vimBuffer, vimUp.commands)
        assertEquals(4, vimBuffer.cursor)

        val deleteFirstD = bridge.processKey(HardwareKeyInput(key = "d"), hasActiveComposition = false)
        assertTrue(deleteFirstD.consumed)
        val deleteSecondD = bridge.processKey(HardwareKeyInput(key = "d"), hasActiveComposition = false)
        vimBuffer = TextBufferCommandApplier.applyAll(vimBuffer, deleteSecondD.commands)
        assertEquals("one\nthree", vimBuffer.text)
        assertEquals(4, vimBuffer.cursor)
        bridge.close()
    }

    @Test
    fun keymapInvocationDispatcherHonorsInvocationsAndCounts() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.VIM)
        val fallbackCommands = mutableListOf<String>()
        var buffer = TextBufferState(
            text = "alpha\nbeta\ngamma\ndelta\nepsilon",
            cursor = 1,
        )

        fun sendKeys(vararg keys: HardwareKeyInput) {
            for (key in keys) {
                val res = bridge.processKey(key, hasActiveComposition = false)
                buffer = KeymapInvocationDispatcher.dispatch(
                    initialState = buffer,
                    result = res,
                    onExecuteCommand = { fallbackCommands.add(it) },
                )
            }
        }

        sendKeys(HardwareKeyInput("3"), HardwareKeyInput("j"))
        assertEquals(18, buffer.cursor)
        assertTrue(fallbackCommands.isEmpty())

        sendKeys(HardwareKeyInput("2"), HardwareKeyInput("k"))
        assertEquals(7, buffer.cursor)

        sendKeys(HardwareKeyInput("2"), HardwareKeyInput("d"), HardwareKeyInput("d"))
        assertEquals("alpha\ndelta\nepsilon", buffer.text)
        assertEquals(6, buffer.cursor)

        sendKeys(HardwareKeyInput("3"), HardwareKeyInput("l"))
        assertEquals(9, buffer.cursor)

        sendKeys(HardwareKeyInput("2"), HardwareKeyInput("x"))
        assertEquals("alpha\ndel\nepsilon", buffer.text)
        assertEquals(9, buffer.cursor)

        buffer = TextBufferState(text = "one two three four", cursor = 0)
        sendKeys(HardwareKeyInput("2"), HardwareKeyInput("d"), HardwareKeyInput("w"))
        assertEquals("three four", buffer.text)
        assertEquals(0, buffer.cursor)

        sendKeys(HardwareKeyInput("5"), HardwareKeyInput("k"))
        assertEquals(0, buffer.cursor)
        assertTrue(fallbackCommands.isEmpty())

        sendKeys(HardwareKeyInput("i"))
        assertEquals(listOf("vim.enter_insert"), fallbackCommands)

        bridge.setMode(FfiKeymapMode.EMACS)
        fallbackCommands.clear()
        buffer = TextBufferState(text = "abcdef", cursor = 0)
        sendKeys(
            HardwareKeyInput("u", ctrl = true),
            HardwareKeyInput("f", ctrl = true),
        )
        assertEquals(4, buffer.cursor)

        sendKeys(
            HardwareKeyInput("x", ctrl = true),
            HardwareKeyInput("s", ctrl = true),
        )
        assertEquals(listOf("emacs.save_buffer"), fallbackCommands)

        bridge.close()
    }

    @Test
    fun upwardOperatorDeleteClampsToActualLinesMoved() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.VIM)
        var buffer = TextBufferState(
            text = "alpha\nbeta\ngamma\ndelta",
            cursor = 7,
        )

        fun sendKeys(vararg keys: HardwareKeyInput) {
            for (key in keys) {
                val res = bridge.processKey(key, hasActiveComposition = false)
                buffer = KeymapInvocationDispatcher.dispatch(
                    initialState = buffer,
                    result = res,
                )
            }
        }

        sendKeys(HardwareKeyInput("d"), HardwareKeyInput("3"), HardwareKeyInput("k"))
        assertEquals("gamma\ndelta", buffer.text)
        assertEquals(0, buffer.cursor)

        buffer = TextBufferState(
            text = "alpha\nbeta\ngamma\ndelta",
            cursor = 2,
        )
        sendKeys(HardwareKeyInput("d"), HardwareKeyInput("3"), HardwareKeyInput("k"))
        assertEquals("beta\ngamma\ndelta", buffer.text)
        assertEquals(0, buffer.cursor)

        bridge.close()
    }

    @Test
    fun characterMotionsAndDeletesRespectUnicodeCodePoints() {
        fun assertNoUnpairedSurrogates(value: String) {
            var index = 0
            while (index < value.length) {
                val ch = value[index]
                if (Character.isHighSurrogate(ch)) {
                    assertTrue(index + 1 < value.length)
                    assertTrue(Character.isLowSurrogate(value[index + 1]))
                    index += 2
                } else {
                    assertFalse(Character.isLowSurrogate(ch))
                    index += 1
                }
            }
        }

        fun invoke(
            commandId: String,
            state: TextBufferState,
            count: UInt = 1u,
            target: FfiCommandTarget? = null,
        ): TextBufferState {
            val outcome = KeymapInvocationDispatcher.applyInvocation(
                state,
                FfiCommandInvocation(
                    commandId = commandId,
                    count = count,
                    register = null,
                    operator = null,
                    target = target,
                    charArg = null,
                    textArg = null,
                    argsJson = null,
                ),
            )
            assertTrue(outcome.handled)
            assertNoUnpairedSurrogates(outcome.state.text)
            return outcome.state
        }

        val bridge = AndroidKeymapBridge(FfiKeymapMode.VIM)
        var buffer = TextBufferState(text = "😀abc", cursor = 0)
        val xRes = bridge.processKey(HardwareKeyInput("x"), hasActiveComposition = false)
        val afterX = KeymapInvocationDispatcher.dispatch(buffer, xRes)
        assertEquals("abc", afterX.text)
        assertEquals(0, afterX.cursor)
        assertNoUnpairedSurrogates(afterX.text)

        val afterDeleteChar = invoke("vim.delete_char", buffer)
        assertEquals("abc", afterDeleteChar.text)
        assertEquals(0, afterDeleteChar.cursor)

        val afterForward = invoke("emacs.delete_forward_char", buffer)
        assertEquals("abc", afterForward.text)
        assertEquals(0, afterForward.cursor)

        val afterEditorForward = invoke("editor.delete_forward", buffer)
        assertEquals("abc", afterEditorForward.text)
        assertEquals(0, afterEditorForward.cursor)

        val afterEmojiCursor = TextBufferState(text = "😀abc", cursor = 2)
        val afterVimBack = invoke("vim.delete_char_backward", afterEmojiCursor)
        assertEquals("abc", afterVimBack.text)
        assertEquals(0, afterVimBack.cursor)

        val afterEditorBack = invoke("editor.delete_backward", afterEmojiCursor)
        assertEquals("abc", afterEditorBack.text)
        assertEquals(0, afterEditorBack.cursor)

        val afterMotionRight = invoke(
            "vim.delete_motion",
            buffer,
            target = FfiCommandTarget.Motion(FfiVimMotion.Right),
        )
        assertEquals("abc", afterMotionRight.text)
        assertEquals(0, afterMotionRight.cursor)

        val afterMotionLeft = invoke(
            "vim.delete_motion",
            afterEmojiCursor,
            target = FfiCommandTarget.Motion(FfiVimMotion.Left),
        )
        assertEquals("abc", afterMotionLeft.text)
        assertEquals(0, afterMotionLeft.cursor)

        val movedRight = invoke("vim.move_right", buffer)
        assertEquals(2, movedRight.cursor)
        val movedLeft = invoke("vim.move_left", movedRight)
        assertEquals(0, movedLeft.cursor)

        val insertAfter = invoke("vim.enter_insert_after", buffer)
        assertEquals(2, insertAfter.cursor)

        val afterWordEnd = invoke(
            "vim.delete_motion",
            TextBufferState(text = "a 😀", cursor = 0),
            target = FfiCommandTarget.Motion(FfiVimMotion.WordEnd),
        )
        assertEquals("", afterWordEnd.text)
        assertEquals(0, afterWordEnd.cursor)

        bridge.close()
    }

    @Test
    fun vimChangeAndDeleteWordForwardPreserveTrailingSpaceAndLineEndings() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.VIM)
        var buffer = TextBufferState(text = "one two", cursor = 0)

        fun sendKeys(vararg keys: HardwareKeyInput) {
            for (key in keys) {
                val res = bridge.processKey(key, hasActiveComposition = false)
                buffer = KeymapInvocationDispatcher.dispatch(
                    initialState = buffer,
                    result = res,
                )
            }
        }

        sendKeys(HardwareKeyInput("c"), HardwareKeyInput("w"))
        assertEquals(FfiVimMode.INSERT, bridge.vimMode)
        assertEquals(" two", buffer.text)
        assertEquals(0, buffer.cursor)

        sendKeys(HardwareKeyInput("escape"))
        assertEquals(FfiVimMode.NORMAL, bridge.vimMode)

        buffer = TextBufferState(text = "one\n  two", cursor = 0)
        sendKeys(HardwareKeyInput("c"), HardwareKeyInput("w"))
        assertEquals(FfiVimMode.INSERT, bridge.vimMode)
        assertEquals("\n  two", buffer.text)
        assertEquals(0, buffer.cursor)

        sendKeys(HardwareKeyInput("escape"))
        buffer = TextBufferState(text = "one two three", cursor = 0)
        sendKeys(HardwareKeyInput("2"), HardwareKeyInput("c"), HardwareKeyInput("w"))
        assertEquals(FfiVimMode.INSERT, bridge.vimMode)
        assertEquals(" three", buffer.text)
        assertEquals(0, buffer.cursor)

        sendKeys(HardwareKeyInput("escape"))
        buffer = TextBufferState(text = "one   two", cursor = 3)
        sendKeys(HardwareKeyInput("c"), HardwareKeyInput("w"))
        assertEquals(FfiVimMode.INSERT, bridge.vimMode)
        assertEquals("onetwo", buffer.text)
        assertEquals(3, buffer.cursor)

        sendKeys(HardwareKeyInput("escape"))
        buffer = TextBufferState(text = "one\n  two", cursor = 0)
        sendKeys(HardwareKeyInput("d"), HardwareKeyInput("w"))
        assertEquals(FfiVimMode.NORMAL, bridge.vimMode)
        assertEquals("\n  two", buffer.text)
        assertEquals(0, buffer.cursor)

        buffer = TextBufferState(text = "one two\n  three", cursor = 4)
        sendKeys(HardwareKeyInput("d"), HardwareKeyInput("w"))
        assertEquals("one \n  three", buffer.text)
        assertEquals(4, buffer.cursor)

        buffer = TextBufferState(text = "one\ntwo\n  three", cursor = 0)
        sendKeys(HardwareKeyInput("2"), HardwareKeyInput("d"), HardwareKeyInput("w"))
        assertEquals("\n  three", buffer.text)
        assertEquals(0, buffer.cursor)

        buffer = TextBufferState(text = "one two\nthree four", cursor = 4)
        sendKeys(HardwareKeyInput("2"), HardwareKeyInput("d"), HardwareKeyInput("w"))
        assertEquals("one four", buffer.text)
        assertEquals(4, buffer.cursor)

        buffer = TextBufferState(text = "one\n  two", cursor = 3)
        sendKeys(HardwareKeyInput("d"), HardwareKeyInput("w"))
        assertEquals("onetwo", buffer.text)
        assertEquals(3, buffer.cursor)

        bridge.close()
    }

    @Test
    fun vimChangeLinewiseMotionsPreserveBlankReplacementLineWhileDeleteRemovesLines() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.VIM)
        var buffer = TextBufferState(text = "alpha\nbeta\ngamma", cursor = 0)

        fun sendKeys(vararg keys: HardwareKeyInput) {
            for (key in keys) {
                val res = bridge.processKey(key, hasActiveComposition = false)
                buffer = KeymapInvocationDispatcher.dispatch(
                    initialState = buffer,
                    result = res,
                )
            }
        }

        sendKeys(HardwareKeyInput("c"), HardwareKeyInput("j"))
        assertEquals(FfiVimMode.INSERT, bridge.vimMode)
        assertEquals("\ngamma", buffer.text)
        assertEquals(0, buffer.cursor)

        sendKeys(HardwareKeyInput("escape"))
        buffer = TextBufferState(text = "alpha\nbeta\ngamma\ndelta", cursor = 7)
        sendKeys(HardwareKeyInput("c"), HardwareKeyInput("j"))
        assertEquals(FfiVimMode.INSERT, bridge.vimMode)
        assertEquals("alpha\n\ndelta", buffer.text)
        assertEquals(6, buffer.cursor)

        sendKeys(HardwareKeyInput("escape"))
        buffer = TextBufferState(text = "alpha\nbeta\ngamma", cursor = 7)
        sendKeys(HardwareKeyInput("c"), HardwareKeyInput("k"))
        assertEquals(FfiVimMode.INSERT, bridge.vimMode)
        assertEquals("\ngamma", buffer.text)
        assertEquals(0, buffer.cursor)

        sendKeys(HardwareKeyInput("escape"))
        buffer = TextBufferState(text = "alpha\nbeta", cursor = 0)
        sendKeys(HardwareKeyInput("c"), HardwareKeyInput("j"))
        assertEquals(FfiVimMode.INSERT, bridge.vimMode)
        assertEquals("", buffer.text)
        assertEquals(0, buffer.cursor)

        sendKeys(HardwareKeyInput("escape"))
        buffer = TextBufferState(text = "alpha\nbeta\ngamma", cursor = 0)
        sendKeys(HardwareKeyInput("d"), HardwareKeyInput("j"))
        assertEquals(FfiVimMode.NORMAL, bridge.vimMode)
        assertEquals("gamma", buffer.text)
        assertEquals(0, buffer.cursor)

        bridge.close()
    }

    @Test
    fun remoteKeymapOverridesRejectsUnapprovedSensitiveCommandsAndPreservesPriorOverrides() {
        val safeOverrides =
            "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+p\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"Prior\",\"url\":\"https://prior.example\"}}]}"
        val sensitiveOverrides =
            "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+d\",\"command\":\"item.delete\"},{\"keys\":\"Ctrl+Alt+l\",\"command\":\"app.lock_vault\"}]}"

        assertEquals(emptyList<String>(), listSensitiveRemoteKeymapCommands(safeOverrides))
        assertEquals(
            listOf("item.delete", "app.lock_vault"),
            listSensitiveRemoteKeymapCommands(sensitiveOverrides),
        )
        validateRemoteKeymapOverridesJson(safeOverrides, locallyApproved = false)
        assertTrue(
            runCatching {
                validateRemoteKeymapOverridesJson(sensitiveOverrides, locallyApproved = false)
            }.isFailure
        )
        validateRemoteKeymapOverridesJson(sensitiveOverrides, locallyApproved = true)

        val bridge = AndroidKeymapBridge(FfiKeymapMode.DEFAULT)
        try {
            bridge.setRemoteOverridesJson(safeOverrides, locallyApproved = false)
            assertEquals(safeOverrides, bridge.overridesJson)
            assertFalse(bridge.overridesAreLocallyApproved)

            val priorHit = bridge.processKey(HardwareKeyInput("p", ctrl = true, alt = true), hasActiveComposition = false)
            assertTrue(priorHit.consumed)
            assertEquals(listOf("editor.insert_link"), priorHit.commands)
            val priorBuf = KeymapInvocationDispatcher.dispatch(TextBufferState("", 0), priorHit)
            assertEquals("[Prior](https://prior.example)", priorBuf.text)

            assertTrue(
                runCatching {
                    bridge.setRemoteOverridesJson(sensitiveOverrides, locallyApproved = false)
                }.isFailure
            )
            assertEquals(safeOverrides, bridge.overridesJson)
            assertFalse(bridge.overridesAreLocallyApproved)

            val priorStillActive = bridge.processKey(HardwareKeyInput("p", ctrl = true, alt = true), hasActiveComposition = false)
            assertTrue(priorStillActive.consumed)
            assertEquals(listOf("editor.insert_link"), priorStillActive.commands)
            val blockedDelete = bridge.processKey(HardwareKeyInput("d", ctrl = true, alt = true), hasActiveComposition = false)
            assertFalse(blockedDelete.commands.contains("item.delete"))

            bridge.setRemoteOverridesJson(sensitiveOverrides, locallyApproved = true)
            assertEquals(sensitiveOverrides, bridge.overridesJson)
            assertTrue(bridge.overridesAreLocallyApproved)

            val approvedDelete = bridge.processKey(HardwareKeyInput("d", ctrl = true, alt = true), hasActiveComposition = false)
            assertTrue(approvedDelete.consumed)
            assertEquals(listOf("item.delete"), approvedDelete.commands)
        } finally {
            bridge.close()
        }
    }

    @Test
    fun imeComposingGuardRoutesPendingFindReplacementsWithoutFullReset() {
        val guard = ImeComposingGuard()
        guard.markDetailSyncToken(42L)

        val focusedPending = guard.evaluateExternalUpdate(
            editorText = "alpha beta alpha",
            incomingText = "gamma beta alpha",
            incomingSyncToken = 42L,
            isFocused = true,
            hasPendingEdits = true,
        )
        assertEquals(ExternalSyncDecision.APPLY_PENDING_EDITS, focusedPending)

        val unfocusedPending = guard.evaluateExternalUpdate(
            editorText = "alpha beta alpha",
            incomingText = "gamma beta alpha",
            incomingSyncToken = 42L,
            isFocused = false,
            hasPendingEdits = true,
        )
        assertEquals(ExternalSyncDecision.APPLY_PENDING_EDITS, unfocusedPending)

        val tokenMismatch = guard.evaluateExternalUpdate(
            editorText = "alpha beta alpha",
            incomingText = "other note",
            incomingSyncToken = 43L,
            isFocused = true,
            hasPendingEdits = true,
        )
        assertEquals(ExternalSyncDecision.APPLY_FULL_RESET, tokenMismatch)

        val patches = listOf(
            EditorTextPatch(start = 0, end = 5, replacement = "gamma"),
            EditorTextPatch(start = 11, end = 16, replacement = "omega"),
        )
        assertTrue(EditorPendingEditApplier.arePatchesValid(16, patches))
        assertEquals(
            "gamma beta omega",
            EditorPendingEditApplier.applyPatchesToText("alpha beta alpha", patches),
        )
        assertFalse(
            EditorPendingEditApplier.arePatchesValid(
                10,
                listOf(EditorTextPatch(start = 8, end = 12, replacement = "x")),
            )
        )
        assertFalse(
            EditorPendingEditApplier.arePatchesValid(
                20,
                listOf(
                    EditorTextPatch(start = 2, end = 6, replacement = "a"),
                    EditorTextPatch(start = 5, end = 9, replacement = "b"),
                ),
            )
        )

        val queued = listOf(
            EditorPendingEdit(
                token = 1L,
                detailSyncToken = 42L,
                patches = listOf(EditorTextPatch(start = 0, end = 5, replacement = "gamma")),
                expectedContent = "gamma beta alpha",
                selectionStart = 11,
                selectionEnd = 16,
            ),
            EditorPendingEdit(
                token = 2L,
                detailSyncToken = 42L,
                patches = listOf(EditorTextPatch(start = 11, end = 16, replacement = "gamma")),
                expectedContent = "gamma beta gamma",
                selectionStart = 16,
                selectionEnd = 16,
            ),
        )
        assertEquals(
            "gamma beta gamma",
            EditorPendingEditApplier.applyPendingEditsToText(
                initialText = "alpha beta alpha",
                pendingEdits = queued,
                lastAppliedToken = 0L,
                detailSyncToken = 42L,
            ),
        )
        assertEquals(
            "gamma beta gamma",
            EditorPendingEditApplier.applyPendingEditsToText(
                initialText = "gamma beta alpha",
                pendingEdits = queued,
                lastAppliedToken = 1L,
                detailSyncToken = 42L,
            ),
        )
    }

    @Test
    fun repeatedVimAndEmacsMotionsCollapseSelectionWhileFormattingPreservesRange() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.VIM)
        try {
            var buffer = TextBufferState(text = "  alpha beta\ngamma delta", cursor = 2)
            assertEquals(2, buffer.selectionEnd)

            fun sendVimAndAssertCollapsed(vararg keys: HardwareKeyInput): TextBufferState {
                for (key in keys) {
                    val res = bridge.processKey(key, hasActiveComposition = false)
                    buffer = KeymapInvocationDispatcher.dispatch(buffer, res)
                    assertEquals(buffer.cursor, buffer.selectionEnd)
                }
                return buffer
            }

            sendVimAndAssertCollapsed(HardwareKeyInput("l"))
            assertEquals(3, buffer.cursor)
            sendVimAndAssertCollapsed(HardwareKeyInput("l"))
            assertEquals(4, buffer.cursor)
            sendVimAndAssertCollapsed(HardwareKeyInput("h"))
            assertEquals(3, buffer.cursor)
            sendVimAndAssertCollapsed(HardwareKeyInput("w"))
            assertEquals(8, buffer.cursor)
            sendVimAndAssertCollapsed(HardwareKeyInput("b"))
            assertEquals(2, buffer.cursor)
            sendVimAndAssertCollapsed(HardwareKeyInput("e"))
            assertEquals(6, buffer.cursor)
            sendVimAndAssertCollapsed(HardwareKeyInput("$"))
            assertEquals(12, buffer.cursor)
            sendVimAndAssertCollapsed(HardwareKeyInput("0"))
            assertEquals(0, buffer.cursor)
            sendVimAndAssertCollapsed(HardwareKeyInput("^"))
            assertEquals(2, buffer.cursor)
            sendVimAndAssertCollapsed(HardwareKeyInput("j"))
            assertEquals(15, buffer.cursor)
            sendVimAndAssertCollapsed(HardwareKeyInput("k"))
            assertEquals(2, buffer.cursor)

            sendVimAndAssertCollapsed(HardwareKeyInput("a"))
            assertEquals(3, buffer.cursor)
            sendVimAndAssertCollapsed(HardwareKeyInput("escape"))
            assertEquals(3, buffer.cursor)

            var applierBuffer = TextBufferState(text = "alpha\nbeta", cursor = 1, selectionEnd = 4)
            applierBuffer = TextBufferCommandApplier.applyAll(applierBuffer, listOf("vim.move_right"))
            assertEquals(2, applierBuffer.cursor)
            assertEquals(2, applierBuffer.selectionEnd)
            applierBuffer = TextBufferCommandApplier.applyAll(applierBuffer, listOf("emacs.move_line_end"))
            assertEquals(5, applierBuffer.cursor)
            assertEquals(5, applierBuffer.selectionEnd)
            applierBuffer = TextBufferCommandApplier.applyAll(applierBuffer, listOf("emacs.move_line_start"))
            assertEquals(0, applierBuffer.cursor)
            assertEquals(0, applierBuffer.selectionEnd)
            applierBuffer = TextBufferCommandApplier.applyAll(applierBuffer, listOf("vim.move_doc_end"))
            assertEquals(10, applierBuffer.cursor)
            assertEquals(10, applierBuffer.selectionEnd)
            applierBuffer = TextBufferCommandApplier.applyAll(applierBuffer, listOf("vim.move_doc_start"))
            assertEquals(0, applierBuffer.cursor)
            assertEquals(0, applierBuffer.selectionEnd)

            bridge.setMode(FfiKeymapMode.EMACS)
            buffer = TextBufferState(text = "abcdef", cursor = 0)
            sendVimAndAssertCollapsed(
                HardwareKeyInput("f", ctrl = true),
                HardwareKeyInput("f", ctrl = true),
                HardwareKeyInput("f", ctrl = true),
            )
            assertEquals(3, buffer.cursor)
            sendVimAndAssertCollapsed(HardwareKeyInput("b", ctrl = true))
            assertEquals(2, buffer.cursor)

            bridge.setMode(FfiKeymapMode.DEFAULT)
            val boldRes = bridge.processKey(HardwareKeyInput("b", meta = true), hasActiveComposition = false)
            buffer = KeymapInvocationDispatcher.dispatch(
                initialState = TextBufferState(text = "hello world", cursor = 0, selectionEnd = 5),
                result = boldRes,
            )
            assertEquals("**hello** world", buffer.text)
            assertEquals(2, buffer.cursor)
            assertEquals(7, buffer.selectionEnd)

            bridge.setMode(FfiKeymapMode.VIM)
            sendVimAndAssertCollapsed(HardwareKeyInput("l"), HardwareKeyInput("l"))
            assertEquals(4, buffer.cursor)
            assertEquals(4, buffer.selectionEnd)
        } finally {
            bridge.close()
        }
    }

    @Test
    fun emacsIsearchShortcutsForwardViaKeymapDispatcherWhileChordSaveRemainsIntact() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.EMACS)
        val forwarded = mutableListOf<String>()
        val initialBuffer = TextBufferState(text = "alpha beta alpha", cursor = 3)
        try {
            val forwardRes = bridge.processKey(HardwareKeyInput("s", ctrl = true), hasActiveComposition = false)
            assertTrue(forwardRes.consumed)
            assertEquals(listOf("emacs.isearch_forward"), forwardRes.commands)
            val afterForward = KeymapInvocationDispatcher.dispatch(
                initialState = initialBuffer,
                result = forwardRes,
                onExecuteCommand = { forwarded.add(it) },
            )
            assertEquals(initialBuffer, afterForward)

            val backwardRes = bridge.processKey(HardwareKeyInput("r", ctrl = true), hasActiveComposition = false)
            assertTrue(backwardRes.consumed)
            assertEquals(listOf("emacs.isearch_backward"), backwardRes.commands)
            val afterBackward = KeymapInvocationDispatcher.dispatch(
                initialState = initialBuffer,
                result = backwardRes,
                onExecuteCommand = { forwarded.add(it) },
            )
            assertEquals(initialBuffer, afterBackward)

            val chordPrefix = bridge.processKey(HardwareKeyInput("x", ctrl = true), hasActiveComposition = false)
            assertTrue(chordPrefix.consumed)
            assertNotNull(chordPrefix.pendingHint)
            val afterPrefix = KeymapInvocationDispatcher.dispatch(
                initialState = initialBuffer,
                result = chordPrefix,
                onExecuteCommand = { forwarded.add(it) },
            )
            assertEquals(initialBuffer, afterPrefix)

            val chordSave = bridge.processKey(HardwareKeyInput("s", ctrl = true), hasActiveComposition = false)
            assertTrue(chordSave.consumed)
            assertEquals(listOf("emacs.save_buffer"), chordSave.commands)
            val afterSave = KeymapInvocationDispatcher.dispatch(
                initialState = initialBuffer,
                result = chordSave,
                onExecuteCommand = { forwarded.add(it) },
            )
            assertEquals(initialBuffer, afterSave)

            assertEquals(
                listOf("emacs.isearch_forward", "emacs.isearch_backward", "emacs.save_buffer"),
                forwarded,
            )
        } finally {
            bridge.close()
        }
    }

    @Test
    fun vimSearchCommandsAndCountRepeatsAndEmacsFindFileForwardViaKeymapDispatcher() {
        val bridge = AndroidKeymapBridge(FfiKeymapMode.VIM)
        val forwarded = mutableListOf<String>()
        val initialBuffer = TextBufferState(text = "alpha beta alpha gamma alpha", cursor = 4)
        try {
            val slashRes = bridge.processKey(HardwareKeyInput("/"), hasActiveComposition = false)
            assertTrue(slashRes.consumed)
            assertEquals(listOf("vim.search_forward"), slashRes.commands)
            assertEquals(
                initialBuffer,
                KeymapInvocationDispatcher.dispatch(initialBuffer, slashRes) { forwarded.add(it) },
            )

            val questionRes = bridge.processKey(HardwareKeyInput("?"), hasActiveComposition = false)
            assertTrue(questionRes.consumed)
            assertEquals(listOf("vim.search_backward"), questionRes.commands)
            assertEquals(
                initialBuffer,
                KeymapInvocationDispatcher.dispatch(initialBuffer, questionRes) { forwarded.add(it) },
            )

            val nextRes = bridge.processKey(HardwareKeyInput("n"), hasActiveComposition = false)
            assertTrue(nextRes.consumed)
            assertEquals(listOf("vim.search_next"), nextRes.commands)
            assertEquals(
                initialBuffer,
                KeymapInvocationDispatcher.dispatch(initialBuffer, nextRes) { forwarded.add(it) },
            )

            val prevRes = bridge.processKey(HardwareKeyInput("N", shift = true), hasActiveComposition = false)
            assertTrue(prevRes.consumed)
            assertEquals(listOf("vim.search_prev"), prevRes.commands)
            assertEquals(
                initialBuffer,
                KeymapInvocationDispatcher.dispatch(initialBuffer, prevRes) { forwarded.add(it) },
            )

            val count2 = bridge.processKey(HardwareKeyInput("2"), hasActiveComposition = false)
            assertTrue(count2.consumed)
            val twoNextRes = bridge.processKey(HardwareKeyInput("n"), hasActiveComposition = false)
            assertTrue(twoNextRes.consumed)
            assertEquals(2u, twoNextRes.invocations.single().count)
            KeymapInvocationDispatcher.dispatch(initialBuffer, twoNextRes) { forwarded.add(it) }

            val count3 = bridge.processKey(HardwareKeyInput("3"), hasActiveComposition = false)
            assertTrue(count3.consumed)
            val threePrevRes = bridge.processKey(HardwareKeyInput("N", shift = true), hasActiveComposition = false)
            assertTrue(threePrevRes.consumed)
            assertEquals(3u, threePrevRes.invocations.single().count)
            KeymapInvocationDispatcher.dispatch(initialBuffer, threePrevRes) { forwarded.add(it) }

            bridge.setMode(FfiKeymapMode.EMACS)
            val ctrlX = bridge.processKey(HardwareKeyInput("x", ctrl = true), hasActiveComposition = false)
            assertTrue(ctrlX.consumed)
            val findFileRes = bridge.processKey(HardwareKeyInput("f", ctrl = true), hasActiveComposition = false)
            assertTrue(findFileRes.consumed)
            assertEquals(listOf("emacs.find_file"), findFileRes.commands)
            assertEquals(
                initialBuffer,
                KeymapInvocationDispatcher.dispatch(initialBuffer, findFileRes) { forwarded.add(it) },
            )

            val universalArg = bridge.processKey(HardwareKeyInput("u", ctrl = true), hasActiveComposition = false)
            assertTrue(universalArg.consumed)
            val ctrlXAfterU = bridge.processKey(HardwareKeyInput("x", ctrl = true), hasActiveComposition = false)
            assertTrue(ctrlXAfterU.consumed)
            val countedFindFileRes = bridge.processKey(HardwareKeyInput("f", ctrl = true), hasActiveComposition = false)
            assertTrue(countedFindFileRes.consumed)
            assertEquals(4u, countedFindFileRes.invocations.single().count)
            KeymapInvocationDispatcher.dispatch(initialBuffer, countedFindFileRes) { forwarded.add(it) }

            assertEquals(
                listOf(
                    "vim.search_forward",
                    "vim.search_backward",
                    "vim.search_next",
                    "vim.search_prev",
                    "vim.search_next",
                    "vim.search_next",
                    "vim.search_prev",
                    "vim.search_prev",
                    "vim.search_prev",
                    "emacs.find_file",
                    "emacs.find_file",
                ),
                forwarded,
            )
        } finally {
            bridge.close()
        }
    }
}

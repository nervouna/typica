package io.damao.typica

import androidx.compose.ui.input.key.Key
import io.damao.typica.data.TypicaRepository
import io.damao.typica.editor.AndroidKeymapBridge
import io.damao.typica.editor.EditorFormattingCommands
import io.damao.typica.editor.EditorPendingEditApplier
import io.damao.typica.editor.HardwareKeyInput
import io.damao.typica.editor.TextBufferState
import io.damao.typica.state.AdaptiveLayoutMode
import io.damao.typica.state.CompactRoute
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.state.WindowGeometry
import io.damao.typica.state.WorkspacePaneFocus
import io.damao.typica.ui.InspectorPresentationMode
import io.damao.typica.ui.editor.KeymapInvocationDispatcher
import io.damao.typica.ui.handleEditorFindBarEmacsIsearchKey
import io.damao.typica.ui.handleEditorFindInputSubmitKey
import io.damao.typica.ui.handleWorkspaceShortcutKey
import io.damao.typica.ui.resolveInspectorPresentation
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.typica_ffi.FfiCommandInvocation
import uniffi.typica_ffi.FfiItemKind
import uniffi.typica_ffi.FfiKeymapMode
import java.io.File

class FormattingIndentAndNavigationTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    private fun invokeBufferCommand(
        commandId: String,
        text: String,
        selectionStart: Int,
        selectionEnd: Int = selectionStart,
        count: UInt = 1u,
        argsJson: String? = null,
    ): KeymapInvocationDispatcher.ApplyOutcome {
        return KeymapInvocationDispatcher.applyInvocation(
            state = TextBufferState(
                text = text,
                cursor = selectionStart,
                selectionEnd = selectionEnd,
            ),
            invocation = FfiCommandInvocation(
                commandId = commandId,
                count = count,
                register = null,
                operator = null,
                target = null,
                charArg = null,
                textArg = null,
                argsJson = argsJson,
            ),
        )
    }

    @Test
    fun markdownFormattingCommandsWrapUnwrapAndPreservePendingEdits() {
        val boldWrapped = invokeBufferCommand("editor.toggle_bold", "hello world", 0, 5)
        assertTrue(boldWrapped.handled)
        assertEquals("**hello** world", boldWrapped.state.text)
        assertEquals(2, boldWrapped.state.cursor)
        assertEquals(7, boldWrapped.state.selectionEnd)
        assertEquals(
            boldWrapped.state.text,
            EditorPendingEditApplier.applyPatchesToText("hello world", boldWrapped.patches),
        )

        val boldUnwrappedInnerSel = invokeBufferCommand(
            "editor.toggle_bold",
            boldWrapped.state.text,
            boldWrapped.state.cursor,
            boldWrapped.state.selectionEnd,
        )
        assertTrue(boldUnwrappedInnerSel.handled)
        assertEquals("hello world", boldUnwrappedInnerSel.state.text)
        assertEquals(0, boldUnwrappedInnerSel.state.cursor)
        assertEquals(5, boldUnwrappedInnerSel.state.selectionEnd)

        val boldUnwrappedOuterSel = invokeBufferCommand("editor.toggle_bold", "**hello** world", 0, 9)
        assertEquals("hello world", boldUnwrappedOuterSel.state.text)
        assertEquals(0, boldUnwrappedOuterSel.state.cursor)
        assertEquals(5, boldUnwrappedOuterSel.state.selectionEnd)

        val italicAddedToBold = invokeBufferCommand("editor.toggle_italic", "**hello**", 2, 7)
        assertEquals("***hello***", italicAddedToBold.state.text)
        assertEquals(3, italicAddedToBold.state.cursor)
        assertEquals(8, italicAddedToBold.state.selectionEnd)

        val italicRemovedFromBoldItalic = invokeBufferCommand("editor.toggle_italic", "***hello***", 3, 8)
        assertEquals("**hello**", italicRemovedFromBoldItalic.state.text)
        assertEquals(2, italicRemovedFromBoldItalic.state.cursor)
        assertEquals(7, italicRemovedFromBoldItalic.state.selectionEnd)

        val codeCollapsed = invokeBufferCommand("editor.toggle_code", "abc", 1, 1)
        assertEquals("a``bc", codeCollapsed.state.text)
        assertEquals(2, codeCollapsed.state.cursor)
        assertEquals(2, codeCollapsed.state.selectionEnd)

        val codeCollapsedToggleOff = invokeBufferCommand("editor.toggle_code", "a``bc", 2, 2)
        assertEquals("abc", codeCollapsedToggleOff.state.text)
        assertEquals(1, codeCollapsedToggleOff.state.cursor)
        assertEquals(1, codeCollapsedToggleOff.state.selectionEnd)

        val linkWrapSel = invokeBufferCommand("editor.insert_link", "Read Typica docs", 5, 11)
        assertEquals("Read [Typica](url) docs", linkWrapSel.state.text)
        assertEquals(6, linkWrapSel.state.cursor)
        assertEquals(12, linkWrapSel.state.selectionEnd)

        val linkCollapsed = invokeBufferCommand("editor.insert_link", "See ", 4, 4)
        assertEquals("See [](url)", linkCollapsed.state.text)
        assertEquals(5, linkCollapsed.state.cursor)
        assertEquals(5, linkCollapsed.state.selectionEnd)

        val linkWithArgs = invokeBufferCommand(
            commandId = "editor.insert_link",
            text = "Open here",
            selectionStart = 5,
            selectionEnd = 9,
            argsJson = "{\"text\":\"Typica\",\"url\":\"https://typica.dev\"}",
        )
        assertEquals("Open [Typica](https://typica.dev)", linkWithArgs.state.text)
        assertEquals(linkWithArgs.state.text.length, linkWithArgs.state.cursor)
        assertEquals(linkWithArgs.state.text.length, linkWithArgs.state.selectionEnd)

        val linkUrlOnlyCollapsed = invokeBufferCommand(
            commandId = "editor.insert_link",
            text = "See ",
            selectionStart = 4,
            selectionEnd = 4,
            argsJson = "{\"url\":\"https://typica.dev\"}",
        )
        assertEquals("See [](https://typica.dev)", linkUrlOnlyCollapsed.state.text)
        assertEquals(5, linkUrlOnlyCollapsed.state.cursor)
        assertEquals(5, linkUrlOnlyCollapsed.state.selectionEnd)
        assertEquals(
            linkUrlOnlyCollapsed.state.text,
            EditorPendingEditApplier.applyPatchesToText("See ", linkUrlOnlyCollapsed.patches),
        )

        val linkUrlOnlyWrapSel = invokeBufferCommand(
            commandId = "editor.insert_link",
            text = "Read Typica docs",
            selectionStart = 5,
            selectionEnd = 11,
            argsJson = "{\"url\":\"https://typica.dev\"}",
        )
        assertEquals("Read [Typica](https://typica.dev) docs", linkUrlOnlyWrapSel.state.text)
        assertEquals(6, linkUrlOnlyWrapSel.state.cursor)
        assertEquals(12, linkUrlOnlyWrapSel.state.selectionEnd)
        assertEquals(
            linkUrlOnlyWrapSel.state.text,
            EditorPendingEditApplier.applyPatchesToText("Read Typica docs", linkUrlOnlyWrapSel.patches),
        )

        val linkBlankTextWithUrl = invokeBufferCommand(
            commandId = "editor.insert_link",
            text = "Visit ",
            selectionStart = 6,
            selectionEnd = 6,
            argsJson = "{\"text\":\"   \",\"url\":\"https://typica.dev\"}",
        )
        assertEquals("Visit [](https://typica.dev)", linkBlankTextWithUrl.state.text)
        assertEquals(7, linkBlankTextWithUrl.state.cursor)
        assertEquals(7, linkBlankTextWithUrl.state.selectionEnd)

        val bridge = AndroidKeymapBridge(FfiKeymapMode.DEFAULT)
        try {
            val cmdBold = bridge.processKey(HardwareKeyInput("b", meta = true), hasActiveComposition = false)
            assertTrue(cmdBold.consumed)
            assertEquals(listOf("editor.toggle_bold"), cmdBold.commands)
            val afterKey = KeymapInvocationDispatcher.dispatch(
                initialState = TextBufferState("alpha", 0, 5),
                result = cmdBold,
            )
            assertEquals("**alpha**", afterKey.text)
            assertEquals(2, afterKey.cursor)
            assertEquals(7, afterKey.selectionEnd)
        } finally {
            bridge.close()
        }

        val blobsDir = tempFolder.newFolder("blobs-fmt").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                val note = state.createNote(title = "Format Note", content = "hello world")
                requireNotNull(note)
                state.selectItem(note.item.id)
                state.updateEditorSelection(0, 5)
                val syncToken = state.uiState.value.editorDraft.detailSyncToken

                state.dispatchCommand("editor.toggle_bold")
                val afterBold = state.uiState.value.editorDraft
                assertEquals(syncToken, afterBold.detailSyncToken)
                assertEquals("**hello** world", afterBold.content)
                assertEquals(2, afterBold.selectionStart)
                assertEquals(7, afterBold.selectionEnd)
                assertTrue(afterBold.isDirty)
                assertEquals(1, afterBold.pendingEdits.size)
                assertEquals(
                    afterBold.content,
                    EditorPendingEditApplier.applyPatchesToText("hello world", afterBold.pendingEdits.last().patches),
                )

                state.dispatchCommand("editor.toggle_italic")
                val afterItalic = state.uiState.value.editorDraft
                assertEquals("***hello*** world", afterItalic.content)
                assertEquals(2, afterItalic.pendingEdits.size)

                state.dispatchCommand("editor.toggle_italic")
                state.dispatchCommand("editor.toggle_bold")
                assertEquals("hello world", state.uiState.value.editorDraft.content)

                state.updateEditorSelection(6, 11)
                state.dispatchCommand("editor.toggle_code")
                assertEquals("hello `world`", state.uiState.value.editorDraft.content)

                state.dispatchCommand("editor.insert_link")
                assertEquals("hello `[world](url)`", state.uiState.value.editorDraft.content)

                state.updateEditorSelection(0, 5)
                assertTrue(
                    state.applyEditorFormattingCommand(
                        "editor.insert_link",
                        "{\"url\":\"https://typica.dev\"}",
                    ),
                )
                assertEquals("[hello](https://typica.dev) `[world](url)`", state.uiState.value.editorDraft.content)
                assertEquals(1, state.uiState.value.editorDraft.selectionStart)
                assertEquals(6, state.uiState.value.editorDraft.selectionEnd)

                val endPos = state.uiState.value.editorDraft.content.length
                state.updateEditorSelection(endPos, endPos)
                assertTrue(
                    state.applyEditorFormattingCommand(
                        "editor.insert_link",
                        "{\"url\":\"https://docs.typica.dev\"}",
                    ),
                )
                assertEquals(
                    "[hello](https://typica.dev) `[world](url)`[](https://docs.typica.dev)",
                    state.uiState.value.editorDraft.content,
                )
                assertEquals(
                    "[hello](https://typica.dev) `[world](url)`[".length,
                    state.uiState.value.editorDraft.selectionStart,
                )
                assertEquals(
                    state.uiState.value.editorDraft.selectionStart,
                    state.uiState.value.editorDraft.selectionEnd,
                )
                assertEquals(
                    state.uiState.value.editorDraft.content,
                    EditorPendingEditApplier.applyPendingEditsToText(
                        initialText = "hello world",
                        pendingEdits = state.uiState.value.editorDraft.pendingEdits,
                        lastAppliedToken = 0L,
                        detailSyncToken = syncToken,
                    ),
                )

                val sha = repo.registerLocalBlob("image/png", byteArrayOf(1, 2, 3), pinned = true)
                val img = repo.createItemWithBlob(
                    title = "Img",
                    content = "{\"caption\":\"img\"}",
                    kind = FfiItemKind.IMAGE,
                    blobSha256 = sha,
                    mimeType = "image/png",
                )
                state.selectItem(img.item.id)
                val beforeImgContent = state.uiState.value.editorDraft.content
                state.dispatchCommand("editor.toggle_bold")
                assertEquals(beforeImgContent, state.uiState.value.editorDraft.content)
                assertFalse(state.uiState.value.editorDraft.isDirty)
            }
        }
    }

    @Test
    fun lineIndentAndOutdentRespectCountSelectionsAndPendingEdits() {
        val collapsedIndent = invokeBufferCommand("editor.indent", "alpha\nbeta", 0, 0)
        assertTrue(collapsedIndent.handled)
        assertEquals("  alpha\nbeta", collapsedIndent.state.text)
        assertEquals(2, collapsedIndent.state.cursor)
        assertEquals(2, collapsedIndent.state.selectionEnd)

        val multiIndent = invokeBufferCommand("editor.indent", "alpha\nbeta\ngamma", 2, 10, count = 2u)
        assertEquals("    alpha\n    beta\ngamma", multiIndent.state.text)
        assertEquals(6, multiIndent.state.cursor)
        assertEquals(18, multiIndent.state.selectionEnd)
        assertEquals(
            multiIndent.state.text,
            EditorPendingEditApplier.applyPatchesToText("alpha\nbeta\ngamma", multiIndent.patches),
        )

        val boundaryIndent = invokeBufferCommand("editor.indent", "alpha\nbeta", 0, 6)
        assertEquals("  alpha\nbeta", boundaryIndent.state.text)

        val multiOutdent = invokeBufferCommand("editor.outdent", "\talpha\n  beta\n gamma", 0, 20)
        assertEquals("alpha\nbeta\ngamma", multiOutdent.state.text)
        assertEquals(0, multiOutdent.state.cursor)
        assertEquals(16, multiOutdent.state.selectionEnd)

        val noopOutdent = EditorFormattingCommands.applyCommand("editor.outdent", "plain", 2, 2)
        assertNotNull(noopOutdent)
        assertTrue(noopOutdent!!.patches.isEmpty())
        assertEquals("plain", noopOutdent.text)

        val blobsDir = tempFolder.newFolder("blobs-indent").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                val jsonNote = state.createNote(
                    title = "Indent Json",
                    content = "{\n\"a\": 1\n}",
                    kind = FfiItemKind.JSON,
                )
                requireNotNull(jsonNote)
                state.selectItem(jsonNote.item.id)
                val syncToken = state.uiState.value.editorDraft.detailSyncToken

                state.dispatchCommand("editor.outdent")
                assertFalse(state.uiState.value.editorDraft.isDirty)
                assertTrue(state.uiState.value.editorDraft.pendingEdits.isEmpty())

                state.updateEditorSelection(2, 8)
                state.dispatchCommand("editor.indent")
                val afterIndent = state.uiState.value.editorDraft
                assertEquals(syncToken, afterIndent.detailSyncToken)
                assertEquals("{\n  \"a\": 1\n}", afterIndent.content)
                assertTrue(afterIndent.isDirty)
                assertEquals(1, afterIndent.pendingEdits.size)

                state.dispatchCommand("editor.outdent")
                val afterOutdent = state.uiState.value.editorDraft
                assertEquals("{\n\"a\": 1\n}", afterOutdent.content)
                assertEquals(2, afterOutdent.pendingEdits.size)
                assertEquals(
                    afterOutdent.content,
                    EditorPendingEditApplier.applyPendingEditsToText(
                        initialText = "{\n\"a\": 1\n}",
                        pendingEdits = afterOutdent.pendingEdits,
                        lastAppliedToken = 0L,
                        detailSyncToken = syncToken,
                    ),
                )
            }
        }
    }

    @Test
    fun paneFocusCommandsUpdateFocusStateVisibilityAndCompactRoutes() {
        val blobsDir = tempFolder.newFolder("blobs-focus").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                state.updateWindowGeometry(WindowGeometry(widthDp = 1200, heightDp = 900))
                assertEquals(AdaptiveLayoutMode.EXPANDED, state.uiState.value.layoutMode)

                state.setupVault("correct horse battery staple")
                val vaultFolder = state.createFolder("Vault", isVault = true)
                requireNotNull(vaultFolder)
                val normalNote = state.createNote(title = "Normal Note", content = "Initial")
                val secretNote = state.createNote(
                    title = "Secret Note",
                    content = "Hidden",
                    folderId = vaultFolder.id,
                    encrypt = true,
                )
                requireNotNull(normalNote)
                requireNotNull(secretNote)

                val canonicalExpected = listOf(
                    "nav.focus_sidebar",
                    "nav.focus_list",
                    "nav.focus_editor",
                    "nav.focus_inspector",
                    "nav.back",
                    "nav.forward",
                    "editor.toggle_bold",
                    "editor.toggle_italic",
                    "editor.toggle_code",
                    "editor.insert_link",
                    "editor.indent",
                    "editor.outdent",
                )
                val commandIds = state.uiState.value.commands.map { it.id }.toSet()
                for (id in canonicalExpected) {
                    assertTrue("Missing command $id", id in commandIds)
                    state.updateCommandPaletteQuery(id)
                    assertTrue(
                        "Command palette missing $id",
                        state.filteredCommands().any { it.id == id },
                    )
                }

                state.selectItem(normalNote.item.id)
                state.updateEditorContent("Unsaved dirty content", 0, 7)
                state.toggleSidebar()
                assertFalse(state.uiState.value.isSidebarVisible)
                assertFalse(state.uiState.value.isInspectorVisible)

                state.openCommandPalette()
                val token0 = state.uiState.value.focusRequestToken
                state.dispatchCommand("nav.focus_sidebar")
                assertEquals(WorkspacePaneFocus.SIDEBAR, state.uiState.value.focusedPane)
                assertTrue(state.uiState.value.isSidebarVisible)
                assertFalse(state.uiState.value.editorDraft.isFocused)
                assertFalse(state.uiState.value.isSearchFocused)
                assertFalse(state.uiState.value.isCommandPaletteVisible)
                assertTrue(state.uiState.value.focusRequestToken > token0)
                assertTrue(state.uiState.value.editorDraft.isDirty)
                assertEquals("Unsaved dirty content", state.uiState.value.editorDraft.content)

                val token1 = state.uiState.value.focusRequestToken
                state.dispatchCommand("nav.focus_list")
                assertEquals(WorkspacePaneFocus.LIST, state.uiState.value.focusedPane)
                assertFalse(state.uiState.value.editorDraft.isFocused)
                assertFalse(state.uiState.value.isSearchFocused)
                assertTrue(state.uiState.value.focusRequestToken > token1)
                assertTrue(state.uiState.value.editorDraft.isDirty)

                val token2 = state.uiState.value.focusRequestToken
                state.dispatchCommand("nav.focus_inspector")
                assertEquals(WorkspacePaneFocus.INSPECTOR, state.uiState.value.focusedPane)
                assertTrue(state.uiState.value.isInspectorVisible)
                assertFalse(state.uiState.value.editorDraft.isFocused)
                assertTrue(state.uiState.value.focusRequestToken > token2)
                assertTrue(state.uiState.value.editorDraft.isDirty)

                val token3 = state.uiState.value.focusRequestToken
                state.dispatchCommand("nav.focus_editor")
                assertEquals(WorkspacePaneFocus.EDITOR, state.uiState.value.focusedPane)
                assertTrue(state.uiState.value.editorDraft.isFocused)
                assertFalse(state.uiState.value.isSearchFocused)
                assertTrue(state.uiState.value.focusRequestToken > token3)
                assertEquals("Unsaved dirty content", state.uiState.value.editorDraft.content)

                assertTrue(state.saveCurrentDraft())
                state.selectItem(secretNote.item.id)
                state.updateWindowGeometry(WindowGeometry(widthDp = 412, heightDp = 915))
                assertEquals(AdaptiveLayoutMode.COMPACT, state.uiState.value.layoutMode)

                state.dispatchCommand("nav.focus_sidebar")
                assertEquals(WorkspacePaneFocus.SIDEBAR, state.uiState.value.focusedPane)
                assertEquals(CompactRoute.FOLDERS, state.uiState.value.compactRoute)

                state.dispatchCommand("nav.focus_list")
                assertEquals(WorkspacePaneFocus.LIST, state.uiState.value.focusedPane)
                assertEquals(CompactRoute.ITEM_LIST, state.uiState.value.compactRoute)

                state.dispatchCommand("nav.focus_editor")
                assertEquals(WorkspacePaneFocus.EDITOR, state.uiState.value.focusedPane)
                assertEquals(CompactRoute.EDITOR, state.uiState.value.compactRoute)
                assertTrue(state.uiState.value.editorDraft.isFocused)

                val compactFocusToken = state.uiState.value.focusRequestToken
                state.openCommandPalette()
                state.dispatchCommand("nav.focus_inspector")
                assertEquals(WorkspacePaneFocus.INSPECTOR, state.uiState.value.focusedPane)
                assertTrue(state.uiState.value.isInspectorVisible)
                assertFalse(state.uiState.value.isCommandPaletteVisible)
                assertFalse(state.uiState.value.editorDraft.isFocused)
                assertEquals(CompactRoute.EDITOR, state.uiState.value.compactRoute)
                assertTrue(state.uiState.value.focusRequestToken > compactFocusToken)
                assertEquals(
                    InspectorPresentationMode.MODAL_SHEET,
                    resolveInspectorPresentation(state.uiState.value),
                )

                state.closeInspector()
                assertFalse(state.uiState.value.isInspectorVisible)
                assertEquals(WorkspacePaneFocus.EDITOR, state.uiState.value.focusedPane)
                assertEquals(
                    InspectorPresentationMode.NONE,
                    resolveInspectorPresentation(state.uiState.value),
                )

                state.dispatchCommand("nav.focus_inspector")
                assertTrue(state.uiState.value.isInspectorVisible)
                assertEquals(
                    InspectorPresentationMode.MODAL_SHEET,
                    resolveInspectorPresentation(state.uiState.value),
                )

                state.dispatchCommand("nav.focus_editor")
                assertFalse(state.uiState.value.isInspectorVisible)
                assertEquals(WorkspacePaneFocus.EDITOR, state.uiState.value.focusedPane)
                assertEquals(
                    InspectorPresentationMode.NONE,
                    resolveInspectorPresentation(state.uiState.value),
                )

                state.updateWindowGeometry(WindowGeometry(widthDp = 760, heightDp = 900))
                assertEquals(AdaptiveLayoutMode.MEDIUM, state.uiState.value.layoutMode)
                val mediumFocusToken = state.uiState.value.focusRequestToken
                state.dispatchCommand("nav.focus_inspector")
                assertEquals(WorkspacePaneFocus.INSPECTOR, state.uiState.value.focusedPane)
                assertTrue(state.uiState.value.isInspectorVisible)
                assertFalse(state.uiState.value.editorDraft.isFocused)
                assertTrue(state.uiState.value.focusRequestToken > mediumFocusToken)
                assertEquals(
                    InspectorPresentationMode.MODAL_SHEET,
                    resolveInspectorPresentation(state.uiState.value),
                )

                state.updateWindowGeometry(WindowGeometry(widthDp = 1200, heightDp = 900))
                assertEquals(AdaptiveLayoutMode.EXPANDED, state.uiState.value.layoutMode)
                assertEquals(
                    InspectorPresentationMode.DOCKED,
                    resolveInspectorPresentation(state.uiState.value),
                )

                state.updateWindowGeometry(WindowGeometry(widthDp = 760, heightDp = 900))
                assertEquals(
                    InspectorPresentationMode.MODAL_SHEET,
                    resolveInspectorPresentation(state.uiState.value),
                )

                assertFalse(
                    handleWorkspaceShortcutKey(
                        key = Key.K,
                        isKeyDown = false,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                    ),
                )
                assertFalse(
                    handleWorkspaceShortcutKey(
                        key = Key.K,
                        isKeyDown = true,
                        isShortcutModifierPressed = false,
                        workspaceState = state,
                    ),
                )
                assertFalse(
                    handleWorkspaceShortcutKey(
                        key = Key.A,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                    ),
                )
                assertTrue(
                    handleWorkspaceShortcutKey(
                        key = Key.K,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                    ),
                )
                assertTrue(state.uiState.value.isCommandPaletteVisible)
                state.closeCommandPalette()
                assertFalse(state.uiState.value.isCommandPaletteVisible)

                state.selectItem(normalNote.item.id)
                state.dispatchCommand("nav.focus_inspector")
                assertEquals(
                    InspectorPresentationMode.MODAL_SHEET,
                    resolveInspectorPresentation(state.uiState.value),
                )
                assertTrue(
                    handleWorkspaceShortcutKey(
                        key = Key.F,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                    ),
                )
                assertFalse(state.uiState.value.isInspectorVisible)
                assertEquals(
                    InspectorPresentationMode.NONE,
                    resolveInspectorPresentation(state.uiState.value),
                )
                assertTrue(state.uiState.value.isEditorFindVisible)
                assertFalse(state.uiState.value.isEditorReplaceVisible)
                assertEquals(WorkspacePaneFocus.EDITOR, state.uiState.value.focusedPane)

                state.dispatchCommand("nav.focus_inspector")
                assertEquals(
                    InspectorPresentationMode.MODAL_SHEET,
                    resolveInspectorPresentation(state.uiState.value),
                )
                assertTrue(
                    handleWorkspaceShortcutKey(
                        key = Key.H,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                    ),
                )
                assertFalse(state.uiState.value.isInspectorVisible)
                assertEquals(
                    InspectorPresentationMode.NONE,
                    resolveInspectorPresentation(state.uiState.value),
                )
                assertTrue(state.uiState.value.isEditorFindVisible)
                assertTrue(state.uiState.value.isEditorReplaceVisible)

                state.closeEditorFind()
                state.selectItem(secretNote.item.id)
                state.dispatchCommand("nav.focus_inspector")
                assertEquals(
                    InspectorPresentationMode.MODAL_SHEET,
                    resolveInspectorPresentation(state.uiState.value),
                )
                state.dispatchCommand("nav.search")
                assertFalse(state.uiState.value.isInspectorVisible)
                assertTrue(state.uiState.value.isSearchFocused)
                assertEquals(
                    InspectorPresentationMode.NONE,
                    resolveInspectorPresentation(state.uiState.value),
                )

                state.updateWindowGeometry(WindowGeometry(widthDp = 412, heightDp = 915))
                state.dispatchCommand("app.lock_vault")
                state.dispatchCommand("nav.focus_editor")
                assertEquals(WorkspacePaneFocus.EDITOR, state.uiState.value.focusedPane)
                assertTrue(state.uiState.value.editorDraft.isLocked)
                assertFalse(state.uiState.value.editorDraft.isFocused)

                state.setLocalPin("1234")
                state.dispatchCommand("nav.focus_inspector")
                assertEquals(
                    InspectorPresentationMode.MODAL_SHEET,
                    resolveInspectorPresentation(state.uiState.value),
                )
                state.lockApp()
                assertEquals(
                    InspectorPresentationMode.NONE,
                    resolveInspectorPresentation(state.uiState.value),
                )
                assertTrue(state.unlockAppWithPin("1234"))
                assertEquals(
                    InspectorPresentationMode.NONE,
                    resolveInspectorPresentation(state.uiState.value),
                )
            }
        }
    }

    @Test
    fun navigationBackAndForwardHistoryHandlesDuplicatesDirtyDraftErrorsAndDeletedItems() {
        val root = tempFolder.newFolder("workspace-history")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath
        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val itemA = state.createNote(title = "Alpha", content = "Body A")
                val itemB = state.createNote(title = "Beta", content = "Body B")
                requireNotNull(itemA)
                requireNotNull(itemB)

                state.selectItem(itemB.item.id)
                val itemC = state.createNote(title = "Gamma", content = "Body C")
                requireNotNull(itemC)

                assertEquals(listOf(itemA.item.id, itemB.item.id), state.uiState.value.navigationBackStack)
                assertEquals(emptyList<String>(), state.uiState.value.navigationForwardStack)
                assertTrue(state.uiState.value.canNavigateBack)
                assertFalse(state.uiState.value.canNavigateForward)

                state.updateEditorContent("Body C edited", 0, 0)
                assertTrue(state.uiState.value.editorDraft.isDirty)

                state.dispatchCommand("nav.back")
                assertEquals(itemB.item.id, state.uiState.value.selectedItemId)
                assertEquals(listOf(itemA.item.id), state.uiState.value.navigationBackStack)
                assertEquals(listOf(itemC.item.id), state.uiState.value.navigationForwardStack)
                assertEquals("Body C edited", repo.getItem(itemC.item.id)?.item?.contentInline)

                state.dispatchCommand("nav.back")
                assertEquals(itemA.item.id, state.uiState.value.selectedItemId)
                assertEquals(emptyList<String>(), state.uiState.value.navigationBackStack)
                assertEquals(listOf(itemC.item.id, itemB.item.id), state.uiState.value.navigationForwardStack)
                assertFalse(state.uiState.value.canNavigateBack)
                assertTrue(state.uiState.value.canNavigateForward)

                state.dispatchCommand("nav.back")
                assertEquals(itemA.item.id, state.uiState.value.selectedItemId)
                assertEquals(listOf(itemC.item.id, itemB.item.id), state.uiState.value.navigationForwardStack)

                state.dispatchCommand("nav.forward")
                assertEquals(itemB.item.id, state.uiState.value.selectedItemId)
                assertEquals(listOf(itemA.item.id), state.uiState.value.navigationBackStack)
                assertEquals(listOf(itemC.item.id), state.uiState.value.navigationForwardStack)

                val itemD = state.createNote(title = "Delta", content = "Body D")
                requireNotNull(itemD)
                assertEquals(listOf(itemA.item.id, itemB.item.id), state.uiState.value.navigationBackStack)
                assertEquals(emptyList<String>(), state.uiState.value.navigationForwardStack)

                repo.deleteItem(itemB.item.id, permanent = true)
                state.dispatchCommand("nav.back")
                assertEquals(itemA.item.id, state.uiState.value.selectedItemId)
                assertEquals(emptyList<String>(), state.uiState.value.navigationBackStack)
                assertEquals(listOf(itemD.item.id), state.uiState.value.navigationForwardStack)

                state.dispatchCommand("nav.forward")
                assertEquals(itemD.item.id, state.uiState.value.selectedItemId)
                assertEquals(listOf(itemA.item.id), state.uiState.value.navigationBackStack)
                assertEquals(emptyList<String>(), state.uiState.value.navigationForwardStack)

                val currentDetail = requireNotNull(repo.getItem(itemD.item.id))
                repo.patchItem(
                    id = itemD.item.id,
                    baseRevision = currentDetail.item.revision,
                    contentInline = "Conflicting external body",
                )
                state.updateEditorContent("Unsaved conflict edit", 0, 0)
                assertTrue(state.uiState.value.editorDraft.isDirty)

                state.dispatchCommand("nav.back")
                assertEquals(itemD.item.id, state.uiState.value.selectedItemId)
                assertEquals("Unsaved conflict edit", state.uiState.value.editorDraft.content)
                assertEquals(listOf(itemA.item.id), state.uiState.value.navigationBackStack)
                assertEquals(emptyList<String>(), state.uiState.value.navigationForwardStack)
                assertNotNull(state.uiState.value.lastError)

                state.setLocalPin("1234")
                state.lockApp()
                assertTrue(state.uiState.value.isAppLocked)
                assertEquals(emptyList<String>(), state.uiState.value.navigationBackStack)
                assertEquals(emptyList<String>(), state.uiState.value.navigationForwardStack)
                assertNull(state.uiState.value.focusedPane)

                state.dispatchCommand("nav.focus_inspector")
                state.dispatchCommand("nav.back")
                state.dispatchCommand("editor.toggle_bold")
                assertFalse(state.uiState.value.isInspectorVisible)
                assertNull(state.uiState.value.focusedPane)
                assertNull(state.uiState.value.selectedItemId)
            }
        }
    }

    @Test
    fun searchAndQuickOpenSwitchCompactRoutesToItemListAndFocusSearch() {
        val blobsDir = tempFolder.newFolder("blobs-compact-search").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                state.updateWindowGeometry(WindowGeometry(widthDp = 412, heightDp = 915))
                assertEquals(AdaptiveLayoutMode.COMPACT, state.uiState.value.layoutMode)

                val note = state.createNote(title = "Compact Search Note", content = "Body")
                requireNotNull(note)
                state.selectItem(note.item.id)
                state.updateEditorFocus(true)
                assertEquals(CompactRoute.EDITOR, state.uiState.value.compactRoute)
                assertTrue(state.uiState.value.editorDraft.isFocused)

                val token0 = state.uiState.value.searchFocusRequestToken
                state.dispatchCommand("nav.search")
                assertEquals(CompactRoute.ITEM_LIST, state.uiState.value.compactRoute)
                assertTrue(state.uiState.value.isSearchFocused)
                assertFalse(state.uiState.value.editorDraft.isFocused)
                assertFalse(state.uiState.value.isGraphVisible)
                assertTrue(state.uiState.value.searchFocusRequestToken > token0)

                val token1 = state.uiState.value.searchFocusRequestToken
                state.navigateCompact(CompactRoute.FOLDERS)
                assertEquals(CompactRoute.FOLDERS, state.uiState.value.compactRoute)
                state.dispatchCommand("nav.quick_open")
                assertEquals(CompactRoute.ITEM_LIST, state.uiState.value.compactRoute)
                assertTrue(state.uiState.value.isSearchFocused)
                assertFalse(state.uiState.value.isGraphVisible)
                assertTrue(state.uiState.value.searchFocusRequestToken > token1)

                val token2 = state.uiState.value.searchFocusRequestToken
                state.openGraphView()
                assertEquals(CompactRoute.GRAPH, state.uiState.value.compactRoute)
                assertTrue(state.uiState.value.isGraphVisible)
                state.dispatchCommand("nav.search")
                assertEquals(CompactRoute.ITEM_LIST, state.uiState.value.compactRoute)
                assertFalse(state.uiState.value.isGraphVisible)
                assertTrue(state.uiState.value.isSearchFocused)
                assertTrue(state.uiState.value.searchFocusRequestToken > token2)

                val sha = repo.registerLocalBlob("image/png", byteArrayOf(1, 2, 3), pinned = true)
                val img = repo.createItemWithBlob(
                    title = "Compact Image",
                    content = "{\"caption\":\"img\"}",
                    kind = FfiItemKind.IMAGE,
                    blobSha256 = sha,
                    mimeType = "image/png",
                )
                state.selectItem(img.item.id)
                assertEquals(CompactRoute.EDITOR, state.uiState.value.compactRoute)
                val token3 = state.uiState.value.searchFocusRequestToken
                state.dispatchCommand("editor.find")
                assertEquals(CompactRoute.ITEM_LIST, state.uiState.value.compactRoute)
                assertTrue(state.uiState.value.isSearchFocused)
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertTrue(state.uiState.value.searchFocusRequestToken > token3)
            }
        }
    }

    @Test
    fun emacsIsearchShortcutRoutingHandlesFindBarWorkspaceAndModalAndLockGuards() {
        val blobsDir = tempFolder.newFolder("blobs-emacs-routing").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                val note = state.createNote(
                    title = "Shortcut Isearch",
                    content = "one two one three one",
                )
                requireNotNull(note)
                state.selectItem(note.item.id)

                assertFalse(
                    handleWorkspaceShortcutKey(
                        key = Key.S,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                        isCtrlPressed = true,
                    ),
                )
                assertFalse(state.uiState.value.isEditorFindVisible)

                state.setKeymapMode(FfiKeymapMode.VIM)
                assertFalse(
                    handleWorkspaceShortcutKey(
                        key = Key.R,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                        isCtrlPressed = true,
                    ),
                )
                assertFalse(state.uiState.value.isEditorFindVisible)

                state.setKeymapMode(FfiKeymapMode.EMACS)

                assertFalse(
                    handleWorkspaceShortcutKey(
                        key = Key.S,
                        isKeyDown = false,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                        isCtrlPressed = true,
                    ),
                )
                assertFalse(
                    handleWorkspaceShortcutKey(
                        key = Key.S,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                        isMetaPressed = true,
                        isCtrlPressed = false,
                    ),
                )
                assertFalse(
                    handleWorkspaceShortcutKey(
                        key = Key.S,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                        isCtrlPressed = true,
                        isShiftPressed = true,
                    ),
                )
                assertFalse(
                    handleWorkspaceShortcutKey(
                        key = Key.S,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                        isCtrlPressed = true,
                        isAltPressed = true,
                    ),
                )
                assertFalse(state.uiState.value.isEditorFindVisible)

                state.openCommandPalette()
                assertFalse(
                    handleWorkspaceShortcutKey(
                        key = Key.S,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                        isCtrlPressed = true,
                    ),
                )
                assertFalse(state.uiState.value.isEditorFindVisible)
                state.closeCommandPalette()

                assertTrue(
                    handleWorkspaceShortcutKey(
                        key = Key.S,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                        isCtrlPressed = true,
                    ),
                )
                assertTrue(state.uiState.value.isEditorFindVisible)
                assertFalse(state.uiState.value.isEditorReplaceVisible)
                val openedNonce = state.uiState.value.editorFindFocusNonce
                assertTrue(openedNonce > 0L)

                state.updateEditorFindQuery("one")
                assertEquals(3, state.uiState.value.editorFindMatchCount)
                assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)

                assertTrue(
                    handleEditorFindBarEmacsIsearchKey(
                        key = Key.S,
                        isKeyDown = true,
                        isCtrlPressed = true,
                        isAltPressed = false,
                        isShiftPressed = false,
                        isMetaPressed = false,
                        state = state.uiState.value,
                        onExecuteCommand = state::dispatchCommand,
                    ),
                )
                assertEquals(1, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(openedNonce, state.uiState.value.editorFindFocusNonce)

                assertTrue(
                    handleEditorFindBarEmacsIsearchKey(
                        key = Key.S,
                        isKeyDown = true,
                        isCtrlPressed = true,
                        isAltPressed = false,
                        isShiftPressed = false,
                        isMetaPressed = false,
                        state = state.uiState.value,
                        onExecuteCommand = state::dispatchCommand,
                    ),
                )
                assertEquals(2, state.uiState.value.editorFindActiveMatchIndex)

                assertTrue(
                    handleEditorFindBarEmacsIsearchKey(
                        key = Key.R,
                        isKeyDown = true,
                        isCtrlPressed = true,
                        isAltPressed = false,
                        isShiftPressed = false,
                        isMetaPressed = false,
                        state = state.uiState.value,
                        onExecuteCommand = state::dispatchCommand,
                    ),
                )
                assertEquals(1, state.uiState.value.editorFindActiveMatchIndex)

                assertFalse(
                    handleEditorFindBarEmacsIsearchKey(
                        key = Key.S,
                        isKeyDown = true,
                        isCtrlPressed = true,
                        isAltPressed = false,
                        isShiftPressed = false,
                        isMetaPressed = false,
                        state = state.uiState.value,
                        hasLocalModalOpen = true,
                        onExecuteCommand = state::dispatchCommand,
                    ),
                )
                assertEquals(1, state.uiState.value.editorFindActiveMatchIndex)

                state.openAuthSheet()
                assertFalse(
                    handleEditorFindBarEmacsIsearchKey(
                        key = Key.S,
                        isKeyDown = true,
                        isCtrlPressed = true,
                        isAltPressed = false,
                        isShiftPressed = false,
                        isMetaPressed = false,
                        state = state.uiState.value,
                        onExecuteCommand = state::dispatchCommand,
                    ),
                )
                state.closeAuthSheet()

                state.setLocalPin("1234")
                state.lockApp()
                assertFalse(
                    handleWorkspaceShortcutKey(
                        key = Key.S,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                        isCtrlPressed = true,
                    ),
                )
                assertFalse(
                    handleEditorFindBarEmacsIsearchKey(
                        key = Key.R,
                        isKeyDown = true,
                        isCtrlPressed = true,
                        isAltPressed = false,
                        isShiftPressed = false,
                        isMetaPressed = false,
                        state = state.uiState.value,
                        onExecuteCommand = state::dispatchCommand,
                    ),
                )
            }
        }
    }

    @Test
    fun editorFindInputSubmitKeyRespectsPromptDirectionAndGuards() {
        val blobsDir = tempFolder.newFolder("blobs-find-submit").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                val note = state.createNote(
                    title = "Submit Direction Note",
                    content = "alpha one alpha two alpha",
                )
                requireNotNull(note)
                state.selectItem(note.item.id)

                assertFalse(
                    handleEditorFindInputSubmitKey(
                        key = Key.Enter,
                        isKeyDown = true,
                        isCtrlPressed = false,
                        isAltPressed = false,
                        isShiftPressed = false,
                        isMetaPressed = false,
                        state = state.uiState.value,
                        onSubmitFind = { state.submitEditorFind() },
                    ),
                )

                state.updateEditorSelection(14, 14)
                state.dispatchCommand("vim.search_backward")
                state.updateEditorFindQuery("alpha")
                assertEquals(1, state.uiState.value.editorFindActiveMatchIndex)

                assertTrue(
                    handleEditorFindInputSubmitKey(
                        key = Key.Enter,
                        isKeyDown = true,
                        isCtrlPressed = false,
                        isAltPressed = false,
                        isShiftPressed = false,
                        isMetaPressed = false,
                        state = state.uiState.value,
                        onSubmitFind = { state.submitEditorFind() },
                    ),
                )
                assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)

                assertTrue(
                    handleEditorFindInputSubmitKey(
                        key = Key.NumPadEnter,
                        isKeyDown = true,
                        isCtrlPressed = false,
                        isAltPressed = false,
                        isShiftPressed = false,
                        isMetaPressed = false,
                        state = state.uiState.value,
                        onSubmitFind = { state.submitEditorFind() },
                    ),
                )
                assertEquals(2, state.uiState.value.editorFindActiveMatchIndex)

                assertFalse(
                    handleEditorFindInputSubmitKey(
                        key = Key.Enter,
                        isKeyDown = false,
                        isCtrlPressed = false,
                        isAltPressed = false,
                        isShiftPressed = false,
                        isMetaPressed = false,
                        state = state.uiState.value,
                        onSubmitFind = { state.submitEditorFind() },
                    ),
                )
                assertFalse(
                    handleEditorFindInputSubmitKey(
                        key = Key.Enter,
                        isKeyDown = true,
                        isCtrlPressed = true,
                        isAltPressed = false,
                        isShiftPressed = false,
                        isMetaPressed = false,
                        state = state.uiState.value,
                        onSubmitFind = { state.submitEditorFind() },
                    ),
                )
                assertFalse(
                    handleEditorFindInputSubmitKey(
                        key = Key.Enter,
                        isKeyDown = true,
                        isCtrlPressed = false,
                        isAltPressed = false,
                        isShiftPressed = false,
                        isMetaPressed = false,
                        state = state.uiState.value,
                        hasLocalModalOpen = true,
                        onSubmitFind = { state.submitEditorFind() },
                    ),
                )
                assertEquals(2, state.uiState.value.editorFindActiveMatchIndex)

                state.dispatchCommand("vim.search_forward")
                assertTrue(
                    handleEditorFindInputSubmitKey(
                        key = Key.Enter,
                        isKeyDown = true,
                        isCtrlPressed = false,
                        isAltPressed = false,
                        isShiftPressed = false,
                        isMetaPressed = false,
                        state = state.uiState.value,
                        onSubmitFind = { state.submitEditorFind() },
                    ),
                )
                assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)
            }
        }
    }
}

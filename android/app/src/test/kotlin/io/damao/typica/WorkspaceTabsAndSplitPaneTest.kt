package io.damao.typica

import androidx.compose.ui.input.key.Key
import io.damao.typica.data.TypicaRepository
import io.damao.typica.state.AdaptiveLayoutMode
import io.damao.typica.state.CompactRoute
import io.damao.typica.state.SplitPaneOrientation
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.state.WindowGeometry
import io.damao.typica.ui.handleWorkspaceShortcutKey
import io.damao.typica.ui.resolveRenderedSplitOrientation
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.typica_ffi.FfiKeymapMode
import java.io.File

class WorkspaceTabsAndSplitPaneTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun workspaceTabsOpenSelectCycleAndCloseWithRightNeighborFallback() {
        val root = tempFolder.newFolder("tabs-lifecycle")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath
        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val itemA = requireNotNull(state.createNote(title = "Tab Alpha", content = "Body A"))
                val itemB = requireNotNull(state.createNote(title = "   ", content = "Body B"))
                val itemC = requireNotNull(state.createNote(title = "Tab Gamma", content = "Body C"))

                assertEquals(
                    listOf(itemA.item.id, itemB.item.id, itemC.item.id),
                    state.uiState.value.openTabItemIds,
                )
                assertEquals(itemC.item.id, state.uiState.value.selectedItemId)

                assertTrue(state.selectTab(itemA.item.id))
                assertEquals(
                    listOf(itemA.item.id, itemB.item.id, itemC.item.id),
                    state.uiState.value.openTabItemIds,
                )
                assertEquals(itemA.item.id, state.uiState.value.selectedItemId)

                assertEquals("Tab Alpha", state.uiState.value.tabTitle(itemA.item.id))
                assertEquals("Untitled", state.uiState.value.tabTitle(itemB.item.id))
                assertEquals("Tab Gamma", state.uiState.value.tabTitle(itemC.item.id))

                val workFolder = requireNotNull(state.createFolder("Work"))
                state.selectFolder(workFolder.id)
                assertTrue(state.uiState.value.items.isEmpty())
                assertEquals("Tab Alpha", state.uiState.value.tabTitle(itemA.item.id))
                assertEquals("Untitled", state.uiState.value.tabTitle(itemB.item.id))
                assertEquals("Tab Gamma", state.uiState.value.tabTitle(itemC.item.id))
                state.selectFolder(null)

                state.updateEditorTitle("Tab Alpha Renamed")
                state.updateEditorContent("Body A updated", 0, 0)
                state.dispatchCommand("nav.next_tab")
                assertEquals(itemB.item.id, state.uiState.value.selectedItemId)
                assertEquals("Body A updated", repo.getItem(itemA.item.id)?.item?.contentInline)
                assertEquals("Tab Alpha Renamed", state.uiState.value.tabTitle(itemA.item.id))

                state.dispatchCommand("emacs.switch_buffer")
                assertEquals(itemC.item.id, state.uiState.value.selectedItemId)

                state.dispatchCommand("nav.next_tab")
                assertEquals(itemA.item.id, state.uiState.value.selectedItemId)

                state.dispatchCommand("nav.prev_tab")
                assertEquals(itemC.item.id, state.uiState.value.selectedItemId)

                state.dispatchCommand("nav.prev_tab")
                assertEquals(itemB.item.id, state.uiState.value.selectedItemId)

                state.updateEditorContent("Body B updated", 0, 0)
                state.dispatchCommand("nav.close_tab")
                assertEquals(listOf(itemA.item.id, itemC.item.id), state.uiState.value.openTabItemIds)
                assertEquals(itemC.item.id, state.uiState.value.selectedItemId)
                assertEquals("Body B updated", repo.getItem(itemB.item.id)?.item?.contentInline)

                state.dispatchCommand("emacs.kill_buffer")
                assertEquals(listOf(itemA.item.id), state.uiState.value.openTabItemIds)
                assertEquals(itemA.item.id, state.uiState.value.selectedItemId)
                assertFalse(state.cycleTab(forward = true))

                state.updateWindowGeometry(WindowGeometry(widthDp = 412, heightDp = 915))
                assertEquals(CompactRoute.EDITOR, state.uiState.value.compactRoute)

                state.dispatchCommand("nav.close_tab")
                assertEquals(emptyList<String>(), state.uiState.value.openTabItemIds)
                assertNull(state.uiState.value.selectedItemId)
                assertEquals("", state.uiState.value.editorDraft.content)
                assertEquals(CompactRoute.ITEM_LIST, state.uiState.value.compactRoute)

                assertFalse(state.closeTab())
                assertFalse(state.cycleTab(forward = true))
                assertFalse(state.cycleTab(forward = false))
            }
        }
    }

    @Test
    fun backgroundTabClosePreservesActiveSelectionAndDirtyDraft() {
        val blobsDir = tempFolder.newFolder("blobs-bg-close").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val itemA = requireNotNull(state.createNote(title = "First", content = "One"))
                val itemB = requireNotNull(state.createNote(title = "Second", content = "Two"))
                val itemC = requireNotNull(state.createNote(title = "Third", content = "Three"))

                state.updateEditorTitle("Third Dirty Title")
                state.updateEditorContent("Third Dirty Content", 0, 0)
                assertTrue(state.uiState.value.editorDraft.isDirty)

                assertTrue(state.closeTab(itemB.item.id))
                assertEquals(listOf(itemA.item.id, itemC.item.id), state.uiState.value.openTabItemIds)
                assertEquals(itemC.item.id, state.uiState.value.selectedItemId)
                assertEquals("Third Dirty Title", state.uiState.value.editorDraft.title)
                assertEquals("Third Dirty Content", state.uiState.value.editorDraft.content)
                assertTrue(state.uiState.value.editorDraft.isDirty)
                assertEquals("Three", repo.getItem(itemC.item.id)?.item?.contentInline)

                assertFalse(state.closeTab("non-existent-tab"))
                assertEquals(listOf(itemA.item.id, itemC.item.id), state.uiState.value.openTabItemIds)
            }
        }
    }

    @Test
    fun tabCyclingAndClosingAbortAndPreserveDirtyDraftOnRevisionConflict() {
        val blobsDir = tempFolder.newFolder("blobs-tab-conflict").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val itemA = requireNotNull(state.createNote(title = "First", content = "One"))
                val itemB = requireNotNull(state.createNote(title = "Second", content = "Two"))
                state.updateEditorContent("Unsaved conflict edit", 0, 0)
                assertTrue(state.uiState.value.editorDraft.isDirty)

                repo.patchItem(
                    id = itemB.item.id,
                    baseRevision = itemB.item.revision,
                    contentInline = "External update",
                )

                for (cmd in listOf(
                    "nav.next_tab",
                    "nav.prev_tab",
                    "nav.close_tab",
                    "emacs.switch_buffer",
                    "emacs.kill_buffer",
                )) {
                    state.dispatchCommand(cmd)
                    val ui = state.uiState.value
                    assertEquals(itemB.item.id, ui.selectedItemId)
                    assertEquals(listOf(itemA.item.id, itemB.item.id), ui.openTabItemIds)
                    assertEquals("Unsaved conflict edit", ui.editorDraft.content)
                    assertTrue(ui.editorDraft.isDirty)
                    assertNotNull(ui.lastError)
                }
            }
        }
    }

    @Test
    fun splitPaneWindowCommandsManageOrientationActivePaneDirtyCommitAndConflict() {
        val blobsDir = tempFolder.newFolder("blobs-split-pane").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                assertEquals(SplitPaneOrientation.NONE, state.uiState.value.splitPaneOrientation)
                assertEquals(0, state.uiState.value.activeSplitPaneIndex)
                assertNull(state.uiState.value.secondaryPaneItemId)
                assertFalse(state.otherWindow())
                assertFalse(state.deleteOtherWindows())

                assertEquals(
                    SplitPaneOrientation.BELOW,
                    resolveRenderedSplitOrientation(AdaptiveLayoutMode.COMPACT, SplitPaneOrientation.RIGHT),
                )
                assertEquals(
                    SplitPaneOrientation.BELOW,
                    resolveRenderedSplitOrientation(AdaptiveLayoutMode.COMPACT, SplitPaneOrientation.BELOW),
                )
                assertEquals(
                    SplitPaneOrientation.RIGHT,
                    resolveRenderedSplitOrientation(AdaptiveLayoutMode.MEDIUM, SplitPaneOrientation.RIGHT),
                )
                assertEquals(
                    SplitPaneOrientation.RIGHT,
                    resolveRenderedSplitOrientation(AdaptiveLayoutMode.EXPANDED, SplitPaneOrientation.RIGHT),
                )
                assertEquals(
                    SplitPaneOrientation.NONE,
                    resolveRenderedSplitOrientation(AdaptiveLayoutMode.EXPANDED, SplitPaneOrientation.NONE),
                )

                val itemA = requireNotNull(state.createNote(title = "Pane A", content = "Body A"))
                val itemB = requireNotNull(state.createNote(title = "Pane B", content = "Body B"))
                state.selectItem(itemA.item.id)

                state.dispatchCommand("emacs.split_window_below")
                assertEquals(SplitPaneOrientation.BELOW, state.uiState.value.splitPaneOrientation)
                assertEquals(0, state.uiState.value.activeSplitPaneIndex)
                assertEquals(itemA.item.id, state.uiState.value.selectedItemId)
                assertEquals(itemA.item.id, state.uiState.value.secondaryPaneItemId)
                assertEquals(itemA.item.id, state.uiState.value.secondaryPaneDetail?.item?.id)

                state.dispatchCommand("emacs.split_window_right")
                assertEquals(SplitPaneOrientation.RIGHT, state.uiState.value.splitPaneOrientation)
                assertEquals(0, state.uiState.value.activeSplitPaneIndex)

                state.dispatchCommand("emacs.other_window")
                assertEquals(1, state.uiState.value.activeSplitPaneIndex)
                assertEquals(itemA.item.id, state.uiState.value.selectedItemId)
                assertEquals(itemA.item.id, state.uiState.value.secondaryPaneItemId)

                state.selectItem(itemB.item.id)
                assertEquals(1, state.uiState.value.activeSplitPaneIndex)
                assertEquals(itemB.item.id, state.uiState.value.selectedItemId)
                assertEquals(itemA.item.id, state.uiState.value.secondaryPaneItemId)
                assertEquals(itemA.item.id, state.uiState.value.secondaryPaneDetail?.item?.id)

                val backBeforeOtherWindow = state.uiState.value.navigationBackStack
                state.updateEditorContent("Body B dirty", 0, 0)
                state.dispatchCommand("emacs.other_window")
                assertEquals(0, state.uiState.value.activeSplitPaneIndex)
                assertEquals(itemA.item.id, state.uiState.value.selectedItemId)
                assertEquals(itemB.item.id, state.uiState.value.secondaryPaneItemId)
                assertEquals("Body B dirty", repo.getItem(itemB.item.id)?.item?.contentInline)
                assertEquals(backBeforeOtherWindow, state.uiState.value.navigationBackStack)

                state.updateEditorContent("Body A split dirty", 0, 0)
                state.dispatchCommand("emacs.split_window_below")
                assertEquals("Body A split dirty", repo.getItem(itemA.item.id)?.item?.contentInline)
                assertFalse(state.uiState.value.editorDraft.isDirty)

                state.dispatchCommand("emacs.other_window")
                assertEquals(1, state.uiState.value.activeSplitPaneIndex)
                assertEquals(itemB.item.id, state.uiState.value.selectedItemId)

                state.dispatchCommand("emacs.delete_other_windows")
                assertEquals(SplitPaneOrientation.NONE, state.uiState.value.splitPaneOrientation)
                assertEquals(0, state.uiState.value.activeSplitPaneIndex)
                assertNull(state.uiState.value.secondaryPaneItemId)
                assertNull(state.uiState.value.secondaryPaneDetail)
                assertEquals(itemB.item.id, state.uiState.value.selectedItemId)

                state.selectItem(itemA.item.id)
                state.dispatchCommand("emacs.split_window_below")
                val latestA = requireNotNull(repo.getItem(itemA.item.id))
                repo.patchItem(
                    id = itemA.item.id,
                    baseRevision = latestA.item.revision,
                    contentInline = "External conflict on A",
                )
                state.updateEditorContent("Local conflict on A", 0, 0)
                for (cmd in listOf(
                    "emacs.split_window_below",
                    "emacs.split_window_right",
                    "emacs.other_window",
                    "emacs.delete_other_windows",
                )) {
                    state.dispatchCommand(cmd)
                    val ui = state.uiState.value
                    assertEquals(itemA.item.id, ui.selectedItemId)
                    assertEquals("Local conflict on A", ui.editorDraft.content)
                    assertEquals(SplitPaneOrientation.BELOW, ui.splitPaneOrientation)
                    assertEquals(0, ui.activeSplitPaneIndex)
                    assertEquals(itemA.item.id, ui.secondaryPaneItemId)
                    assertNotNull(ui.lastError)
                }
            }
        }
    }

    @Test
    fun deletionAndVaultLockPruneTabsAndCollapseSplitPanes() {
        val blobsDir = tempFolder.newFolder("blobs-prune-split-tabs").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                state.setupVault("vault-split-pass")

                val itemA = requireNotNull(state.createNote(title = "Alpha", content = "Body A"))
                val itemB = requireNotNull(state.createNote(title = "Beta", content = "Body B"))
                val itemC = requireNotNull(state.createNote(title = "Gamma", content = "Body C"))
                val vaultFolder = requireNotNull(state.createFolder("Vault", isVault = true))
                val secretNote = requireNotNull(
                    state.createNote(
                        title = "Vault Key",
                        content = "Secret Body",
                        folderId = vaultFolder.id,
                        encrypt = true,
                    ),
                )

                state.selectItem(itemA.item.id)
                state.dispatchCommand("emacs.split_window_right")
                state.dispatchCommand("emacs.other_window")
                state.selectItem(itemB.item.id)
                state.dispatchCommand("emacs.other_window")
                assertEquals(itemA.item.id, state.uiState.value.selectedItemId)
                assertEquals(itemB.item.id, state.uiState.value.secondaryPaneItemId)

                assertTrue(state.deleteItem(itemC.item.id, permanent = false))
                assertFalse(itemC.item.id in state.uiState.value.openTabItemIds)
                assertEquals(SplitPaneOrientation.RIGHT, state.uiState.value.splitPaneOrientation)

                assertTrue(state.deleteItem(itemB.item.id, permanent = false))
                assertFalse(itemB.item.id in state.uiState.value.openTabItemIds)
                assertEquals(SplitPaneOrientation.NONE, state.uiState.value.splitPaneOrientation)
                assertEquals(0, state.uiState.value.activeSplitPaneIndex)
                assertNull(state.uiState.value.secondaryPaneItemId)
                assertEquals(itemA.item.id, state.uiState.value.selectedItemId)

                state.dispatchCommand("emacs.split_window_below")
                state.dispatchCommand("emacs.other_window")
                state.selectItem(secretNote.item.id)
                state.dispatchCommand("emacs.other_window")
                assertEquals(SplitPaneOrientation.BELOW, state.uiState.value.splitPaneOrientation)
                assertEquals(itemA.item.id, state.uiState.value.selectedItemId)
                assertEquals(secretNote.item.id, state.uiState.value.secondaryPaneItemId)
                assertEquals("Vault Key", state.uiState.value.tabTitle(secretNote.item.id))

                assertTrue(state.lockVault())
                assertEquals(SplitPaneOrientation.NONE, state.uiState.value.splitPaneOrientation)
                assertEquals(0, state.uiState.value.activeSplitPaneIndex)
                assertNull(state.uiState.value.secondaryPaneItemId)
                assertNull(state.uiState.value.secondaryPaneDetail)
                assertEquals(itemA.item.id, state.uiState.value.selectedItemId)
                assertEquals("Locked Item", state.uiState.value.tabTitle(secretNote.item.id))
                assertEquals("Alpha", state.uiState.value.tabTitle(itemA.item.id))

                state.selectTab(secretNote.item.id)
                assertTrue(state.uiState.value.editorDraft.isLocked)
                for (cmd in listOf(
                    "emacs.split_window_below",
                    "emacs.split_window_right",
                    "emacs.delete_other_windows",
                    "emacs.other_window",
                )) {
                    state.dispatchCommand(cmd)
                    assertEquals(SplitPaneOrientation.NONE, state.uiState.value.splitPaneOrientation)
                    assertNotNull(state.uiState.value.lastError)
                }

                state.dispatchCommand("nav.prev_tab")
                assertEquals(itemA.item.id, state.uiState.value.selectedItemId)
                assertFalse(state.uiState.value.editorDraft.isLocked)

                assertTrue(state.unlockVault("vault-split-pass"))
                assertEquals("Vault Key", state.uiState.value.tabTitle(secretNote.item.id))

                val extra = requireNotNull(state.createNote(title = "Extra", content = "Extra"))
                state.selectItem(itemA.item.id)
                repo.deleteItem(extra.item.id, permanent = true)
                assertFalse(state.selectTab(extra.item.id))
                assertFalse(extra.item.id in state.uiState.value.openTabItemIds)

                state.selectTrash()
                state.selectTab(itemC.item.id)
                assertTrue(itemC.item.id in state.uiState.value.openTabItemIds)
                state.selectFolder(null)
                assertFalse(itemC.item.id in state.uiState.value.openTabItemIds)

                state.selectTrash()
                state.selectTab(itemC.item.id)
                assertTrue(state.purgeTrash())
                assertFalse(itemC.item.id in state.uiState.value.openTabItemIds)
            }
        }
    }

    @Test
    fun commandPaletteDiscoveryAppLockGuardsAndShortcutRouting() {
        val blobsDir = tempFolder.newFolder("blobs-cmd-lock").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val expectedCommands = listOf(
                    "nav.next_tab",
                    "nav.prev_tab",
                    "nav.close_tab",
                    "emacs.switch_buffer",
                    "emacs.kill_buffer",
                    "emacs.split_window_below",
                    "emacs.split_window_right",
                    "emacs.delete_other_windows",
                    "emacs.other_window",
                )
                val availableIds = state.uiState.value.commands.map { it.id }.toSet()
                for (id in expectedCommands) {
                    assertTrue("Missing command $id", id in availableIds)
                    state.updateCommandPaletteQuery(id)
                    assertTrue(
                        "Command Palette filter missing $id",
                        state.filteredCommands().any { it.id == id },
                    )
                }

                val itemA = requireNotNull(state.createNote(title = "Shortcut A", content = "One"))
                val itemB = requireNotNull(state.createNote(title = "Shortcut B", content = "Two"))
                state.selectItem(itemA.item.id)

                assertTrue(
                    handleWorkspaceShortcutKey(
                        key = Key.Tab,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                        isShiftPressed = false,
                    ),
                )
                assertEquals(itemB.item.id, state.uiState.value.selectedItemId)

                assertTrue(
                    handleWorkspaceShortcutKey(
                        key = Key.Tab,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                        isShiftPressed = true,
                    ),
                )
                assertEquals(itemA.item.id, state.uiState.value.selectedItemId)

                state.setKeymapMode(FfiKeymapMode.EMACS)
                assertFalse(
                    handleWorkspaceShortcutKey(
                        key = Key.W,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                        isMetaPressed = false,
                    ),
                )
                assertEquals(listOf(itemA.item.id, itemB.item.id), state.uiState.value.openTabItemIds)

                state.setKeymapMode(FfiKeymapMode.DEFAULT)
                assertTrue(
                    handleWorkspaceShortcutKey(
                        key = Key.W,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                        isMetaPressed = false,
                    ),
                )
                assertEquals(listOf(itemB.item.id), state.uiState.value.openTabItemIds)

                state.dispatchCommand("emacs.split_window_right")
                assertEquals(SplitPaneOrientation.RIGHT, state.uiState.value.splitPaneOrientation)

                state.setLocalPin("1234")
                state.lockApp()
                assertTrue(state.uiState.value.isAppLocked)
                assertEquals(emptyList<String>(), state.uiState.value.openTabItemIds)
                assertEquals(SplitPaneOrientation.NONE, state.uiState.value.splitPaneOrientation)
                assertEquals(0, state.uiState.value.activeSplitPaneIndex)
                assertNull(state.uiState.value.secondaryPaneItemId)
                assertNull(state.uiState.value.secondaryPaneDetail)

                for (id in expectedCommands) {
                    state.dispatchCommand(id)
                }
                assertFalse(
                    handleWorkspaceShortcutKey(
                        key = Key.Tab,
                        isKeyDown = true,
                        isShortcutModifierPressed = true,
                        workspaceState = state,
                    ),
                )
                assertEquals(emptyList<String>(), state.uiState.value.openTabItemIds)
                assertEquals(SplitPaneOrientation.NONE, state.uiState.value.splitPaneOrientation)
                assertNull(state.uiState.value.selectedItemId)
            }
        }
    }
}

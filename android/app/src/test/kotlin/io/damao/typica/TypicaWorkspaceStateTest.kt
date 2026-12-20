package io.damao.typica

import io.damao.typica.data.TypicaRepository
import io.damao.typica.editor.AndroidKeymapBridge
import io.damao.typica.editor.EditorPendingEditApplier
import io.damao.typica.editor.HardwareKeyInput
import io.damao.typica.editor.TextBufferState
import io.damao.typica.state.AdaptiveLayoutMode
import io.damao.typica.state.CompactRoute
import io.damao.typica.state.EditorFindDirection
import io.damao.typica.state.EditorPresentationMode
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.state.WindowGeometry
import io.damao.typica.ui.editor.KeymapInvocationDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.typica_ffi.FfiItemKind
import uniffi.typica_ffi.FfiKeymapMode
import java.io.File

class TypicaWorkspaceStateTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun coldStartHydratesPersistedWorkspaceWithoutNetwork() {
        val root = tempFolder.newFolder("workspace")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        var createdId: String
        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            val folder = repo.createFolder("Projects")
            val item = repo.createItem(
                title = "Cold Start Spec",
                content = "Offline SQLite snapshot hydration",
                kind = FfiItemKind.MARKDOWN,
                folderId = folder.id,
                tagNames = listOf("android", "architecture"),
                pinned = true,
            )
            createdId = item.item.id
            repo.setLastOpenItemId(createdId)
        }

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            val state = TypicaWorkspaceState(repo)
            state.bootstrapColdStart()

            val ui = state.uiState.value
            val latencyMs = requireNotNull(ui.coldStartLatencyMs)
            println("MEASURED_COLD_START_MS=${"%.2f".format(java.util.Locale.US, latencyMs)}")
            assertTrue("Cold start took $latencyMs ms, exceeding 80 ms budget", latencyMs < 80.0)
            assertEquals(createdId, ui.selectedItemId)
            assertEquals("Cold Start Spec", ui.editorDraft.title)
            assertEquals("Offline SQLite snapshot hydration", ui.editorDraft.content)
            assertEquals(1, ui.folders.size)
            assertEquals("Projects", ui.folders.first().name)
            assertEquals(2, ui.tags.size)
            assertEquals(1, ui.items.size)
            assertNotNull(ui.activeTheme)
            assertTrue(ui.themePresets.isNotEmpty())
            assertTrue(ui.commands.isNotEmpty())
            assertTrue(ui.outboxPending > 0uL)
        }
    }

    @Test
    fun folderTagPinnedKindFiltersAndSearchWorkEndToEnd() {
        val blobsDir = tempFolder.newFolder("blobs-filter").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val state = TypicaWorkspaceState(repo)
            state.bootstrapColdStart()

            val workFolder = state.createFolder("Work")
            requireNotNull(workFolder)
            val personalFolder = state.createFolder("Personal")
            requireNotNull(personalFolder)

            state.createNote(
                title = "Compose Architecture",
                content = "WindowInfoTracker foldable layout",
                kind = FfiItemKind.MARKDOWN,
                folderId = workFolder.id,
                tagNames = listOf("compose"),
                pinned = true,
            )
            state.createNote(
                title = "Config Payload",
                content = "{\"theme\":\"dark\"}",
                kind = FfiItemKind.JSON,
                folderId = personalFolder.id,
                tagNames = listOf("config"),
                pinned = false,
            )

            state.selectFolder(workFolder.id)
            assertEquals(1, state.uiState.value.items.size)
            assertEquals("Compose Architecture", state.uiState.value.items.first().title)

            state.selectTag("config")
            assertEquals(1, state.uiState.value.items.size)
            assertEquals("Config Payload", state.uiState.value.items.first().title)

            state.selectPinnedOnly()
            assertEquals(1, state.uiState.value.items.size)
            assertEquals("Compose Architecture", state.uiState.value.items.first().title)

            state.selectFolder(null)
            state.selectKindFilter(FfiItemKind.JSON)
            assertEquals(1, state.uiState.value.items.size)
            assertEquals(FfiItemKind.JSON, state.uiState.value.items.first().kind)

            state.selectKindFilter(null)
            state.updateSearchQuery("WindowInfoTracker")
            assertEquals(1, state.uiState.value.searchHits.size)
            assertEquals("Compose Architecture", state.uiState.value.searchHits.first().title)

            state.updateCommandPaletteQuery("inspector")
            assertTrue(state.filteredCommands().any { it.id == "nav.toggle_inspector" })
            state.dispatchCommand("nav.toggle_inspector")
            assertTrue(state.uiState.value.isInspectorVisible)
            assertEquals("nav.toggle_inspector", state.uiState.value.lastDispatchedCommandId)
        }
    }

    @Test
    fun selectItemAndCreateNoteAbortAndPreserveDirtyDraftAndErrorWhenSaveFails() {
        val blobsDir = tempFolder.newFolder("blobs-save-fail").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val state = TypicaWorkspaceState(repo)
            state.bootstrapColdStart()

            val first = state.createNote(title = "First Note", content = "Initial body")
            val second = state.createNote(title = "Second Note", content = "Second body")
            requireNotNull(first)
            requireNotNull(second)

            state.selectItem(first.item.id)
            assertEquals(first.item.id, state.uiState.value.selectedItemId)

            repo.patchItem(
                id = first.item.id,
                baseRevision = first.item.revision,
                title = "Conflicting External Update",
            )

            state.updateEditorTitle("Dirty Unsaved Title")
            state.updateEditorContent(
                content = "Dirty Unsaved Content",
                selectionStart = 5,
                selectionEnd = 10,
            )
            assertTrue(state.uiState.value.editorDraft.isDirty)

            state.selectItem(second.item.id)
            val afterSelectFail = state.uiState.value
            assertEquals(first.item.id, afterSelectFail.selectedItemId)
            assertEquals(first.item.id, afterSelectFail.selectedItemDetail?.item?.id)
            assertEquals("Dirty Unsaved Title", afterSelectFail.editorDraft.title)
            assertEquals("Dirty Unsaved Content", afterSelectFail.editorDraft.content)
            assertTrue(afterSelectFail.editorDraft.isDirty)
            assertNotNull(afterSelectFail.lastError)

            val savedErrorBeforeCreate = afterSelectFail.lastError
            val created = state.createNote(title = "Should Not Be Created", content = "Noop")
            assertNull(created)

            val afterCreateFail = state.uiState.value
            assertEquals(first.item.id, afterCreateFail.selectedItemId)
            assertEquals("Dirty Unsaved Title", afterCreateFail.editorDraft.title)
            assertEquals("Dirty Unsaved Content", afterCreateFail.editorDraft.content)
            assertTrue(afterCreateFail.editorDraft.isDirty)
            assertEquals(savedErrorBeforeCreate, afterCreateFail.lastError)
            assertFalse(repo.listItems(limit = 50u).any { it.title == "Should Not Be Created" })
        }
    }

    @Test
    fun editorDraftPreservesImeCompositionAcrossEditsAndResetsOnSwitch() {
        val blobsDir = tempFolder.newFolder("blobs-ime").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val state = TypicaWorkspaceState(repo)
            state.bootstrapColdStart()

            val first = state.createNote(title = "IME Note", content = "")
            val second = state.createNote(title = "Other Note", content = "Existing")
            requireNotNull(first)
            requireNotNull(second)

            state.selectItem(first.item.id)
            assertNull(state.uiState.value.editorDraft.compositionStart)
            assertNull(state.uiState.value.editorDraft.compositionEnd)

            state.updateEditorContent(
                content = "ni",
                selectionStart = 2,
                selectionEnd = 2,
                compositionStart = 0,
                compositionEnd = 2,
            )
            val composing = state.uiState.value.editorDraft
            assertEquals(0, composing.compositionStart)
            assertEquals(2, composing.compositionEnd)

            assertTrue(state.saveCurrentDraft())
            val afterSave = state.uiState.value.editorDraft
            assertEquals(0, afterSave.compositionStart)
            assertEquals(2, afterSave.compositionEnd)

            state.selectItem(second.item.id)
            val afterSwitch = state.uiState.value.editorDraft
            assertEquals(second.item.id, afterSwitch.itemId)
            assertNull(afterSwitch.compositionStart)
            assertNull(afterSwitch.compositionEnd)
        }
    }

    @Test
    fun tagFilteringFindsTaggedItemsBeyondFirstHundredUnfilteredItems() {
        val blobsDir = tempFolder.newFolder("blobs-tag-paging").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val expectedIds = mutableSetOf<String>()
            for (idx in 1..3) {
                val tagged = repo.createItem(
                    title = "Tagged Beyond Page $idx",
                    content = "Body $idx",
                    tagNames = listOf("beyond-page"),
                )
                expectedIds.add(tagged.item.id)
            }
            for (idx in 1..110) {
                repo.createItem(
                    title = "Unfiltered Spacer $idx",
                    content = "Spacer $idx",
                    pinned = true,
                )
            }

            val firstPage = repo.listItems(limit = 100u)
            assertEquals(100, firstPage.size)
            assertTrue(firstPage.none { it.id in expectedIds })

            val repoTagged = repo.listItemsByTag("beyond-page")
            assertEquals(expectedIds, repoTagged.map { it.id }.toSet())

            val state = TypicaWorkspaceState(repo)
            state.bootstrapColdStart()
            state.selectTag("beyond-page")
            assertEquals(expectedIds, state.uiState.value.items.map { it.id }.toSet())
        }
    }

    @Test
    fun mediumModeCollapsesSidebarOnSelectOrCreateAndAllowsToggleWithSelection() {
        val blobsDir = tempFolder.newFolder("blobs-medium-sidebar").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val state = TypicaWorkspaceState(repo)
            state.bootstrapColdStart()
            state.updateWindowGeometry(WindowGeometry(widthDp = 760, heightDp = 900))
            assertEquals(AdaptiveLayoutMode.MEDIUM, state.uiState.value.layoutMode)
            assertTrue(state.uiState.value.isSidebarVisible)

            val first = state.createNote(title = "Medium First", content = "One")
            val second = state.createNote(title = "Medium Second", content = "Two")
            requireNotNull(first)
            requireNotNull(second)
            assertFalse(state.uiState.value.isSidebarVisible)

            state.toggleSidebar()
            assertTrue(state.uiState.value.isSidebarVisible)

            state.selectItem(first.item.id)
            assertEquals(first.item.id, state.uiState.value.selectedItemId)
            assertFalse(state.uiState.value.isSidebarVisible)

            state.toggleSidebar()
            assertTrue(state.uiState.value.isSidebarVisible)

            state.selectItem(first.item.id)
            assertFalse(state.uiState.value.isSidebarVisible)
        }
    }

    @Test
    fun activeSearchHitsRefreshWhenChangingScopeOrKindFilter() {
        val blobsDir = tempFolder.newFolder("blobs-search-refresh").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val state = TypicaWorkspaceState(repo)
            state.bootstrapColdStart()

            val workFolder = state.createFolder("Work")
            val personalFolder = state.createFolder("Personal")
            requireNotNull(workFolder)
            requireNotNull(personalFolder)

            val workMarkdown = state.createNote(
                title = "Work Markdown Spec",
                content = "syncprotocol details",
                kind = FfiItemKind.MARKDOWN,
                folderId = workFolder.id,
                tagNames = listOf("alpha"),
                pinned = true,
            )
            val workJson = state.createNote(
                title = "Work Json Payload",
                content = "{\"topic\":\"syncprotocol\"}",
                kind = FfiItemKind.JSON,
                folderId = workFolder.id,
                tagNames = listOf("beta"),
                pinned = false,
            )
            val personalMarkdown = state.createNote(
                title = "Personal Markdown Note",
                content = "syncprotocol personal",
                kind = FfiItemKind.MARKDOWN,
                folderId = personalFolder.id,
                tagNames = listOf("alpha"),
                pinned = false,
            )
            requireNotNull(workMarkdown)
            requireNotNull(workJson)
            requireNotNull(personalMarkdown)

            state.updateSearchQuery("syncprotocol")
            assertEquals(
                setOf(workMarkdown.item.id, workJson.item.id, personalMarkdown.item.id),
                state.uiState.value.searchHits.map { it.itemId }.toSet(),
            )

            state.selectKindFilter(FfiItemKind.JSON)
            assertEquals(
                listOf(workJson.item.id),
                state.uiState.value.searchHits.map { it.itemId },
            )

            state.selectKindFilter(null)
            state.selectFolder(workFolder.id)
            assertEquals(
                setOf(workMarkdown.item.id, workJson.item.id),
                state.uiState.value.searchHits.map { it.itemId }.toSet(),
            )

            state.selectFolder(personalFolder.id)
            assertEquals(
                listOf(personalMarkdown.item.id),
                state.uiState.value.searchHits.map { it.itemId },
            )

            state.selectTag("alpha")
            assertEquals(
                setOf(workMarkdown.item.id, personalMarkdown.item.id),
                state.uiState.value.searchHits.map { it.itemId }.toSet(),
            )

            state.selectPinnedOnly()
            assertEquals(
                listOf(workMarkdown.item.id),
                state.uiState.value.searchHits.map { it.itemId },
            )
        }
    }

    @Test
    fun itemRevisionsCommandOpensInspectorAndRefreshesRevisions() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-revisions-cmd").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val created = state.createNote(title = "Rev Spec", content = "Version 1")
                requireNotNull(created)
                repo.patchItem(
                    id = created.item.id,
                    baseRevision = created.item.revision,
                    contentInline = "Version 2",
                )
                state.selectItem(created.item.id)
                assertFalse(state.uiState.value.isInspectorVisible)

                state.dispatchCommand("item.revisions")
                assertTrue(state.uiState.value.isInspectorVisible)
                assertEquals("item.revisions", state.uiState.value.lastDispatchedCommandId)

                val deadline1 = System.currentTimeMillis() + 5_000L
                while (state.uiState.value.isLoadingRevisions) {
                    if (System.currentTimeMillis() >= deadline1) {
                        fail("Timed out waiting for revisions load")
                    }
                    delay(15L)
                }
                assertTrue(state.uiState.value.selectedRevisions.size >= 2)
                val initialRevCount = state.uiState.value.selectedRevisions.size

                val latest = requireNotNull(repo.getItem(created.item.id))
                repo.patchItem(
                    id = created.item.id,
                    baseRevision = latest.item.revision,
                    contentInline = "Version 3",
                )

                state.dispatchCommand("item.revisions")
                assertTrue(state.uiState.value.isInspectorVisible)
                val deadline2 = System.currentTimeMillis() + 5_000L
                while (state.uiState.value.isLoadingRevisions || state.uiState.value.selectedRevisions.size <= initialRevCount) {
                    if (System.currentTimeMillis() >= deadline2) {
                        fail("Timed out waiting for refreshed revisions")
                    }
                    delay(15L)
                }
                assertTrue(state.uiState.value.selectedRevisions.size > initialRevCount)
            }
        }
    }

    @Test
    fun editorTogglePreviewAndToggleSplitUpdatePresentationMode() {
        val blobsDir = tempFolder.newFolder("blobs-presentation-mode").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val note = state.createNote(title = "Preview Spec", content = "# Heading")
                requireNotNull(note)
                state.selectItem(note.item.id)

                assertEquals(EditorPresentationMode.LIVE_PREVIEW, state.uiState.value.editorPresentationMode)
                assertTrue(state.uiState.value.commands.any { it.id == "item.revisions" })
                assertTrue(state.uiState.value.commands.any { it.id == "editor.toggle_preview" })
                assertTrue(state.uiState.value.commands.any { it.id == "editor.toggle_split" })
                assertTrue(state.uiState.value.commands.any { it.id == "emacs.toggle_preview" })

                state.dispatchCommand("editor.toggle_preview")
                assertEquals(EditorPresentationMode.SOURCE, state.uiState.value.editorPresentationMode)

                state.dispatchCommand("emacs.toggle_preview")
                assertEquals(EditorPresentationMode.LIVE_PREVIEW, state.uiState.value.editorPresentationMode)

                state.dispatchCommand("editor.toggle_split")
                assertEquals(EditorPresentationMode.SPLIT, state.uiState.value.editorPresentationMode)

                state.dispatchCommand("editor.toggle_split")
                assertEquals(EditorPresentationMode.LIVE_PREVIEW, state.uiState.value.editorPresentationMode)

                state.dispatchCommand("editor.toggle_preview")
                assertEquals(EditorPresentationMode.SOURCE, state.uiState.value.editorPresentationMode)

                state.dispatchCommand("editor.toggle_split")
                assertEquals(EditorPresentationMode.SPLIT, state.uiState.value.editorPresentationMode)

                state.dispatchCommand("editor.toggle_split")
                assertEquals(EditorPresentationMode.SOURCE, state.uiState.value.editorPresentationMode)

                state.dispatchCommand("editor.toggle_split")
                assertEquals(EditorPresentationMode.SPLIT, state.uiState.value.editorPresentationMode)

                state.dispatchCommand("editor.toggle_preview")
                assertEquals(EditorPresentationMode.LIVE_PREVIEW, state.uiState.value.editorPresentationMode)
            }
        }
    }

    @Test
    fun editorFindAndReplaceCommandsTrackMatchesNavigationCaseSensitivityAndMutations() {
        val blobsDir = tempFolder.newFolder("blobs-find-replace").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                state.dispatchCommand("editor.find")
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertTrue(state.uiState.value.isSearchFocused)
                assertEquals(0L, state.uiState.value.editorFindFocusNonce)

                val note = state.createNote(
                    title = "Find Spec",
                    content = "Alpha beta alpha BETA\nalpha end",
                )
                requireNotNull(note)
                state.selectItem(note.item.id)

                state.dispatchCommand("editor.find")
                assertTrue(state.uiState.value.isEditorFindVisible)
                assertFalse(state.uiState.value.isEditorReplaceVisible)
                assertFalse(state.uiState.value.isSearchFocused)
                val openFindNonce = state.uiState.value.editorFindFocusNonce
                assertTrue(openFindNonce > 0L)

                state.updateEditorFindQuery("alpha")
                assertEquals(openFindNonce, state.uiState.value.editorFindFocusNonce)
                assertEquals(3, state.uiState.value.editorFindMatchCount)
                assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(0, state.uiState.value.editorDraft.selectionStart)
                assertEquals(5, state.uiState.value.editorDraft.selectionEnd)

                state.dispatchCommand("editor.find_next")
                assertEquals(openFindNonce, state.uiState.value.editorFindFocusNonce)
                assertEquals(1, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(11, state.uiState.value.editorDraft.selectionStart)
                assertEquals(16, state.uiState.value.editorDraft.selectionEnd)

                state.dispatchCommand("editor.find_next")
                assertEquals(openFindNonce, state.uiState.value.editorFindFocusNonce)
                assertEquals(2, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(22, state.uiState.value.editorDraft.selectionStart)
                assertEquals(27, state.uiState.value.editorDraft.selectionEnd)

                state.dispatchCommand("editor.find_next")
                assertEquals(openFindNonce, state.uiState.value.editorFindFocusNonce)
                assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(0, state.uiState.value.editorDraft.selectionStart)
                assertEquals(5, state.uiState.value.editorDraft.selectionEnd)

                state.dispatchCommand("editor.find_prev")
                assertEquals(openFindNonce, state.uiState.value.editorFindFocusNonce)
                assertEquals(2, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(22, state.uiState.value.editorDraft.selectionStart)
                assertEquals(27, state.uiState.value.editorDraft.selectionEnd)

                state.setEditorFindCaseSensitive(true)
                assertEquals(openFindNonce, state.uiState.value.editorFindFocusNonce)
                assertEquals(2, state.uiState.value.editorFindMatchCount)
                assertEquals(1, state.uiState.value.editorFindActiveMatchIndex)

                state.setEditorFindCaseSensitive(false)
                assertEquals(openFindNonce, state.uiState.value.editorFindFocusNonce)
                assertEquals(3, state.uiState.value.editorFindMatchCount)

                state.updateEditorReplaceQuery("gamma")
                assertEquals(openFindNonce, state.uiState.value.editorFindFocusNonce)
                state.dispatchCommand("editor.replace")
                assertEquals(openFindNonce, state.uiState.value.editorFindFocusNonce)
                assertTrue(state.uiState.value.isEditorReplaceVisible)
                assertEquals("Alpha beta alpha BETA\ngamma end", state.uiState.value.editorDraft.content)
                assertTrue(state.uiState.value.editorDraft.isDirty)
                assertEquals(2, state.uiState.value.editorFindMatchCount)

                val replacedAllCount = state.replaceAllEditorMatches()
                assertEquals(2, replacedAllCount)
                assertEquals("gamma beta gamma BETA\ngamma end", state.uiState.value.editorDraft.content)
                assertEquals(0, state.uiState.value.editorFindMatchCount)
                assertNull(state.uiState.value.editorFindActiveMatchIndex)

                state.closeEditorFind()
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertFalse(state.uiState.value.isEditorReplaceVisible)
                assertEquals(openFindNonce, state.uiState.value.editorFindFocusNonce)

                state.dispatchCommand("editor.replace")
                assertTrue(state.uiState.value.isEditorFindVisible)
                assertTrue(state.uiState.value.isEditorReplaceVisible)
                val reopenReplaceNonce = state.uiState.value.editorFindFocusNonce
                assertTrue(reopenReplaceNonce > openFindNonce)

                state.dispatchCommand("editor.find")
                val refocusFindNonce = state.uiState.value.editorFindFocusNonce
                assertTrue(refocusFindNonce > reopenReplaceNonce)

                state.closeEditorFind()
                assertFalse(state.uiState.value.isEditorFindVisible)

                state.setLocalPin("4321")
                state.lockApp()
                state.dispatchCommand("item.revisions")
                assertFalse(state.uiState.value.isInspectorVisible)
                state.dispatchCommand("editor.find")
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertEquals(refocusFindNonce, state.uiState.value.editorFindFocusNonce)
                state.dispatchCommand("editor.toggle_preview")
                assertEquals(EditorPresentationMode.LIVE_PREVIEW, state.uiState.value.editorPresentationMode)
            }
        }
    }

    @Test
    fun editorFindReplacePreservesDetailSyncTokenAndQueuesUndoablePatches() {
        val blobsDir = tempFolder.newFolder("blobs-find-undo").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val note = state.createNote(
                    title = "Undo Replace",
                    content = "Alpha beta alpha BETA\nalpha end",
                )
                requireNotNull(note)
                val other = state.createNote(
                    title = "Second Note",
                    content = "Second body",
                )
                requireNotNull(other)
                state.selectItem(note.item.id)

                val tokenBeforeReplace = state.uiState.value.editorDraft.detailSyncToken
                assertTrue(state.uiState.value.editorDraft.pendingEdits.isEmpty())

                state.openEditorFind(includeReplace = true)
                state.updateEditorFindQuery("alpha")
                state.findPreviousEditorMatch()
                state.updateEditorReplaceQuery("gamma")

                val beforeSingle = state.uiState.value.editorDraft.content
                assertTrue(state.replaceCurrentEditorMatch())
                val afterSingleDraft = state.uiState.value.editorDraft
                assertEquals(tokenBeforeReplace, afterSingleDraft.detailSyncToken)
                assertEquals("Alpha beta alpha BETA\ngamma end", afterSingleDraft.content)
                assertEquals(1, afterSingleDraft.pendingEdits.size)
                val firstEdit = afterSingleDraft.pendingEdits.last()
                assertEquals(tokenBeforeReplace, firstEdit.detailSyncToken)
                assertEquals(afterSingleDraft.content, firstEdit.expectedContent)
                assertEquals(
                    afterSingleDraft.content,
                    EditorPendingEditApplier.applyPatchesToText(beforeSingle, firstEdit.patches),
                )

                val beforeAll = afterSingleDraft.content
                val replacedAll = state.replaceAllEditorMatches()
                assertEquals(2, replacedAll)
                val afterAllDraft = state.uiState.value.editorDraft
                assertEquals(tokenBeforeReplace, afterAllDraft.detailSyncToken)
                assertEquals("gamma beta gamma BETA\ngamma end", afterAllDraft.content)
                assertEquals(2, afterAllDraft.pendingEdits.size)
                val secondEdit = afterAllDraft.pendingEdits.last()
                assertEquals(2, secondEdit.patches.size)
                assertEquals(
                    afterAllDraft.content,
                    EditorPendingEditApplier.applyPatchesToText(beforeAll, secondEdit.patches),
                )
                assertEquals(
                    afterAllDraft.content,
                    EditorPendingEditApplier.applyPendingEditsToText(
                        initialText = beforeSingle,
                        pendingEdits = afterAllDraft.pendingEdits,
                        lastAppliedToken = 0L,
                        detailSyncToken = tokenBeforeReplace,
                    ),
                )

                assertTrue(state.saveCurrentDraft())
                assertEquals(tokenBeforeReplace, state.uiState.value.editorDraft.detailSyncToken)
                assertEquals(2, state.uiState.value.editorDraft.pendingEdits.size)

                state.selectItem(other.item.id)
                assertTrue(state.uiState.value.editorDraft.detailSyncToken != tokenBeforeReplace)
                assertTrue(state.uiState.value.editorDraft.pendingEdits.isEmpty())
            }
        }
    }

    @Test
    fun editorFindSupportsStructuredItemsAndGatesBinaryMediaKinds() {
        val blobsDir = tempFolder.newFolder("blobs-find-kinds").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val structuredSamples = listOf(
                    FfiItemKind.JSON to "{\"name\":\"typica\",\"note\":\"typica\"}",
                    FfiItemKind.JSONL to "{\"k\":\"typica\"}\n{\"k\":\"other\"}",
                    FfiItemKind.XML to "<root><item>typica</item></root>",
                    FfiItemKind.HTML to "<p>typica</p>",
                    FfiItemKind.LINK to "{\"url\":\"https://typica.dev\",\"notes\":\"typica\"}",
                )

                for ((kind, body) in structuredSamples) {
                    assertTrue(state.supportsEditorFind(kind))
                    val created = state.createNote(
                        title = "Kind ${kind.name}",
                        content = body,
                        kind = kind,
                    )
                    requireNotNull(created)
                    state.selectItem(created.item.id)
                    val syncToken = state.uiState.value.editorDraft.detailSyncToken

                    state.dispatchCommand("editor.find")
                    assertTrue(state.uiState.value.isEditorFindVisible)
                    val revealBefore = state.uiState.value.editorFindRevealToken
                    state.updateEditorFindQuery("typica")
                    assertTrue(state.uiState.value.editorFindMatchCount >= 1)
                    assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)
                    assertTrue(state.uiState.value.editorFindRevealToken > revealBefore)
                    val firstMatch = state.uiState.value.editorFindMatchRanges.first()
                    assertEquals(firstMatch.start, state.uiState.value.editorDraft.selectionStart)
                    assertEquals(firstMatch.end, state.uiState.value.editorDraft.selectionEnd)

                    state.updateEditorReplaceQuery("notes")
                    assertTrue(state.replaceCurrentEditorMatch())
                    assertEquals(syncToken, state.uiState.value.editorDraft.detailSyncToken)
                    assertTrue(state.uiState.value.editorDraft.content.contains("notes"))
                    state.closeEditorFind()
                }

                val sha = repo.registerLocalBlob("image/png", byteArrayOf(1, 2, 3), pinned = true)
                val imageDetail = repo.createItemWithBlob(
                    title = "Diagram",
                    content = "{\"caption\":\"typica diagram\"}",
                    kind = FfiItemKind.IMAGE,
                    blobSha256 = sha,
                    mimeType = "image/png",
                )
                assertFalse(state.supportsEditorFind(FfiItemKind.IMAGE))
                assertFalse(state.supportsEditorFind(FfiItemKind.AUDIO))
                assertFalse(state.supportsEditorFind(FfiItemKind.VIDEO))
                assertFalse(state.supportsEditorFind(FfiItemKind.FILE))

                state.selectItem(imageDetail.item.id)
                state.dispatchCommand("editor.find")
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertTrue(state.uiState.value.isSearchFocused)
                state.openEditorFind(includeReplace = true)
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertFalse(state.findNextEditorMatch())
                assertFalse(state.findPreviousEditorMatch())
                assertFalse(state.replaceCurrentEditorMatch())
                assertEquals(0, state.replaceAllEditorMatches())
            }
        }
    }

    @Test
    fun emacsIsearchCommandsOpenFindBarAdvanceMatchesAndEnforceGuards() {
        val blobsDir = tempFolder.newFolder("blobs-emacs-isearch").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val expectedIds = listOf("emacs.isearch_forward", "emacs.isearch_backward")
                val catalogIds = state.uiState.value.commands.map { it.id }.toSet()
                for (id in expectedIds) {
                    assertTrue("Missing command $id", id in catalogIds)
                    state.updateCommandPaletteQuery(id)
                    assertTrue(
                        "Command palette missing $id",
                        state.filteredCommands().any { it.id == id },
                    )
                }
                state.updateCommandPaletteQuery("")

                state.dispatchCommand("emacs.isearch_forward")
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertTrue(state.uiState.value.isSearchFocused)
                assertEquals(0L, state.uiState.value.editorFindFocusNonce)

                state.dispatchCommand("emacs.isearch_backward")
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertTrue(state.uiState.value.isSearchFocused)
                assertEquals(0L, state.uiState.value.editorFindFocusNonce)

                val sha = repo.registerLocalBlob("image/png", byteArrayOf(1, 2, 3), pinned = true)
                val imageDetail = repo.createItemWithBlob(
                    title = "Isearch Diagram",
                    content = "{\"caption\":\"alpha\"}",
                    kind = FfiItemKind.IMAGE,
                    blobSha256 = sha,
                    mimeType = "image/png",
                )
                state.selectItem(imageDetail.item.id)
                state.dispatchCommand("emacs.isearch_forward")
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertTrue(state.uiState.value.isSearchFocused)

                state.setupVault("correct horse battery staple")
                val vaultFolder = state.createFolder("Vault", isVault = true)
                requireNotNull(vaultFolder)
                val secretNote = state.createNote(
                    title = "Locked Isearch Note",
                    content = "alpha secret alpha",
                    folderId = vaultFolder.id,
                    encrypt = true,
                )
                requireNotNull(secretNote)

                val note = state.createNote(
                    title = "Emacs Isearch Spec",
                    content = "Alpha beta alpha BETA\nalpha end",
                )
                requireNotNull(note)
                state.selectItem(note.item.id)

                state.dispatchCommand("emacs.isearch_forward")
                assertTrue(state.uiState.value.isEditorFindVisible)
                assertFalse(state.uiState.value.isEditorReplaceVisible)
                assertFalse(state.uiState.value.isSearchFocused)
                val nonceOpenForward = state.uiState.value.editorFindFocusNonce
                assertTrue(nonceOpenForward > 0L)

                state.dispatchCommand("emacs.isearch_backward")
                assertTrue(state.uiState.value.isEditorFindVisible)
                assertFalse(state.uiState.value.isEditorReplaceVisible)
                val nonceRefocusEmpty = state.uiState.value.editorFindFocusNonce
                assertTrue(nonceRefocusEmpty > nonceOpenForward)

                state.updateEditorFindQuery("alpha")
                assertEquals(nonceRefocusEmpty, state.uiState.value.editorFindFocusNonce)
                assertEquals(3, state.uiState.value.editorFindMatchCount)
                assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(0, state.uiState.value.editorDraft.selectionStart)
                assertEquals(5, state.uiState.value.editorDraft.selectionEnd)

                state.dispatchCommand("emacs.isearch_forward")
                assertEquals(nonceRefocusEmpty, state.uiState.value.editorFindFocusNonce)
                assertEquals(1, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(11, state.uiState.value.editorDraft.selectionStart)
                assertEquals(16, state.uiState.value.editorDraft.selectionEnd)

                state.dispatchCommand("emacs.isearch_forward")
                assertEquals(nonceRefocusEmpty, state.uiState.value.editorFindFocusNonce)
                assertEquals(2, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(22, state.uiState.value.editorDraft.selectionStart)
                assertEquals(27, state.uiState.value.editorDraft.selectionEnd)

                state.dispatchCommand("emacs.isearch_forward")
                assertEquals(nonceRefocusEmpty, state.uiState.value.editorFindFocusNonce)
                assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(0, state.uiState.value.editorDraft.selectionStart)
                assertEquals(5, state.uiState.value.editorDraft.selectionEnd)

                state.dispatchCommand("emacs.isearch_backward")
                assertEquals(nonceRefocusEmpty, state.uiState.value.editorFindFocusNonce)
                assertEquals(2, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(22, state.uiState.value.editorDraft.selectionStart)
                assertEquals(27, state.uiState.value.editorDraft.selectionEnd)

                state.dispatchCommand("emacs.isearch_backward")
                assertEquals(nonceRefocusEmpty, state.uiState.value.editorFindFocusNonce)
                assertEquals(1, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(11, state.uiState.value.editorDraft.selectionStart)
                assertEquals(16, state.uiState.value.editorDraft.selectionEnd)

                state.closeEditorFind()
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertEquals("alpha", state.uiState.value.editorFindQuery)

                state.dispatchCommand("emacs.isearch_backward")
                assertTrue(state.uiState.value.isEditorFindVisible)
                assertFalse(state.uiState.value.isEditorReplaceVisible)
                val nonceReopenBackward = state.uiState.value.editorFindFocusNonce
                assertTrue(nonceReopenBackward > nonceRefocusEmpty)
                assertEquals(1, state.uiState.value.editorFindActiveMatchIndex)

                state.dispatchCommand("emacs.isearch_backward")
                assertEquals(nonceReopenBackward, state.uiState.value.editorFindFocusNonce)
                assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)

                state.updateEditorFindQuery("")
                state.closeEditorFind()
                state.dispatchCommand("emacs.isearch_backward")
                assertTrue(state.uiState.value.isEditorFindVisible)
                val nonceOpenBackward = state.uiState.value.editorFindFocusNonce
                assertTrue(nonceOpenBackward > nonceReopenBackward)

                state.selectItem(secretNote.item.id)
                state.dispatchCommand("app.lock_vault")
                assertTrue(state.uiState.value.editorDraft.isLocked)
                state.dispatchCommand("emacs.isearch_forward")
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertTrue(state.uiState.value.isSearchFocused)
                assertEquals(nonceOpenBackward, state.uiState.value.editorFindFocusNonce)

                state.selectItem(note.item.id)
                state.setLocalPin("4321")
                state.lockApp()
                state.dispatchCommand("emacs.isearch_forward")
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertFalse(state.uiState.value.isSearchFocused)
                assertEquals(nonceOpenBackward, state.uiState.value.editorFindFocusNonce)

                state.dispatchCommand("emacs.isearch_backward")
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertFalse(state.uiState.value.isSearchFocused)
                assertEquals(nonceOpenBackward, state.uiState.value.editorFindFocusNonce)
            }
        }
    }

    @Test
    fun vimSearchCommandsAndEmacsFindFileTrackDirectionPromptCountAndGuards() {
        val blobsDir = tempFolder.newFolder("blobs-vim-search-emacs-find").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val expectedIds = listOf(
                    "vim.search_forward",
                    "vim.search_backward",
                    "vim.search_next",
                    "vim.search_prev",
                    "emacs.find_file",
                )
                val catalogIds = state.uiState.value.commands.map { it.id }.toSet()
                for (id in expectedIds) {
                    assertTrue("Missing command $id", id in catalogIds)
                    state.updateCommandPaletteQuery(id)
                    assertTrue(
                        "Command palette missing $id",
                        state.filteredCommands().any { it.id == id },
                    )
                }
                state.updateCommandPaletteQuery("")

                assertEquals(EditorFindDirection.FORWARD, state.uiState.value.vimSearchDirection)
                assertEquals(EditorFindDirection.FORWARD, state.uiState.value.editorFindPromptDirection)

                state.dispatchCommand("emacs.find_file")
                assertTrue(state.uiState.value.isSearchFocused)
                val searchTokenAfterEmacsFind = state.uiState.value.searchFocusRequestToken
                assertTrue(searchTokenAfterEmacsFind > 0L)

                state.dispatchCommand("vim.search_backward")
                assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.vimSearchDirection)
                assertEquals(EditorFindDirection.FORWARD, state.uiState.value.editorFindPromptDirection)
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertTrue(state.uiState.value.isSearchFocused)
                assertTrue(state.uiState.value.searchFocusRequestToken > searchTokenAfterEmacsFind)

                state.dispatchCommand("vim.search_forward")
                assertEquals(EditorFindDirection.FORWARD, state.uiState.value.vimSearchDirection)
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertTrue(state.uiState.value.isSearchFocused)

                state.dispatchCommand("vim.search_next")
                assertFalse(state.uiState.value.isEditorFindVisible)
                state.dispatchCommand("vim.search_prev")
                assertFalse(state.uiState.value.isEditorFindVisible)

                val sha = repo.registerLocalBlob("image/png", byteArrayOf(1, 2, 3), pinned = true)
                val imageDetail = repo.createItemWithBlob(
                    title = "Vim Search Diagram",
                    content = "{\"caption\":\"alpha\"}",
                    kind = FfiItemKind.IMAGE,
                    blobSha256 = sha,
                    mimeType = "image/png",
                )
                state.selectItem(imageDetail.item.id)
                val tokenBeforeNonFindable = state.uiState.value.searchFocusRequestToken
                state.dispatchCommand("vim.search_backward")
                assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.vimSearchDirection)
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertTrue(state.uiState.value.isSearchFocused)
                assertTrue(state.uiState.value.searchFocusRequestToken > tokenBeforeNonFindable)

                state.dispatchCommand("vim.search_next")
                assertFalse(state.uiState.value.isEditorFindVisible)
                state.dispatchCommand("vim.search_prev")
                assertFalse(state.uiState.value.isEditorFindVisible)

                state.setupVault("correct horse battery staple")
                val vaultFolder = state.createFolder("Vault", isVault = true)
                requireNotNull(vaultFolder)
                val secretNote = state.createNote(
                    title = "Locked Vim Note",
                    content = "alpha secret alpha",
                    folderId = vaultFolder.id,
                    encrypt = true,
                )
                requireNotNull(secretNote)

                val note = state.createNote(
                    title = "Vim Search Spec",
                    content = "alpha beta alpha gamma alpha delta alpha",
                )
                requireNotNull(note)
                state.selectItem(note.item.id)

                state.updateWindowGeometry(WindowGeometry(widthDp = 412, heightDp = 915))
                assertEquals(CompactRoute.EDITOR, state.uiState.value.compactRoute)
                state.dispatchCommand("emacs.find_file")
                assertEquals(CompactRoute.ITEM_LIST, state.uiState.value.compactRoute)
                assertTrue(state.uiState.value.isSearchFocused)
                assertFalse(state.uiState.value.editorDraft.isFocused)
                state.updateWindowGeometry(WindowGeometry(widthDp = 1024, heightDp = 800))

                state.updateEditorSelection(18, 18)
                state.dispatchCommand("vim.search_backward")
                assertTrue(state.uiState.value.isEditorFindVisible)
                assertFalse(state.uiState.value.isEditorReplaceVisible)
                assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.vimSearchDirection)
                assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.editorFindPromptDirection)
                val backwardNonce = state.uiState.value.editorFindFocusNonce
                assertTrue(backwardNonce > 0L)

                state.updateEditorFindQuery("alpha")
                assertEquals(4, state.uiState.value.editorFindMatchCount)
                assertEquals(1, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(11, state.uiState.value.editorDraft.selectionStart)
                assertEquals(16, state.uiState.value.editorDraft.selectionEnd)

                assertTrue(state.submitEditorFind())
                assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(0, state.uiState.value.editorDraft.selectionStart)
                assertEquals(5, state.uiState.value.editorDraft.selectionEnd)

                assertTrue(state.submitEditorFind())
                assertEquals(3, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(35, state.uiState.value.editorDraft.selectionStart)
                assertEquals(40, state.uiState.value.editorDraft.selectionEnd)

                state.dispatchCommand("vim.search_next")
                assertEquals(2, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.vimSearchDirection)

                state.dispatchCommand("vim.search_prev")
                assertEquals(3, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.vimSearchDirection)

                state.closeEditorFind()
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertEquals(EditorFindDirection.FORWARD, state.uiState.value.editorFindPromptDirection)
                assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.vimSearchDirection)

                state.updateEditorFindQuery("")
                state.dispatchCommand("vim.search_next")
                assertTrue(state.uiState.value.isEditorFindVisible)
                assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.editorFindPromptDirection)
                assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.vimSearchDirection)
                state.updateEditorSelection(0, 0)
                state.updateEditorFindQuery("alpha")
                assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)

                state.updateEditorFindQuery("")
                state.closeEditorFind()
                state.dispatchCommand("vim.search_prev")
                assertTrue(state.uiState.value.isEditorFindVisible)
                assertEquals(EditorFindDirection.FORWARD, state.uiState.value.editorFindPromptDirection)
                assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.vimSearchDirection)
                state.updateEditorSelection(2, 2)
                state.updateEditorFindQuery("alpha")
                assertEquals(1, state.uiState.value.editorFindActiveMatchIndex)
                assertTrue(state.submitEditorFind())
                assertEquals(2, state.uiState.value.editorFindActiveMatchIndex)

                state.updateEditorSelection(2, 2)
                state.dispatchCommand("vim.search_backward")
                state.updateEditorFindQuery("bet")
                state.closeEditorFind()
                state.updateEditorSelection(0, 0)
                state.dispatchCommand("vim.search_backward")
                state.updateEditorFindQuery("alpha")
                assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)

                val wrapNote = state.createNote(
                    title = "Wrap Backward Note",
                    content = "beta alpha gamma alpha",
                )
                requireNotNull(wrapNote)
                state.selectItem(wrapNote.item.id)
                state.updateEditorFindQuery("")
                state.updateEditorSelection(0, 0)
                state.dispatchCommand("vim.search_backward")
                state.updateEditorFindQuery("alpha")
                assertEquals(1, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(17, state.uiState.value.editorDraft.selectionStart)
                assertEquals(22, state.uiState.value.editorDraft.selectionEnd)

                state.selectItem(note.item.id)
                state.updateEditorFindQuery("")
                state.closeEditorFind()
                state.dispatchCommand("vim.search_forward")
                assertEquals(EditorFindDirection.FORWARD, state.uiState.value.vimSearchDirection)
                assertEquals(EditorFindDirection.FORWARD, state.uiState.value.editorFindPromptDirection)

                state.updateEditorFindQuery("")
                state.closeEditorFind()
                state.updateEditorSelection(18, 18)
                state.dispatchCommand("vim.search_prev")
                assertTrue(state.uiState.value.isEditorFindVisible)
                assertEquals(EditorFindDirection.FORWARD, state.uiState.value.vimSearchDirection)
                assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.editorFindPromptDirection)
                state.updateEditorFindQuery("alpha")
                assertEquals(1, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(11, state.uiState.value.editorDraft.selectionStart)
                assertEquals(16, state.uiState.value.editorDraft.selectionEnd)
                assertTrue(state.submitEditorFind())
                assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)
                assertEquals(EditorFindDirection.FORWARD, state.uiState.value.vimSearchDirection)

                state.dispatchCommand("vim.search_next")
                assertEquals(1, state.uiState.value.editorFindActiveMatchIndex)

                state.dispatchCommand("vim.search_backward")
                assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.editorFindPromptDirection)
                state.dispatchCommand("editor.find")
                assertEquals(EditorFindDirection.FORWARD, state.uiState.value.editorFindPromptDirection)

                state.dispatchCommand("vim.search_backward")
                assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.editorFindPromptDirection)
                state.dispatchCommand("emacs.isearch_forward")
                assertEquals(EditorFindDirection.FORWARD, state.uiState.value.editorFindPromptDirection)

                state.dispatchCommand("vim.search_backward")
                assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.editorFindPromptDirection)
                state.dispatchCommand("emacs.isearch_backward")
                assertEquals(EditorFindDirection.FORWARD, state.uiState.value.editorFindPromptDirection)

                state.dispatchCommand("vim.search_backward")
                assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.editorFindPromptDirection)
                state.dispatchCommand("vim.search_forward")
                assertEquals(EditorFindDirection.FORWARD, state.uiState.value.editorFindPromptDirection)

                state.dispatchCommand("vim.search_forward")
                state.updateEditorSelection(0, 0)
                state.updateEditorFindQuery("alpha")
                assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)

                val bridge = AndroidKeymapBridge(FfiKeymapMode.VIM)
                try {
                    fun sendVimKey(input: HardwareKeyInput) {
                        val res = bridge.processKey(input, hasActiveComposition = false)
                        val currentDraft = state.uiState.value.editorDraft
                        KeymapInvocationDispatcher.dispatch(
                            initialState = TextBufferState(
                                text = currentDraft.content,
                                cursor = currentDraft.selectionStart,
                                selectionEnd = currentDraft.selectionEnd,
                            ),
                            result = res,
                            onExecuteCommand = state::dispatchCommand,
                        )
                    }

                    sendVimKey(HardwareKeyInput("2"))
                    sendVimKey(HardwareKeyInput("n"))
                    assertEquals(2, state.uiState.value.editorFindActiveMatchIndex)

                    sendVimKey(HardwareKeyInput("2"))
                    sendVimKey(HardwareKeyInput("N", shift = true))
                    assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)

                    sendVimKey(HardwareKeyInput("?"))
                    assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.vimSearchDirection)
                    sendVimKey(HardwareKeyInput("2"))
                    sendVimKey(HardwareKeyInput("n"))
                    assertEquals(2, state.uiState.value.editorFindActiveMatchIndex)

                    sendVimKey(HardwareKeyInput("2"))
                    sendVimKey(HardwareKeyInput("N", shift = true))
                    assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)

                    sendVimKey(HardwareKeyInput("/"))
                    assertEquals(EditorFindDirection.FORWARD, state.uiState.value.vimSearchDirection)
                    state.updateEditorSelection(0, 0)
                    state.updateEditorFindQuery("alpha")
                    assertEquals(0, state.uiState.value.editorFindActiveMatchIndex)
                    assertEquals(0, state.uiState.value.editorDraft.selectionStart)
                    assertEquals(5, state.uiState.value.editorDraft.selectionEnd)

                    state.closeEditorFind()
                    assertNull(state.uiState.value.editorFindActiveMatchIndex)
                    sendVimKey(HardwareKeyInput("n"))
                    assertEquals(1, state.uiState.value.editorFindActiveMatchIndex)
                    assertEquals(11, state.uiState.value.editorDraft.selectionStart)
                    assertEquals(16, state.uiState.value.editorDraft.selectionEnd)

                    state.closeEditorFind()
                    assertNull(state.uiState.value.editorFindActiveMatchIndex)
                    sendVimKey(HardwareKeyInput("2"))
                    sendVimKey(HardwareKeyInput("n"))
                    assertEquals(3, state.uiState.value.editorFindActiveMatchIndex)
                    assertEquals(35, state.uiState.value.editorDraft.selectionStart)
                    assertEquals(40, state.uiState.value.editorDraft.selectionEnd)

                    state.closeEditorFind()
                    assertNull(state.uiState.value.editorFindActiveMatchIndex)
                    sendVimKey(HardwareKeyInput("N", shift = true))
                    assertEquals(2, state.uiState.value.editorFindActiveMatchIndex)
                    assertEquals(23, state.uiState.value.editorDraft.selectionStart)
                    assertEquals(28, state.uiState.value.editorDraft.selectionEnd)

                    sendVimKey(HardwareKeyInput("?"))
                    assertEquals(EditorFindDirection.BACKWARD, state.uiState.value.vimSearchDirection)
                    state.closeEditorFind()
                    assertNull(state.uiState.value.editorFindActiveMatchIndex)
                    sendVimKey(HardwareKeyInput("n"))
                    assertEquals(1, state.uiState.value.editorFindActiveMatchIndex)
                    assertEquals(11, state.uiState.value.editorDraft.selectionStart)
                    assertEquals(16, state.uiState.value.editorDraft.selectionEnd)

                    state.closeEditorFind()
                    assertNull(state.uiState.value.editorFindActiveMatchIndex)
                    sendVimKey(HardwareKeyInput("N", shift = true))
                    assertEquals(2, state.uiState.value.editorFindActiveMatchIndex)
                    assertEquals(23, state.uiState.value.editorDraft.selectionStart)
                    assertEquals(28, state.uiState.value.editorDraft.selectionEnd)
                } finally {
                    bridge.close()
                }

                state.closeEditorFind()
                state.selectItem(secretNote.item.id)
                state.dispatchCommand("app.lock_vault")
                assertTrue(state.uiState.value.editorDraft.isLocked)
                val tokenVaultLocked = state.uiState.value.searchFocusRequestToken
                state.dispatchCommand("vim.search_next")
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertEquals(tokenVaultLocked, state.uiState.value.searchFocusRequestToken)
                state.dispatchCommand("vim.search_prev")
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertEquals(tokenVaultLocked, state.uiState.value.searchFocusRequestToken)
                state.dispatchCommand("vim.search_forward")
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertTrue(state.uiState.value.isSearchFocused)
                assertTrue(state.uiState.value.searchFocusRequestToken > tokenVaultLocked)

                state.selectItem(note.item.id)
                state.setLocalPin("4321")
                state.lockApp()
                val tokenLocked = state.uiState.value.searchFocusRequestToken
                val nonceLocked = state.uiState.value.editorFindFocusNonce
                val dirBeforeLock = state.uiState.value.vimSearchDirection
                for (cmd in expectedIds) {
                    state.dispatchCommand(cmd)
                }
                assertFalse(state.uiState.value.isEditorFindVisible)
                assertFalse(state.uiState.value.isSearchFocused)
                assertEquals(tokenLocked, state.uiState.value.searchFocusRequestToken)
                assertEquals(nonceLocked, state.uiState.value.editorFindFocusNonce)
                assertEquals(dirBeforeLock, state.uiState.value.vimSearchDirection)
            }
        }
    }
}

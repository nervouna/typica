package io.damao.typica

import io.damao.typica.data.TypicaRepository
import io.damao.typica.state.TypicaWorkspaceState
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.typica_ffi.FfiItemKind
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
            assertNotNull(ui.coldStartLatencyMs)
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
}

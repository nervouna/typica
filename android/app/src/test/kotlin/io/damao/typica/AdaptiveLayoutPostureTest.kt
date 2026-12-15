package io.damao.typica

import io.damao.typica.data.TypicaRepository
import io.damao.typica.state.AdaptiveLayoutMode
import io.damao.typica.state.AdaptiveLayoutResolver
import io.damao.typica.state.CompactRoute
import io.damao.typica.state.FoldOrientation
import io.damao.typica.state.FoldState
import io.damao.typica.state.FoldingPosture
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.state.WindowGeometry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class AdaptiveLayoutPostureTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun resolvesCompactMediumFoldableAndExpandedModes() {
        assertEquals(
            AdaptiveLayoutMode.COMPACT,
            AdaptiveLayoutResolver.resolve(WindowGeometry(widthDp = 412, heightDp = 915)),
        )
        assertEquals(
            AdaptiveLayoutMode.MEDIUM,
            AdaptiveLayoutResolver.resolve(
                WindowGeometry(
                    widthDp = 580,
                    heightDp = 720,
                    posture = FoldingPosture(
                        hasFold = true,
                        isSeparating = true,
                        orientation = FoldOrientation.VERTICAL_HINGE,
                        state = FoldState.HALF_OPENED,
                        hingeBoundsDp = 24f,
                        paneSplitRatio = 0.5f,
                    ),
                )
            ),
        )
        assertEquals(
            AdaptiveLayoutMode.MEDIUM,
            AdaptiveLayoutResolver.resolve(WindowGeometry(widthDp = 760, heightDp = 900)),
        )
        assertEquals(
            AdaptiveLayoutMode.EXPANDED,
            AdaptiveLayoutResolver.resolve(WindowGeometry(widthDp = 1100, heightDp = 800)),
        )
    }

    @Test
    fun preservesScrollSelectionFocusAndDraftAcrossFoldTransitions() {
        val blobsDir = tempFolder.newFolder("blobs").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val state = TypicaWorkspaceState(repo)
            state.bootstrapColdStart()

            val created = state.createNote(
                title = "Foldable Note",
                content = "Line one\nLine two\nLine three",
            )
            requireNotNull(created)

            state.updateWindowGeometry(WindowGeometry(widthDp = 412, heightDp = 915))
            assertEquals(AdaptiveLayoutMode.COMPACT, state.uiState.value.layoutMode)
            assertEquals(CompactRoute.EDITOR, state.uiState.value.compactRoute)

            state.updateEditorTitle("Foldable Note Edited")
            state.updateEditorContent(
                content = "Line one\nLine two updated\nLine three",
                selectionStart = 9,
                selectionEnd = 17,
            )
            state.updateEditorScroll(240)
            state.updateEditorFocus(true)
            state.updateListScroll(index = 3, offsetPx = 48)

            val unfoldedPosture = WindowGeometry(
                widthDp = 720,
                heightDp = 840,
                posture = FoldingPosture(
                    hasFold = true,
                    isSeparating = true,
                    orientation = FoldOrientation.VERTICAL_HINGE,
                    state = FoldState.HALF_OPENED,
                    hingeBoundsDp = 20f,
                    paneSplitRatio = 0.5f,
                ),
            )
            state.updateWindowGeometry(unfoldedPosture)

            val unfolded = state.uiState.value
            assertEquals(AdaptiveLayoutMode.MEDIUM, unfolded.layoutMode)
            assertEquals(created.item.id, unfolded.selectedItemId)
            assertEquals("Foldable Note Edited", unfolded.editorDraft.title)
            assertEquals("Line one\nLine two updated\nLine three", unfolded.editorDraft.content)
            assertEquals(9, unfolded.editorDraft.selectionStart)
            assertEquals(17, unfolded.editorDraft.selectionEnd)
            assertEquals(240, unfolded.editorDraft.scrollOffsetPx)
            assertTrue(unfolded.editorDraft.isFocused)
            assertTrue(unfolded.editorDraft.isDirty)
            assertEquals(3, unfolded.listScrollIndex)
            assertEquals(48, unfolded.listScrollOffsetPx)

            state.updateWindowGeometry(WindowGeometry(widthDp = 1200, heightDp = 900))
            assertEquals(AdaptiveLayoutMode.EXPANDED, state.uiState.value.layoutMode)
            assertEquals(9, state.uiState.value.editorDraft.selectionStart)
            assertEquals(17, state.uiState.value.editorDraft.selectionEnd)
            assertEquals(240, state.uiState.value.editorDraft.scrollOffsetPx)

            state.updateWindowGeometry(WindowGeometry(widthDp = 412, heightDp = 915))
            val refolded = state.uiState.value
            assertEquals(AdaptiveLayoutMode.COMPACT, refolded.layoutMode)
            assertEquals(CompactRoute.EDITOR, refolded.compactRoute)
            assertEquals("Foldable Note Edited", refolded.editorDraft.title)
            assertEquals(9, refolded.editorDraft.selectionStart)
            assertEquals(17, refolded.editorDraft.selectionEnd)
            assertEquals(240, refolded.editorDraft.scrollOffsetPx)
            assertTrue(refolded.editorDraft.isFocused)
        }
    }
}

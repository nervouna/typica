package io.damao.typica

import io.damao.typica.ui.theme.toTypicaColors
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.typica_ffi.FfiItemCreate
import uniffi.typica_ffi.FfiItemFilter
import uniffi.typica_ffi.FfiItemKind
import uniffi.typica_ffi.FfiItemPatch
import uniffi.typica_ffi.FfiKeyModifiers
import uniffi.typica_ffi.FfiKeymapEngine
import uniffi.typica_ffi.FfiKeymapMode
import uniffi.typica_ffi.FfiLinkType
import uniffi.typica_ffi.FfiMarkdownDocument
import uniffi.typica_ffi.FfiThemeAppearance
import uniffi.typica_ffi.FfiVimMode
import uniffi.typica_ffi.TypicaWorkspace
import uniffi.typica_ffi.builtinThemePresets
import uniffi.typica_ffi.extractLinks
import uniffi.typica_ffi.formatJson
import uniffi.typica_ffi.listKeymapCommands
import uniffi.typica_ffi.resolveTheme
import uniffi.typica_ffi.validateJson

class UniFFIRoundTripTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun roundTripsWorkspaceItemsRevisionsAndBacklinks() {
        val blobsDir = tempFolder.newFolder("blobs-ffi").absolutePath
        TypicaWorkspace.openInMemory(blobsDir).use { ws ->
            val folder = ws.createFolder("Knowledge", null, false)
            assertEquals("Knowledge", folder.name)

            val target = ws.createItem(
                FfiItemCreate(
                    id = "note-target",
                    kind = FfiItemKind.MARKDOWN,
                    title = "Target Note",
                    contentInline = "Revision one body",
                    folderId = folder.id,
                    tagNames = listOf("kotlin", "ffi"),
                    pinned = true,
                    encrypt = false,
                ),
                "android",
            )
            assertEquals(1uL, target.item.revision)
            assertEquals(2, target.tags.size)

            val source = ws.createItem(
                FfiItemCreate(
                    id = "note-source",
                    kind = FfiItemKind.MARKDOWN,
                    title = "Linking Note",
                    contentInline = "References [[note-target]]",
                    folderId = folder.id,
                    tagNames = emptyList(),
                    pinned = false,
                    encrypt = false,
                ),
                "android",
            )

            val patched = ws.patchItem(
                target.item.id,
                FfiItemPatch(
                    title = "Target Note v2",
                    contentInline = "Revision two body",
                    clearContent = false,
                    folderId = null,
                    clearFolder = false,
                    pinned = null,
                    archived = null,
                    tagNames = null,
                    baseRevision = 1uL,
                ),
                "android",
            )
            assertEquals(2uL, patched.item.revision)
            assertEquals("Target Note v2", patched.item.title)

            val revisions = ws.listItemRevisions(target.item.id)
            assertEquals(2, revisions.size)

            val restored = ws.restoreItemRevision(target.item.id, 1uL, "android")
            assertEquals(3uL, restored.item.revision)
            assertEquals("Revision one body", restored.item.contentInline)

            val backlinks = ws.getBacklinks(target.item.id)
            assertEquals(1, backlinks.size)
            assertEquals(source.item.id, backlinks.first().item.id)

            val filtered = ws.listItems(
                FfiItemFilter(
                    folderId = folder.id,
                    kind = FfiItemKind.MARKDOWN,
                    pinnedOnly = true,
                    archived = null,
                    includeDeleted = false,
                    limit = 20u,
                    offset = 0u,
                )
            )
            assertEquals(1, filtered.size)
            assertEquals(target.item.id, filtered.first().id)
        }
    }

    @Test
    fun roundTripsFormatsKeymapAndThemeTokens() {
        val links = extractLinks("Check [[target-id]] and ![[diagram.png]]")
        assertEquals(2, links.size)
        assertEquals(FfiLinkType.REFERENCE, links[0].linkType)
        assertEquals(FfiLinkType.EMBED, links[1].linkType)

        validateJson("{\"ok\":true}")
        val formatted = formatJson("{\"ok\":true}", true)
        assertTrue(formatted.contains("\n"))

        FfiMarkdownDocument.parse("# Heading\nBody").use { doc ->
            assertFalse(doc.blocks().isEmpty())
        }

        FfiKeymapEngine(FfiKeymapMode.VIM).use { engine ->
            assertEquals(FfiVimMode.NORMAL, engine.vimMode())
            val out = engine.processKey(
                "i",
                FfiKeyModifiers(ctrl = false, alt = false, shift = false, meta = false),
            )
            assertTrue(out.consumed)
            assertEquals(FfiVimMode.INSERT, engine.vimMode())
        }

        assertTrue(listKeymapCommands().isNotEmpty())
        val presets = builtinThemePresets()
        assertTrue(presets.size >= 2)
        val dark = resolveTheme("dark")
        assertEquals(FfiThemeAppearance.DARK, dark.appearance)
        val colors = dark.toTypicaColors()
        assertTrue(colors.isDark)
        assertNotNull(colors.accent)
    }
}

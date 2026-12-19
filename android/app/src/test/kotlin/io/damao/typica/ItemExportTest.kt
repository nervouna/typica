package io.damao.typica

import io.damao.typica.data.ExportFormat
import io.damao.typica.data.ExportedItem
import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import io.damao.typica.editor.AndroidKeymapBridge
import io.damao.typica.editor.HardwareKeyInput
import io.damao.typica.state.TypicaWorkspaceState
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.typica_ffi.FfiConfigEntry
import uniffi.typica_ffi.FfiException
import uniffi.typica_ffi.FfiItemKind
import java.io.ByteArrayOutputStream
import java.util.concurrent.atomic.AtomicInteger

class ItemExportTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    private suspend fun awaitCondition(
        timeoutMs: Long = 5_000L,
        predicate: () -> Boolean,
    ) {
        val deadline = System.currentTimeMillis() + timeoutMs
        while (!predicate()) {
            if (System.currentTimeMillis() >= deadline) {
                fail("Timed out waiting for condition")
            }
            delay(15L)
        }
    }

    @Test
    fun repositoryAndStateExportFormatsAndGuards() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-export-formats").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                try {
                    state.exportSelectedItemNow(ExportFormat.MARKDOWN)
                    fail("Expected failure when no item is selected")
                } catch (_: IllegalStateException) {
                }

                val note = state.createNote(
                    title = "Export Spec",
                    content = "Hello **Typica** Android export.",
                    kind = FfiItemKind.MARKDOWN,
                    tagNames = listOf("docs", "export"),
                )
                requireNotNull(note)

                val repoMd = repo.exportItem(note.item.id, ExportFormat.MARKDOWN)
                assertEquals("Export-Spec.md", repoMd.filename)
                assertEquals("text/markdown", repoMd.mimeType)
                assertEquals(repoMd.textPreview, repoMd.bytes.toString(Charsets.UTF_8))
                assertTrue(repoMd.textPreview?.contains("Hello **Typica** Android export.") == true)

                val rawExport = state.exportSelectedItemNow(ExportFormat.RAW)
                assertEquals("Export-Spec.md", rawExport.filename)
                assertEquals("text/markdown", rawExport.mimeType)
                assertEquals("Hello **Typica** Android export.", rawExport.bytes.toString(Charsets.UTF_8))
                assertEquals("Hello **Typica** Android export.", rawExport.textPreview)

                val jsonExport = state.exportSelectedItemNow(ExportFormat.JSON)
                assertEquals("Export-Spec.json", jsonExport.filename)
                assertEquals("application/json", jsonExport.mimeType)
                val parsed = TypicaJsonCodec.parse(jsonExport.bytes.toString(Charsets.UTF_8)) as JsonValue.Object
                assertEquals(note.item.id, TypicaJsonCodec.asString(parsed.entries["id"]))
                assertEquals("Export Spec", TypicaJsonCodec.asString(parsed.entries["title"]))
                assertEquals(
                    "Hello **Typica** Android export.",
                    TypicaJsonCodec.asString(parsed.entries["content_inline"]),
                )

                val pngBytes = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A)
                val pngSha = repo.registerLocalBlob("image/png", pngBytes, pinned = true)
                val imageItem = repo.createItemWithBlob(
                    title = "Diagram",
                    content = null,
                    kind = FfiItemKind.IMAGE,
                    blobSha256 = pngSha,
                    mimeType = "image/png",
                )
                val rawImage = state.exportItemNow(imageItem.item.id, ExportFormat.RAW)
                assertEquals("Diagram.png", rawImage.filename)
                assertEquals("image/png", rawImage.mimeType)
                assertArrayEquals(pngBytes, rawImage.bytes)
                assertNull(rawImage.textPreview)

                val missingSha = repo.registerLocalBlob(
                    "application/pdf",
                    "uncached-pdf".toByteArray(Charsets.UTF_8),
                    pinned = true,
                )
                val missingBlobItem = repo.createItemWithBlob(
                    title = "Missing PDF",
                    content = null,
                    kind = FfiItemKind.FILE,
                    blobSha256 = missingSha,
                    mimeType = "application/pdf",
                )
                val blobsFolder = tempFolder.root.resolve("blobs-export-formats")
                blobsFolder.deleteRecursively()
                blobsFolder.mkdirs()

                try {
                    state.exportItemNow(missingBlobItem.item.id, ExportFormat.RAW)
                    fail("Expected FfiException.NotFound for missing local blob")
                } catch (_: FfiException.NotFound) {
                }

                state.setLocalPin("1234")
                state.lockApp()
                state.dispatchCommand("item.export")
                assertFalse(state.uiState.value.isExportSheetVisible)

                try {
                    state.exportItemNow(note.item.id, ExportFormat.MARKDOWN)
                    fail("Expected failure when workspace is locked")
                } catch (_: IllegalStateException) {
                }
            }
        }
    }

    @Test
    fun itemExportDispatchFlushesDirtyDraftAndHandlesSaveFailure() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-export-draft").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val note = state.createNote(title = "Initial Title", content = "Initial Body")
                requireNotNull(note)
                state.selectItem(note.item.id)

                state.updateEditorTitle("Edited Export Title")
                state.updateEditorContent(
                    content = "Edited Export Body",
                    selectionStart = 18,
                    selectionEnd = 18,
                )
                assertTrue(state.uiState.value.editorDraft.isDirty)
                assertFalse(state.uiState.value.isExportSheetVisible)

                state.dispatchCommand("item.export")
                assertTrue(state.uiState.value.isExportSheetVisible)
                assertFalse(state.uiState.value.editorDraft.isDirty)
                assertEquals("Edited Export Title", state.uiState.value.selectedItemDetail?.item?.title)
                assertEquals("Edited Export Body", state.uiState.value.selectedItemDetail?.item?.contentInline)

                awaitCondition {
                    !state.uiState.value.isPreparingExport && state.uiState.value.preparedExport != null
                }
                val prepared = state.uiState.value.preparedExport
                assertNotNull(prepared)
                assertEquals("Edited-Export-Title.md", prepared?.filename)
                assertTrue(prepared?.textPreview?.contains("Edited Export Body") == true)

                val out = ByteArrayOutputStream()
                val wrote = state.writePreparedExport(
                    destinationLabel = "Edited-Export-Title.md",
                    writeBytes = { bytes -> out.write(bytes) },
                )
                assertTrue(wrote)
                assertArrayEquals(prepared!!.bytes, out.toByteArray())
                assertNull(state.uiState.value.exportError)
                assertTrue(state.uiState.value.exportStatusMessage?.contains("Edited-Export-Title.md") == true)

                state.closeExportSheet()
                assertFalse(state.uiState.value.isExportSheetVisible)
                assertNull(state.uiState.value.preparedExport)

                val latestRev = requireNotNull(state.uiState.value.selectedItemDetail?.item?.revision)
                repo.patchItem(
                    id = note.item.id,
                    baseRevision = latestRev,
                    title = "External Conflict",
                )
                state.updateEditorTitle("Conflicting Draft Title")
                assertTrue(state.uiState.value.editorDraft.isDirty)

                state.dispatchCommand("item.export")
                assertFalse(state.uiState.value.isExportSheetVisible)
                assertTrue(state.uiState.value.editorDraft.isDirty)
                assertNotNull(state.uiState.value.lastError)
            }
        }
    }

    @Test
    fun e2eeVaultLockRejectsExportAndUnlockedExportSucceeds() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-export-vault").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                state.setupVault("vault-export-secret")
                val vaultFolder = state.createFolder("Private Vault", isVault = true)
                requireNotNull(vaultFolder)
                val secretNote = state.createNote(
                    title = "Secret Plan",
                    content = "Top secret roadmap",
                    folderId = vaultFolder.id,
                    encrypt = true,
                )
                requireNotNull(secretNote)
                state.selectItem(secretNote.item.id)

                assertTrue(state.lockVault())
                assertFalse(state.uiState.value.vaultUnlocked)

                try {
                    state.exportItemNow(secretNote.item.id, ExportFormat.MARKDOWN)
                    fail("Expected FfiException.VaultLocked while vault is locked")
                } catch (_: FfiException.VaultLocked) {
                }

                try {
                    state.exportSelectedItemNow(ExportFormat.RAW)
                    fail("Expected FfiException.VaultLocked for selected item while vault is locked")
                } catch (_: FfiException.VaultLocked) {
                }

                state.dispatchCommand("item.export")
                assertTrue(state.uiState.value.isExportSheetVisible)
                awaitCondition { !state.uiState.value.isPreparingExport }
                assertNull(state.uiState.value.preparedExport)
                assertTrue(state.uiState.value.exportVaultLockedError)
                assertNotNull(state.uiState.value.exportError)

                assertTrue(state.unlockVault("vault-export-secret"))
                assertTrue(state.uiState.value.vaultUnlocked)

                awaitCondition {
                    !state.uiState.value.isPreparingExport && state.uiState.value.preparedExport != null
                }
                assertFalse(state.uiState.value.exportVaultLockedError)
                assertNull(state.uiState.value.exportError)
                assertTrue(
                    state.uiState.value.preparedExport?.textPreview?.contains("Top secret roadmap") == true,
                )

                state.selectExportFormat(ExportFormat.RAW)
                awaitCondition {
                    !state.uiState.value.isPreparingExport && state.uiState.value.preparedExport != null
                }
                assertEquals("Top secret roadmap", state.uiState.value.preparedExport?.textPreview)

                state.selectExportFormat(ExportFormat.JSON)
                awaitCondition {
                    !state.uiState.value.isPreparingExport && state.uiState.value.preparedExport != null
                }
                val jsonParsed = TypicaJsonCodec.parse(
                    state.uiState.value.preparedExport!!.bytes.toString(Charsets.UTF_8),
                ) as JsonValue.Object
                assertEquals("Secret Plan", TypicaJsonCodec.asString(jsonParsed.entries["title"]))
                assertEquals("Top secret roadmap", TypicaJsonCodec.asString(jsonParsed.entries["content_inline"]))
            }
        }
    }

    @Test
    fun pendingRemoteKeymapOverridesBlockItemExportCommandUntilApproved() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-export-keymap").absolutePath
        val bridge = AndroidKeymapBridge()
        val remoteJson =
            "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+e\",\"command\":\"item.export\"}]}"
        try {
            TypicaRepository.openInMemory(blobsDir).use { repo ->
                TypicaWorkspaceState(
                    repository = repo,
                    remoteConfigFetchExecutor = { key ->
                        when (key) {
                            TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY -> FfiConfigEntry(
                                key = key,
                                valueJson = "\"default\"",
                                revision = 1uL,
                                updatedAt = 1_000L,
                            )
                            TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY -> FfiConfigEntry(
                                key = key,
                                valueJson = remoteJson,
                                revision = 4uL,
                                updatedAt = 4_000L,
                            )
                            else -> null
                        }
                    },
                ).use { state ->
                    state.bootstrapColdStart()
                    state.bindKeymapBridge(bridge)
                    state.configureSync("https://sync.example.test", "pat_export_block", "android-export-test")

                    val note = state.createNote(title = "Export Guarded", content = "Guard body")
                    requireNotNull(note)
                    state.selectItem(note.item.id)

                    state.fetchRemoteKeymapConfigNow()
                    assertEquals(
                        listOf("item.export"),
                        state.uiState.value.pendingRemoteKeymapOverrides?.sensitiveCommands,
                    )

                    val blockedShortcut = bridge.processKey(
                        HardwareKeyInput("e", ctrl = true, alt = true),
                        hasActiveComposition = false,
                    )
                    assertFalse(blockedShortcut.commands.contains("item.export"))

                    state.dispatchCommand("item.export")
                    assertFalse(state.uiState.value.isExportSheetVisible)
                    assertTrue(state.uiState.value.lastError?.contains("item.export") == true)

                    assertNotNull(state.approvePendingRemoteKeymapOverrides())
                    assertNull(state.uiState.value.pendingRemoteKeymapOverrides)

                    val approvedShortcut = bridge.processKey(
                        HardwareKeyInput("e", ctrl = true, alt = true),
                        hasActiveComposition = false,
                    )
                    assertTrue(approvedShortcut.consumed)
                    assertEquals(listOf("item.export"), approvedShortcut.commands)

                    state.dispatchCommand("item.export")
                    assertTrue(state.uiState.value.isExportSheetVisible)
                }
            }
        } finally {
            bridge.close()
        }
    }

    @Test
    fun exportPreparationRunsOffMainThreadAndDiscardsStaleFormatResults() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-export-async").absolutePath
        val mdGate = CompletableDeferred<ExportedItem>()
        val mdStarted = CompletableDeferred<Unit>()
        val calls = AtomicInteger(0)
        val callerThreadName = Thread.currentThread().name
        var mdThreadName: String? = null

        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(
                repository = repo,
                ioDispatcher = Dispatchers.IO,
                exportItemExecutor = { _, format ->
                    calls.incrementAndGet()
                    when (format) {
                        ExportFormat.MARKDOWN -> {
                            mdThreadName = Thread.currentThread().name
                            mdStarted.complete(Unit)
                            mdGate.await()
                        }
                        ExportFormat.JSON -> {
                            ExportedItem(
                                filename = "Async.json",
                                mimeType = "application/json",
                                bytes = "{\"ok\":true}".toByteArray(Charsets.UTF_8),
                                textPreview = "{\"ok\":true}",
                            )
                        }
                        ExportFormat.RAW -> {
                            ExportedItem(
                                filename = "Async.md",
                                mimeType = "text/markdown",
                                bytes = "raw".toByteArray(Charsets.UTF_8),
                                textPreview = "raw",
                            )
                        }
                    }
                },
            ).use { state ->
                state.bootstrapColdStart()
                val note = state.createNote(title = "Async", content = "Body")
                requireNotNull(note)
                state.selectItem(note.item.id)

                state.dispatchCommand("item.export")
                mdStarted.await()
                assertTrue(state.uiState.value.isPreparingExport)
                assertTrue(mdThreadName != null && mdThreadName != callerThreadName)

                state.selectExportFormat(ExportFormat.JSON)
                awaitCondition {
                    !state.uiState.value.isPreparingExport && state.uiState.value.preparedExport != null
                }

                mdGate.complete(
                    ExportedItem(
                        filename = "Stale.md",
                        mimeType = "text/markdown",
                        bytes = "stale".toByteArray(Charsets.UTF_8),
                        textPreview = "stale",
                    ),
                )
                delay(50L)

                assertEquals(ExportFormat.JSON, state.uiState.value.exportFormat)
                assertEquals("Async.json", state.uiState.value.preparedExport?.filename)
                assertEquals(2, calls.get())
            }
        }
    }
}

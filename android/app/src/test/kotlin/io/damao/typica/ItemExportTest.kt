package io.damao.typica

import io.damao.typica.auth.TypicaBiometricEvaluating
import io.damao.typica.data.ExportFormat
import io.damao.typica.data.ExportedItem
import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import io.damao.typica.editor.AndroidKeymapBridge
import io.damao.typica.editor.HardwareKeyInput
import io.damao.typica.state.PendingExportRequest
import io.damao.typica.state.TypicaWorkspaceState
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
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
import java.io.File
import java.util.concurrent.atomic.AtomicBoolean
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

    @Test
    fun pendingExportRequestRestoresNonDefaultFormatAcrossProcessRecreation() = runBlocking {
        val root = tempFolder.newFolder("process-recreation-export")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        var exportedItemId: String
        var otherItemId: String
        var savedPendingRequest: PendingExportRequest

        TypicaRepository.open(dbPath, blobsDir).use { repo1 ->
            TypicaWorkspaceState(repo1).use { state1 ->
                state1.bootstrapColdStart()

                val noteA = state1.createNote(
                    title = "Spec One",
                    content = "Body for JSON export",
                    kind = FfiItemKind.MARKDOWN,
                )
                requireNotNull(noteA)
                exportedItemId = noteA.item.id

                val noteB = state1.createNote(
                    title = "Other Note",
                    content = "Unrelated note",
                    kind = FfiItemKind.MARKDOWN,
                )
                requireNotNull(noteB)
                otherItemId = noteB.item.id

                state1.selectItem(exportedItemId)
                state1.dispatchCommand("item.export")
                state1.selectExportFormat(ExportFormat.JSON)
                awaitCondition {
                    !state1.uiState.value.isPreparingExport && state1.uiState.value.preparedExport != null
                }
                savedPendingRequest = PendingExportRequest(
                    itemId = exportedItemId,
                    format = state1.uiState.value.exportFormat,
                )
                state1.setPendingExportRequest(savedPendingRequest)
                assertEquals(ExportFormat.JSON, state1.uiState.value.pendingExportRequest?.format)

                repo1.setLastOpenItemId(otherItemId)
            }
        }

        TypicaRepository.open(dbPath, blobsDir).use { repo2 ->
            TypicaWorkspaceState(repo2).use { state2 ->
                state2.bootstrapColdStart()

                assertEquals(ExportFormat.MARKDOWN, state2.uiState.value.exportFormat)
                assertFalse(state2.uiState.value.isExportSheetVisible)
                assertNull(state2.uiState.value.preparedExport)
                assertEquals(otherItemId, state2.uiState.value.selectedItemId)

                val out = ByteArrayOutputStream()
                val restoredWithUri = savedPendingRequest.copy(
                    destinationUri = "content://saf/export/42",
                    destinationLabel = "Spec-One.json",
                )
                val wrote = state2.writePendingExport(restoredWithUri) { bytes ->
                    out.write(bytes)
                }
                assertTrue(wrote)
                assertEquals(exportedItemId, state2.uiState.value.selectedItemId)
                assertEquals(ExportFormat.JSON, state2.uiState.value.exportFormat)
                assertTrue(state2.uiState.value.isExportSheetVisible)
                assertEquals("Spec-One.json", state2.uiState.value.preparedExport?.filename)
                assertTrue(state2.uiState.value.exportStatusMessage?.contains("Spec-One.json") == true)
                assertNull(state2.uiState.value.exportError)
                assertNull(state2.currentPendingExportRequest())
                assertNull(state2.uiState.value.pendingExportRequest)

                val parsed = TypicaJsonCodec.parse(out.toByteArray().toString(Charsets.UTF_8)) as JsonValue.Object
                assertEquals(exportedItemId, TypicaJsonCodec.asString(parsed.entries["id"]))
                assertEquals("Spec One", TypicaJsonCodec.asString(parsed.entries["title"]))
                assertEquals("Body for JSON export", TypicaJsonCodec.asString(parsed.entries["content_inline"]))
            }
        }
    }

    @Test
    fun pendingExportRetainsSafDestinationAcrossPinAndBiometricUnlockAndResumes() = runBlocking {
        val root = tempFolder.newFolder("locked-export-resume")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        var noteId: String
        TypicaRepository.open(dbPath, blobsDir).use { repo1 ->
            TypicaWorkspaceState(repo1).use { state1 ->
                state1.bootstrapColdStart()
                state1.setLocalPin("246810")

                val note = state1.createNote(
                    title = "Locked Raw Note",
                    content = "Plain raw content without frontmatter",
                    kind = FfiItemKind.MARKDOWN,
                )
                requireNotNull(note)
                noteId = note.item.id
            }
        }

        TypicaRepository.open(dbPath, blobsDir).use { repo2 ->
            TypicaWorkspaceState(repo2).use { state2 ->
                state2.bootstrapColdStart()
                assertTrue(state2.uiState.value.isAppLocked)
                assertEquals(ExportFormat.MARKDOWN, state2.uiState.value.exportFormat)

                val lockedWriteBuffer = ByteArrayOutputStream()
                val safDeliveredWhileLocked = PendingExportRequest(
                    itemId = noteId,
                    format = ExportFormat.RAW,
                    destinationUri = "content://saf/export/77",
                    destinationLabel = "locked-raw.md",
                )
                val wroteWhileLocked = state2.writePendingExport(safDeliveredWhileLocked) { bytes ->
                    lockedWriteBuffer.write(bytes)
                }
                assertFalse(wroteWhileLocked)
                assertEquals(0, lockedWriteBuffer.size())
                assertNull(state2.uiState.value.pendingExportRequest)
                assertEquals(safDeliveredWhileLocked, state2.currentPendingExportRequest())

                assertTrue(state2.unlockAppWithPin("246810"))
                assertFalse(state2.uiState.value.isAppLocked)
                assertEquals(ExportFormat.RAW, state2.uiState.value.exportFormat)
                assertEquals(safDeliveredWhileLocked, state2.uiState.value.pendingExportRequest)

                val resumedOut = ByteArrayOutputStream()
                val resumed = state2.resumePendingExport { bytes ->
                    resumedOut.write(bytes)
                }
                assertTrue(resumed)
                assertEquals(
                    "Plain raw content without frontmatter",
                    resumedOut.toByteArray().toString(Charsets.UTF_8),
                )
                assertTrue(state2.uiState.value.isExportSheetVisible)
                assertEquals(ExportFormat.RAW, state2.uiState.value.exportFormat)
                assertTrue(state2.uiState.value.exportStatusMessage?.contains("locked-raw.md") == true)
                assertNull(state2.currentPendingExportRequest())
                assertNull(state2.uiState.value.pendingExportRequest)

                val preLockRequest = PendingExportRequest(
                    itemId = noteId,
                    format = ExportFormat.JSON,
                )
                state2.setPendingExportRequest(preLockRequest)
                state2.lockApp()
                assertTrue(state2.uiState.value.isAppLocked)
                assertNull(state2.uiState.value.pendingExportRequest)
                assertEquals(preLockRequest, state2.currentPendingExportRequest())

                assertTrue(
                    state2.retainPendingExportDestination(
                        destinationUri = "content://saf/export/88",
                        destinationLabel = "bio-export.json",
                    ),
                )
                val blockedBioBuffer = ByteArrayOutputStream()
                assertFalse(state2.resumePendingExport { bytes -> blockedBioBuffer.write(bytes) })
                assertEquals(0, blockedBioBuffer.size())

                val bioEvaluator = object : TypicaBiometricEvaluating {
                    override fun canEvaluateBiometrics(): Boolean = true
                    override suspend fun evaluateBiometrics(title: String, subtitle: String): Boolean = true
                }
                assertTrue(state2.unlockAppWithBiometrics(bioEvaluator))
                assertFalse(state2.uiState.value.isAppLocked)
                assertEquals("content://saf/export/88", state2.uiState.value.pendingExportRequest?.destinationUri)

                val bioOut = ByteArrayOutputStream()
                assertTrue(state2.resumePendingExport { bytes -> bioOut.write(bytes) })
                val bioJson = TypicaJsonCodec.parse(bioOut.toByteArray().toString(Charsets.UTF_8)) as JsonValue.Object
                assertEquals(noteId, TypicaJsonCodec.asString(bioJson.entries["id"]))
                assertEquals(ExportFormat.JSON, state2.uiState.value.exportFormat)
                assertTrue(state2.uiState.value.exportStatusMessage?.contains("bio-export.json") == true)
                assertNull(state2.currentPendingExportRequest())
            }
        }
    }

    @Test
    fun pendingExportAcrossProcessRecreationSurfacesVaultLockedErrorInRestoredFormat() = runBlocking {
        val root = tempFolder.newFolder("vault-recreation-export")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        var secretNoteId: String
        TypicaRepository.open(dbPath, blobsDir).use { repo1 ->
            TypicaWorkspaceState(repo1).use { state1 ->
                state1.bootstrapColdStart()
                state1.setupVault("vault-export-recreate")
                val vaultFolder = state1.createFolder("Vault", isVault = true)
                requireNotNull(vaultFolder)
                val secretNote = state1.createNote(
                    title = "Encrypted Spec",
                    content = "Secret body",
                    folderId = vaultFolder.id,
                    encrypt = true,
                )
                requireNotNull(secretNote)
                secretNoteId = secretNote.item.id
            }
        }

        TypicaRepository.open(dbPath, blobsDir).use { repo2 ->
            TypicaWorkspaceState(repo2).use { state2 ->
                state2.bootstrapColdStart()
                assertFalse(state2.uiState.value.vaultUnlocked)

                val out = ByteArrayOutputStream()
                val wrote = state2.writePendingExport(
                    PendingExportRequest(
                        itemId = secretNoteId,
                        format = ExportFormat.JSON,
                        destinationUri = "content://saf/export/99",
                        destinationLabel = "secret.json",
                    ),
                ) { bytes ->
                    out.write(bytes)
                }

                assertFalse(wrote)
                assertEquals(0, out.size())
                assertEquals(secretNoteId, state2.uiState.value.selectedItemId)
                assertTrue(state2.uiState.value.isExportSheetVisible)
                assertEquals(ExportFormat.JSON, state2.uiState.value.exportFormat)
                assertTrue(state2.uiState.value.exportVaultLockedError)
                assertNotNull(state2.uiState.value.exportError)
                assertNull(state2.currentPendingExportRequest())
            }
        }
    }

    @Test
    fun switchingItemsWhileWritePendingExportSuspendedDoesNotLeakExportStateToNewItem() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-export-switch-in-flight").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val noteA = state.createNote(
                    title = "First Note",
                    content = "Body for first note",
                    kind = FfiItemKind.MARKDOWN,
                )
                requireNotNull(noteA)
                val noteB = state.createNote(
                    title = "Second Note",
                    content = "Body for second note",
                    kind = FfiItemKind.MARKDOWN,
                )
                requireNotNull(noteB)

                state.selectItem(noteA.item.id)
                state.dispatchCommand("item.export")
                state.selectExportFormat(ExportFormat.JSON)
                awaitCondition {
                    !state.uiState.value.isPreparingExport && state.uiState.value.preparedExport != null
                }

                val writeStarted = CompletableDeferred<ByteArray>()
                val writeGate = CompletableDeferred<Unit>()
                val requestA = PendingExportRequest(
                    itemId = noteA.item.id,
                    format = ExportFormat.JSON,
                    destinationUri = "content://saf/export/slow-a",
                    destinationLabel = "First-Note.json",
                )
                state.setPendingExportRequest(requestA)
                val writeDeferred = async {
                    state.writePendingExport(requestA) { bytes ->
                        writeStarted.complete(bytes)
                        writeGate.await()
                    }
                }

                val writtenBytes = writeStarted.await()
                assertTrue(state.uiState.value.isWritingExport)

                state.closeExportSheet()
                state.selectItem(noteB.item.id)
                assertEquals(noteB.item.id, state.uiState.value.selectedItemId)
                assertFalse(state.uiState.value.isExportSheetVisible)
                assertNull(state.uiState.value.preparedExport)

                writeGate.complete(Unit)
                assertTrue(writeDeferred.await())

                assertEquals(noteB.item.id, state.uiState.value.selectedItemId)
                assertFalse(state.uiState.value.isExportSheetVisible)
                assertFalse(state.uiState.value.isWritingExport)
                assertNull(state.uiState.value.preparedExport)
                assertNull(state.uiState.value.exportStatusMessage)
                assertNull(state.uiState.value.exportError)
                assertNull(state.currentPendingExportRequest())
                assertNull(state.uiState.value.pendingExportRequest)
                val parsedA = TypicaJsonCodec.parse(writtenBytes.toString(Charsets.UTF_8)) as JsonValue.Object
                assertEquals(noteA.item.id, TypicaJsonCodec.asString(parsedA.entries["id"]))

                state.dispatchCommand("item.export")
                awaitCondition {
                    !state.uiState.value.isPreparingExport && state.uiState.value.preparedExport != null
                }
                assertEquals(ExportFormat.JSON, state.uiState.value.exportFormat)
                val preparedB = requireNotNull(state.uiState.value.preparedExport)
                assertEquals("Second-Note.json", preparedB.filename)
                val parsedB = TypicaJsonCodec.parse(preparedB.bytes.toString(Charsets.UTF_8)) as JsonValue.Object
                assertEquals(noteB.item.id, TypicaJsonCodec.asString(parsedB.entries["id"]))
                state.closeExportSheet()

                val failStarted = CompletableDeferred<Unit>()
                val failGate = CompletableDeferred<Unit>()
                val requestB = PendingExportRequest(
                    itemId = noteB.item.id,
                    format = ExportFormat.RAW,
                    destinationUri = "content://saf/export/slow-b",
                    destinationLabel = "Second-Note.md",
                )
                val failDeferred = async {
                    state.writePendingExport(requestB) {
                        failStarted.complete(Unit)
                        failGate.await()
                        throw IllegalStateException("Slow SAF write failed")
                    }
                }
                failStarted.await()
                state.selectItem(noteA.item.id)
                failGate.complete(Unit)
                assertFalse(failDeferred.await())
                assertEquals(noteA.item.id, state.uiState.value.selectedItemId)
                assertFalse(state.uiState.value.isExportSheetVisible)
                assertNull(state.uiState.value.preparedExport)
                assertNull(state.uiState.value.exportError)
                assertNull(state.uiState.value.exportStatusMessage)
            }
        }
    }

    @Test
    fun appLockMidFlightDuringWritePendingExportPreservesRequestAndResumesAfterUnlock() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-export-lock-midflight").absolutePath
        val exportStarted = CompletableDeferred<Unit>()
        val exportGate = CompletableDeferred<Unit>()
        val blockNoteBFirstExport = AtomicBoolean(true)
        var targetNoteBId: String? = null

        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(
                repository = repo,
                ioDispatcher = Dispatchers.IO,
                exportItemExecutor = { itemId, format ->
                    if (itemId == targetNoteBId && blockNoteBFirstExport.compareAndSet(true, false)) {
                        exportStarted.complete(Unit)
                        exportGate.await()
                    }
                    repo.exportItem(itemId, format)
                },
            ).use { state ->
                state.bootstrapColdStart()
                state.setLocalPin("135790")

                val noteA = state.createNote(
                    title = "Midflight Write",
                    content = "Body for midflight writeBytes lock",
                    kind = FfiItemKind.MARKDOWN,
                )
                requireNotNull(noteA)
                val noteB = state.createNote(
                    title = "Midflight ExportNow",
                    content = "Body for midflight exportItemNow lock",
                    kind = FfiItemKind.MARKDOWN,
                )
                requireNotNull(noteB)
                targetNoteBId = noteB.item.id

                state.selectItem(noteA.item.id)
                val writeStarted = CompletableDeferred<Unit>()
                val writeGate = CompletableDeferred<Unit>()
                val blockedWriteOut = ByteArrayOutputStream()
                val requestA = PendingExportRequest(
                    itemId = noteA.item.id,
                    format = ExportFormat.JSON,
                    destinationUri = "content://saf/export/midflight-write",
                    destinationLabel = "midflight-write.json",
                )
                val writeDuringWriteBytes = async {
                    state.writePendingExport(requestA) { bytes ->
                        writeStarted.complete(Unit)
                        writeGate.await()
                        blockedWriteOut.write(bytes)
                    }
                }
                writeStarted.await()

                state.lockApp()
                assertTrue(state.uiState.value.isAppLocked)
                assertNull(state.uiState.value.pendingExportRequest)
                assertEquals(requestA, state.currentPendingExportRequest())

                writeGate.complete(Unit)
                assertFalse(writeDuringWriteBytes.await())
                assertEquals(requestA, state.currentPendingExportRequest())

                assertTrue(state.unlockAppWithPin("135790"))
                assertFalse(state.uiState.value.isAppLocked)
                assertEquals(ExportFormat.JSON, state.uiState.value.exportFormat)
                assertEquals(requestA, state.uiState.value.pendingExportRequest)

                val resumedAOut = ByteArrayOutputStream()
                assertTrue(state.resumePendingExport { bytes -> resumedAOut.write(bytes) })
                val parsedA = TypicaJsonCodec.parse(resumedAOut.toByteArray().toString(Charsets.UTF_8)) as JsonValue.Object
                assertEquals(noteA.item.id, TypicaJsonCodec.asString(parsedA.entries["id"]))
                assertTrue(state.uiState.value.isExportSheetVisible)
                assertEquals(ExportFormat.JSON, state.uiState.value.exportFormat)
                assertTrue(state.uiState.value.exportStatusMessage?.contains("midflight-write.json") == true)
                assertNull(state.currentPendingExportRequest())
                assertNull(state.uiState.value.pendingExportRequest)
                state.closeExportSheet()

                state.selectItem(noteB.item.id)
                val outDuringExportNow = ByteArrayOutputStream()
                val requestB = PendingExportRequest(
                    itemId = noteB.item.id,
                    format = ExportFormat.RAW,
                    destinationUri = "content://saf/export/midflight-export",
                    destinationLabel = "midflight-export.md",
                )
                val writeDuringExportNow = async {
                    state.writePendingExport(requestB) { bytes ->
                        outDuringExportNow.write(bytes)
                    }
                }
                exportStarted.await()

                state.lockApp()
                assertTrue(state.uiState.value.isAppLocked)
                assertEquals(requestB, state.currentPendingExportRequest())

                exportGate.complete(Unit)
                assertFalse(writeDuringExportNow.await())
                assertEquals(0, outDuringExportNow.size())
                assertEquals(requestB, state.currentPendingExportRequest())

                assertTrue(state.unlockAppWithPin("135790"))
                assertFalse(state.uiState.value.isAppLocked)
                assertEquals(ExportFormat.RAW, state.uiState.value.exportFormat)
                assertEquals(requestB, state.uiState.value.pendingExportRequest)

                val resumedBOut = ByteArrayOutputStream()
                assertTrue(state.resumePendingExport { bytes -> resumedBOut.write(bytes) })
                assertEquals(
                    "Body for midflight exportItemNow lock",
                    resumedBOut.toByteArray().toString(Charsets.UTF_8),
                )
                assertTrue(state.uiState.value.isExportSheetVisible)
                assertEquals(ExportFormat.RAW, state.uiState.value.exportFormat)
                assertTrue(state.uiState.value.exportStatusMessage?.contains("midflight-export.md") == true)
                assertNull(state.currentPendingExportRequest())
                assertNull(state.uiState.value.pendingExportRequest)
            }
        }
    }

    @Test
    fun exportFormatSwitchAndCancellationDuringSlowSafWriteClearIsWritingExport() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-export-format-switch-write").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val note = state.createNote(
                    title = "Format Switch Write",
                    content = "Body for format switch during write",
                    kind = FfiItemKind.MARKDOWN,
                )
                requireNotNull(note)
                state.selectItem(note.item.id)

                state.dispatchCommand("item.export")
                state.selectExportFormat(ExportFormat.JSON)
                awaitCondition {
                    !state.uiState.value.isPreparingExport && state.uiState.value.preparedExport != null
                }

                val writeStarted = CompletableDeferred<Unit>()
                val writeGate = CompletableDeferred<Unit>()
                val jsonRequest = PendingExportRequest(
                    itemId = note.item.id,
                    format = ExportFormat.JSON,
                    destinationUri = "content://saf/export/switch-1",
                    destinationLabel = "Format-Switch.json",
                )
                val writeDeferred = async {
                    state.writePendingExport(jsonRequest) {
                        writeStarted.complete(Unit)
                        writeGate.await()
                    }
                }
                writeStarted.await()
                assertTrue(state.uiState.value.isWritingExport)

                state.selectExportFormat(ExportFormat.RAW)
                assertEquals(ExportFormat.RAW, state.uiState.value.exportFormat)
                awaitCondition {
                    !state.uiState.value.isPreparingExport && state.uiState.value.preparedExport != null
                }

                writeGate.complete(Unit)
                assertTrue(writeDeferred.await())
                assertFalse(state.uiState.value.isWritingExport)
                assertEquals(ExportFormat.RAW, state.uiState.value.exportFormat)
                assertEquals("Format-Switch-Write.md", state.uiState.value.preparedExport?.filename)

                val cancelStarted = CompletableDeferred<Unit>()
                val cancelGate = CompletableDeferred<Unit>()
                val rawRequest = PendingExportRequest(
                    itemId = note.item.id,
                    format = ExportFormat.RAW,
                    destinationUri = "content://saf/export/cancel-1",
                    destinationLabel = "Format-Switch.md",
                )
                val cancelledWrite = async {
                    try {
                        state.writePendingExport(rawRequest) {
                            cancelStarted.complete(Unit)
                            cancelGate.await()
                            throw CancellationException("SAF write cancelled")
                        }
                        false
                    } catch (_: CancellationException) {
                        true
                    }
                }
                cancelStarted.await()
                assertTrue(state.uiState.value.isWritingExport)

                state.selectExportFormat(ExportFormat.MARKDOWN)
                cancelGate.complete(Unit)
                assertTrue(cancelledWrite.await())
                assertFalse(state.uiState.value.isWritingExport)
                assertEquals(ExportFormat.MARKDOWN, state.uiState.value.exportFormat)
            }
        }
    }

    @Test
    fun duplicateOrResumedSafExportWriteDeduplicatesToSingleStream() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-export-dedup").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val note = state.createNote(
                    title = "Rotation Dedup",
                    content = "Dedup body content",
                    kind = FfiItemKind.MARKDOWN,
                )
                requireNotNull(note)
                state.selectItem(note.item.id)

                val request = PendingExportRequest(
                    itemId = note.item.id,
                    format = ExportFormat.JSON,
                    destinationUri = "content://saf/export/dedup-uri",
                    destinationLabel = "Dedup.json",
                )
                state.setPendingExportRequest(request)

                val streamCount = AtomicInteger(0)
                val writeStarted = CompletableDeferred<Unit>()
                val writeGate = CompletableDeferred<Unit>()
                val output = ByteArrayOutputStream()

                val firstCaller = async {
                    state.resumePendingExport { bytes ->
                        streamCount.incrementAndGet()
                        writeStarted.complete(Unit)
                        writeGate.await()
                        output.write(bytes)
                    }
                }
                writeStarted.await()
                assertTrue(state.uiState.value.isWritingExport)

                firstCaller.cancel()

                val resumedCaller = async {
                    state.resumePendingExport { bytes ->
                        streamCount.incrementAndGet()
                        output.write(bytes)
                    }
                }
                val duplicateWriteCaller = async {
                    state.writePendingExport(request) { bytes ->
                        streamCount.incrementAndGet()
                        output.write(bytes)
                    }
                }

                delay(50L)
                assertEquals(1, streamCount.get())

                writeGate.complete(Unit)
                assertTrue(resumedCaller.await())
                assertTrue(duplicateWriteCaller.await())
                assertEquals(1, streamCount.get())
                assertFalse(state.uiState.value.isWritingExport)
                assertNull(state.currentPendingExportRequest())
                assertNull(state.uiState.value.pendingExportRequest)
                assertTrue(state.uiState.value.exportStatusMessage?.contains("Dedup.json") == true)
                assertTrue(state.consumeCompletedExportRequestIfMatches(request))
                assertFalse(state.consumeCompletedExportRequestIfMatches(request))

                val parsed = TypicaJsonCodec.parse(output.toByteArray().toString(Charsets.UTF_8)) as JsonValue.Object
                assertEquals(note.item.id, TypicaJsonCodec.asString(parsed.entries["id"]))
            }
        }
    }

    @Test
    fun cancellingCallerWaitingOnConflictingUriExportPropagatesCancellation() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-export-conflict-cancel").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                val noteA = state.createNote(
                    title = "Conflict First",
                    content = "First note body",
                    kind = FfiItemKind.MARKDOWN,
                )
                val noteB = state.createNote(
                    title = "Conflict Second",
                    content = "Second note body",
                    kind = FfiItemKind.MARKDOWN,
                )
                requireNotNull(noteA)
                requireNotNull(noteB)

                val sharedUri = "content://saf/export/shared-conflict-uri"
                val requestA = PendingExportRequest(
                    itemId = noteA.item.id,
                    format = ExportFormat.RAW,
                    destinationUri = sharedUri,
                    destinationLabel = "First.md",
                )
                val requestB = PendingExportRequest(
                    itemId = noteB.item.id,
                    format = ExportFormat.RAW,
                    destinationUri = sharedUri,
                    destinationLabel = "Second.md",
                )

                val writeAStarted = CompletableDeferred<Unit>()
                val writeAGate = CompletableDeferred<Unit>()
                val outA = ByteArrayOutputStream()
                val exportA = async {
                    state.writePendingExport(requestA) { bytes ->
                        writeAStarted.complete(Unit)
                        writeAGate.await()
                        outA.write(bytes)
                    }
                }
                writeAStarted.await()

                val callerBStarted = CompletableDeferred<Unit>()
                val callerBCaughtCancellation = AtomicBoolean(false)
                val callerBWriteCount = AtomicInteger(0)
                val callerB = launch(Dispatchers.Default) {
                    try {
                        callerBStarted.complete(Unit)
                        state.writePendingExport(requestB) {
                            callerBWriteCount.incrementAndGet()
                        }
                    } catch (err: CancellationException) {
                        callerBCaughtCancellation.set(true)
                        throw err
                    }
                }
                callerBStarted.await()
                delay(50L)

                callerB.cancel()
                withTimeout(1_000L) {
                    callerB.join()
                }
                assertTrue(callerB.isCancelled)
                assertTrue(callerBCaughtCancellation.get())
                assertEquals(0, callerBWriteCount.get())

                writeAGate.complete(Unit)
                assertTrue(exportA.await())
                assertEquals("First note body", outA.toByteArray().toString(Charsets.UTF_8))

                val sharedUri2 = "content://saf/export/shared-conflict-uri-2"
                val failingAStarted = CompletableDeferred<Unit>()
                val failingAGate = CompletableDeferred<Unit>()
                val failingA = async {
                    try {
                        state.writePendingExport(requestA.copy(destinationUri = sharedUri2)) {
                            failingAStarted.complete(Unit)
                            failingAGate.await()
                            throw CancellationException("Primary write cancelled")
                        }
                        false
                    } catch (_: CancellationException) {
                        true
                    }
                }
                failingAStarted.await()

                val outC = ByteArrayOutputStream()
                val waiterCStarted = CompletableDeferred<Unit>()
                val waiterC = async(Dispatchers.Default) {
                    waiterCStarted.complete(Unit)
                    state.writePendingExport(requestB.copy(destinationUri = sharedUri2)) { bytes ->
                        outC.write(bytes)
                    }
                }
                waiterCStarted.await()
                delay(50L)

                failingAGate.complete(Unit)
                assertTrue(failingA.await())
                assertTrue(withTimeout(1_000L) { waiterC.await() })
                assertEquals("Second note body", outC.toByteArray().toString(Charsets.UTF_8))
            }
        }
    }
}

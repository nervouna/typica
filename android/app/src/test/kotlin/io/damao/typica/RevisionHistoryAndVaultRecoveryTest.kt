package io.damao.typica

import io.damao.typica.auth.AuthFlowException
import io.damao.typica.auth.AuthHttpTransport
import io.damao.typica.auth.InMemoryAuthMetadataStore
import io.damao.typica.auth.InMemorySecretStore
import io.damao.typica.auth.InMemoryVaultBiometricProtector
import io.damao.typica.auth.PasskeyAuthorizer
import io.damao.typica.auth.TypicaAuthApiClient
import io.damao.typica.auth.TypicaAuthStore
import io.damao.typica.auth.TypicaBiometricEvaluating
import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import io.damao.typica.share.HttpTransportResponse
import io.damao.typica.state.TypicaWorkspaceState
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.typica_ffi.FfiEncryptionMode
import uniffi.typica_ffi.FfiException
import uniffi.typica_ffi.FfiItemRevision
import java.io.ByteArrayOutputStream
import java.io.File
import java.net.InetAddress
import java.net.ServerSocket
import java.util.concurrent.atomic.AtomicInteger

private class RecoveryTestBiometrics(
    var available: Boolean = true,
    var result: Boolean = true,
) : TypicaBiometricEvaluating {
    override fun canEvaluateBiometrics(): Boolean = available

    override suspend fun evaluateBiometrics(title: String, subtitle: String): Boolean = result
}

private class RecoveryTestPasskeyAuthorizer : PasskeyAuthorizer {
    override suspend fun createPasskey(requestJson: String): String {
        throw AuthFlowException.PasskeyCancelled()
    }

    override suspend fun getPasskey(requestJson: String): String {
        throw AuthFlowException.PasskeyCancelled()
    }
}

private class NoopAuthHttpTransport : AuthHttpTransport {
    override suspend fun send(
        method: String,
        url: String,
        headers: Map<String, String>,
        body: ByteArray?,
    ): HttpTransportResponse = HttpTransportResponse(404, "{}".toByteArray())
}

@OptIn(ExperimentalCoroutinesApi::class)
class RevisionHistoryAndVaultRecoveryTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun revisionLoadingTracksSelectionMutationsAndRejectsStaleResponses() = runTest {
        val blobsDir = tempFolder.newFolder("blobs-revisions-stale").absolutePath
        val dispatcher = StandardTestDispatcher(testScheduler)
        val firstStarted = CompletableDeferred<Unit>()
        val firstGate = CompletableDeferred<Unit>()

        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val noteA = repo.createItem(title = "Item A v1", content = "A1")
            repo.patchItem(id = noteA.item.id, baseRevision = 1uL, title = "Item A v2", contentInline = "A2")
            val noteB = repo.createItem(title = "Item B v1", content = "B1")

            TypicaWorkspaceState(
                repository = repo,
                ioDispatcher = dispatcher,
                revisionsLoader = { itemId ->
                    if (itemId == noteA.item.id) {
                        firstStarted.complete(Unit)
                        firstGate.await()
                    }
                    repo.listItemRevisions(itemId)
                },
            ).use { state ->
                state.bootstrapColdStart()
                dispatcher.scheduler.advanceUntilIdle()

                state.selectItem(noteA.item.id)
                dispatcher.scheduler.runCurrent()
                firstStarted.await()
                assertTrue(state.uiState.value.isLoadingRevisions)

                state.selectItem(noteB.item.id)
                dispatcher.scheduler.advanceUntilIdle()

                assertEquals(noteB.item.id, state.uiState.value.selectedItemId)
                assertEquals(1, state.uiState.value.selectedRevisions.size)
                assertEquals("Item B v1", state.uiState.value.selectedRevisions.first().title)
                assertFalse(state.uiState.value.isLoadingRevisions)

                firstGate.complete(Unit)
                dispatcher.scheduler.advanceUntilIdle()

                assertEquals(noteB.item.id, state.uiState.value.selectedItemId)
                assertEquals(1, state.uiState.value.selectedRevisions.size)
                assertEquals(noteB.item.id, state.uiState.value.selectedRevisions.first().itemId)

                state.updateEditorTitle("Item B v2")
                state.updateEditorContent("B2", 2, 2)
                assertTrue(state.saveCurrentDraft())
                dispatcher.scheduler.advanceUntilIdle()

                assertEquals(2, state.uiState.value.selectedRevisions.size)
                assertEquals(2uL, state.uiState.value.selectedRevisions.first().revision)
                assertEquals("Item B v2", state.uiState.value.selectedRevisions.first().title)
            }
        }
    }

    @Test
    fun restoreRevisionPreservesDirtyDraftSafetyAndEnforcesVaultUnlock() = runTest {
        val root = tempFolder.newFolder("blobs-restore-safety")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath
        val dispatcher = StandardTestDispatcher(testScheduler)

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            TypicaWorkspaceState(repo, ioDispatcher = dispatcher).use { state ->
                state.bootstrapColdStart()
                state.setupVault("vault-pass-1234")

                val pub = state.createNote(title = "Public v1", content = "First public body")
                requireNotNull(pub)
                dispatcher.scheduler.advanceUntilIdle()

                state.updateEditorTitle("Public v2")
                state.updateEditorContent("Second public body", 0, 0)
                assertTrue(state.saveCurrentDraft())
                dispatcher.scheduler.advanceUntilIdle()
                assertEquals(2, state.uiState.value.selectedRevisions.size)

                repo.patchItem(
                    id = pub.item.id,
                    baseRevision = state.uiState.value.editorDraft.baseRevision!!,
                    title = "External Conflict",
                )
                state.updateEditorTitle("Unsaved Dirty Title")
                state.updateEditorContent("Unsaved Dirty Body", 4, 8)
                assertTrue(state.uiState.value.editorDraft.isDirty)

                val abortedRestore = state.restoreRevision(1uL)
                assertNull(abortedRestore)
                assertTrue(state.uiState.value.editorDraft.isDirty)
                assertEquals("Unsaved Dirty Title", state.uiState.value.editorDraft.title)
                assertEquals("Unsaved Dirty Body", state.uiState.value.editorDraft.content)
                assertNotNull(state.uiState.value.revisionError)

                val latestPub = repo.getItem(pub.item.id)!!
                state.selectItem(null)
                state.selectItem(latestPub.item.id)
                dispatcher.scheduler.advanceUntilIdle()
                assertEquals(3, state.uiState.value.selectedRevisions.size)

                val restoredPub = state.restoreRevision(1uL)
                assertNotNull(restoredPub)
                assertEquals(4uL, restoredPub?.item?.revision)
                assertEquals("Public v1", state.uiState.value.editorDraft.title)
                assertEquals("First public body", state.uiState.value.editorDraft.content)
                assertFalse(state.uiState.value.editorDraft.isDirty)
                assertEquals(4, state.uiState.value.selectedRevisions.size)
                assertNull(state.uiState.value.revisionError)

                val vaultNote = state.createNote(
                    title = "Secret v1",
                    content = "Secret body 1",
                    encrypt = true,
                )
                requireNotNull(vaultNote)
                state.updateEditorTitle("Secret v2")
                state.updateEditorContent("Secret body 2", 0, 0)
                assertTrue(state.saveCurrentDraft())
                dispatcher.scheduler.advanceUntilIdle()

                assertTrue(state.lockVault())
                assertTrue(state.uiState.value.editorDraft.isLocked)
                assertEquals(FfiEncryptionMode.E2EE_V1, state.uiState.value.selectedItemDetail?.item?.encryptionMode)

                val lockedRestore = state.restoreRevision(1uL)
                assertNull(lockedRestore)
                assertNotNull(state.uiState.value.revisionError)
                assertTrue(state.uiState.value.editorDraft.isLocked)

                assertTrue(state.unlockVault("vault-pass-1234"))
                dispatcher.scheduler.advanceUntilIdle()
                val unlockedRestore = state.restoreRevision(1uL)
                assertNotNull(unlockedRestore)
                assertEquals("Secret v1", unlockedRestore?.item?.title)
                assertEquals("Secret body 1", unlockedRestore?.item?.contentInline)
                assertEquals("Secret v1", state.uiState.value.editorDraft.title)
                assertEquals("Secret body 1", state.uiState.value.editorDraft.content)
                assertFalse(state.uiState.value.editorDraft.isDirty)
            }
        }
    }

    @Test
    fun recoveryKeyUnlockAndRemoteSyncedPassphraseRotationHandleCompleteAndIncompletePush() = runTest {
        val root = tempFolder.newFolder("vault-recovery-rotation")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            val state = TypicaWorkspaceState(repo)
            state.bootstrapColdStart()

            val secretStore = InMemorySecretStore()
            val metadataStore = InMemoryAuthMetadataStore()
            val biometrics = RecoveryTestBiometrics()
            val authStore = TypicaAuthStore(
                workspaceState = state,
                secretStore = secretStore,
                metadataStore = metadataStore,
                biometrics = biometrics,
                vaultProtector = InMemoryVaultBiometricProtector(biometrics, secretStore),
                passkeyAuthorizer = RecoveryTestPasskeyAuthorizer(),
                apiClient = TypicaAuthApiClient(NoopAuthHttpTransport()),
            )

            val setup = authStore.setupPrivacyVault("InitialPass!123", syncToServer = false)
            authStore.acknowledgeRecoveryKeySaved()

            val vaultNote = state.createNote(
                title = "Vault Note v1",
                content = "Vault body v1",
                encrypt = true,
            )
            requireNotNull(vaultNote)
            state.updateEditorTitle("Vault Note v2")
            state.updateEditorContent("Vault body v2", 0, 0)
            assertTrue(state.saveCurrentDraft())

            assertTrue(authStore.lockVault())
            assertFalse(state.uiState.value.vaultUnlocked)
            assertTrue(state.uiState.value.editorDraft.isLocked)

            try {
                authStore.unlockVaultWithRecoveryKey("abandon ability")
                fail("Expected invalid recovery key format to throw")
            } catch (_: Throwable) {
                assertNotNull(authStore.uiState.value.errorMessage)
            }

            assertTrue(authStore.unlockVaultWithRecoveryKey(setup.recoveryKeyBase32))
            assertTrue(state.uiState.value.vaultUnlocked)
            assertFalse(state.uiState.value.editorDraft.isLocked)
            assertEquals("Vault Note v2", state.uiState.value.editorDraft.title)

            val localRotation = authStore.recoverVaultWithRemoteSync(
                recoveryInput = setup.recoveryKeyMnemonic,
                newPassphrase = "LocalRotated!456",
            )
            assertFalse(localRotation.syncedRemote)
            assertFalse(localRotation.incompleteRemoteRotation)
            assertNotEquals(setup.recoveryKeyBase32, localRotation.recoveryKeyBase32)
            assertEquals(localRotation.recoveryKeyMnemonic, authStore.uiState.value.pendingRecoverySetup?.recoveryKeyMnemonic)
            assertEquals(localRotation.recoveryKeyBase32, authStore.uiState.value.pendingRecoverySetup?.recoveryKeyBase32)
            authStore.acknowledgeRecoveryKeySaved()
            assertNull(authStore.uiState.value.pendingRecoverySetup)

            val serverVaultSalt = java.util.concurrent.atomic.AtomicReference(localRotation.vaultKdfSalt)
            val serverVaultCheck = java.util.concurrent.atomic.AtomicReference(localRotation.vaultKeyCheck)
            val failNextPush = AtomicInteger(0)
            val pushCalls = AtomicInteger(0)
            val vaultSetupCalls = AtomicInteger(0)

            ServerSocket(0, 1, InetAddress.getLoopbackAddress()).use { server ->
                val serverThread = Thread {
                    while (!server.isClosed) {
                        val socket = runCatching { server.accept() }.getOrNull() ?: break
                        socket.use { sock ->
                            val (firstLine, bodyText) = readHttpRequest(sock.getInputStream())
                            val (statusCode, responseJson) = when {
                                firstLine.startsWith("GET /v1/auth/vault/params") -> {
                                    200 to TypicaJsonCodec.encode(
                                        JsonValue.Object(
                                            mapOf(
                                                "configured" to JsonValue.Bool(true),
                                                "vault_kdf_salt" to JsonValue.Str(serverVaultSalt.get()),
                                                "vault_key_check" to JsonValue.Str(serverVaultCheck.get()),
                                                "updated_at" to JsonValue.Num("1000"),
                                            )
                                        )
                                    )
                                }
                                firstLine.startsWith("PUT /v1/auth/vault/setup") -> {
                                    vaultSetupCalls.incrementAndGet()
                                    val obj = TypicaJsonCodec.parseObjectOrNull(bodyText)
                                    val newSalt = TypicaJsonCodec.asString(obj?.get("vault_kdf_salt")) ?: serverVaultSalt.get()
                                    val newCheck = TypicaJsonCodec.asString(obj?.get("vault_key_check")) ?: serverVaultCheck.get()
                                    serverVaultSalt.set(newSalt)
                                    serverVaultCheck.set(newCheck)
                                    200 to TypicaJsonCodec.encode(
                                        JsonValue.Object(
                                            mapOf(
                                                "configured" to JsonValue.Bool(true),
                                                "vault_kdf_salt" to JsonValue.Str(newSalt),
                                                "vault_key_check" to JsonValue.Str(newCheck),
                                                "updated_at" to JsonValue.Num("2000"),
                                            )
                                        )
                                    )
                                }
                                firstLine.startsWith("GET /v1/items/") && firstLine.contains("/revisions") -> {
                                    200 to "{\"revisions\":[]}"
                                }
                                firstLine.startsWith("POST /v1/sync/push") -> {
                                    pushCalls.incrementAndGet()
                                    if (failNextPush.getAndSet(0) > 0) {
                                        503 to "{\"error\":\"Service Unavailable\"}"
                                    } else {
                                        val pushObj = TypicaJsonCodec.parseObjectOrNull(bodyText)
                                        val mutations = (pushObj?.get("mutations") as? JsonValue.Array)?.elements.orEmpty()
                                        val resultItems = mutations.mapIndexed { idx, entry ->
                                            val m = (entry as? JsonValue.Object)?.entries
                                            val cid = TypicaJsonCodec.asString(m?.get("client_mutation_id")) ?: "cid_$idx"
                                            val entityType = TypicaJsonCodec.asString(m?.get("entity_type")) ?: "item"
                                            val entityId = TypicaJsonCodec.asString(m?.get("entity_id")) ?: vaultNote.item.id
                                            val op = TypicaJsonCodec.asString(m?.get("op")) ?: "upsert"
                                            JsonValue.Object(
                                                mapOf(
                                                    "client_mutation_id" to JsonValue.Str(cid),
                                                    "status" to JsonValue.Str("applied"),
                                                    "replayed" to JsonValue.Bool(false),
                                                    "entity_type" to JsonValue.Str(entityType),
                                                    "entity_id" to JsonValue.Str(entityId),
                                                    "op" to JsonValue.Str(op),
                                                    "revision" to JsonValue.Num("2"),
                                                    "seq" to JsonValue.Num("2"),
                                                )
                                            )
                                        }
                                        200 to TypicaJsonCodec.encode(
                                            JsonValue.Object(
                                                mapOf(
                                                    "results" to JsonValue.Array(resultItems),
                                                    "conflicts" to JsonValue.Array(emptyList()),
                                                    "latest_seq" to JsonValue.Num("2"),
                                                )
                                            )
                                        )
                                    }
                                }
                                firstLine.startsWith("GET /v1/sync/delta") -> {
                                    200 to "{\"since_seq\":0,\"latest_seq\":2,\"has_more\":false,\"entries\":[],\"entities\":{\"items\":[],\"folders\":[],\"tags\":[],\"config\":[]}}"
                                }
                                else -> 404 to "{\"error\":\"not found\"}"
                            }
                            val responseBytes = responseJson.toByteArray(Charsets.UTF_8)
                            val statusText = if (statusCode == 200) "OK" else "Service Unavailable"
                            val response =
                                "HTTP/1.1 $statusCode $statusText\r\nContent-Type: application/json\r\nContent-Length: ${responseBytes.size}\r\nConnection: close\r\n\r\n"
                            val out = sock.getOutputStream()
                            out.write(response.toByteArray(Charsets.UTF_8))
                            out.write(responseBytes)
                            out.flush()
                        }
                    }
                }.apply {
                    isDaemon = true
                    start()
                }

                authStore.configureManualPat("http://127.0.0.1:${server.localPort}", "pat_test")
                assertTrue(authStore.uiState.value.isSignedIn)
                assertTrue(state.uiState.value.syncConfigured)

                val remoteRotation = authStore.recoverVaultWithRemoteSync(
                    recoveryInput = localRotation.recoveryKeyBase32,
                    newPassphrase = "RemoteRotated!789",
                )
                assertTrue(remoteRotation.syncedRemote)
                assertFalse(remoteRotation.incompleteRemoteRotation)
                assertEquals(0uL, remoteRotation.pendingOutbox)
                assertNull(remoteRotation.pushError)
                assertEquals(1, vaultSetupCalls.get())
                assertEquals(remoteRotation.recoveryKeyMnemonic, authStore.uiState.value.pendingRecoverySetup?.recoveryKeyMnemonic)
                assertNull(authStore.uiState.value.incompleteRotationWarning)
                authStore.acknowledgeRecoveryKeySaved()

                assertFalse(authStore.unlockVault("LocalRotated!456"))
                assertTrue(authStore.unlockVault("RemoteRotated!789"))

                failNextPush.set(1)
                val partialRotation = authStore.recoverVaultWithRemoteSync(
                    recoveryInput = remoteRotation.recoveryKeyMnemonic,
                    newPassphrase = "FinalRotated!000",
                )
                assertTrue(partialRotation.incompleteRemoteRotation)
                assertFalse(partialRotation.syncedRemote)
                assertTrue(partialRotation.pendingOutbox > 0uL)
                assertNotNull(partialRotation.pushError)
                assertEquals(
                    partialRotation.recoveryKeyMnemonic,
                    authStore.uiState.value.pendingRecoverySetup?.recoveryKeyMnemonic,
                )
                assertEquals(
                    partialRotation.recoveryKeyBase32,
                    authStore.uiState.value.pendingRecoverySetup?.recoveryKeyBase32,
                )
                assertNotNull(authStore.uiState.value.incompleteRotationWarning)
                assertTrue(authStore.uiState.value.incompleteRotationWarning!!.contains("Sync", ignoreCase = true))

                authStore.acknowledgeRecoveryKeySaved()
                assertNull(authStore.uiState.value.pendingRecoverySetup)
                assertNotNull(authStore.uiState.value.incompleteRotationWarning)

                assertTrue(authStore.syncPendingVaultRotation())
                assertEquals(0uL, state.uiState.value.outboxPending)
                assertNull(authStore.uiState.value.incompleteRotationWarning)

                assertTrue(authStore.lockVault())
                assertTrue(authStore.unlockVaultWithRecoveryKey(partialRotation.recoveryKeyBase32))
                assertNotNull(state.restoreRevision(1uL))
                assertEquals("Vault Note v1", state.uiState.value.editorDraft.title)

                server.close()
                serverThread.join(5_000L)
            }
            state.close()
        }
    }

    @Test
    fun repositoryFallsBackToLocalRotationOnlyWhenSyncIsNotConfigured() = runTest {
        val blobsDir = tempFolder.newFolder("blobs-repo-fallback").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val setup = repo.setupVault("StartPass!123")
            assertFalse(repo.isSyncConfigured())

            val localRes = repo.recoverVaultWithRemoteSync(setup.recoveryKeyMnemonic, "SecondPass!123")
            assertFalse(localRes.syncedRemote)
            assertFalse(localRes.incompleteRemoteRotation)
            assertNotEquals(setup.recoveryKeyBase32, localRes.recoveryKeyBase32)

            repo.configureSync("https://notes.example.com", "pat_secret", "android")
            assertTrue(repo.isSyncConfigured())
            try {
                repo.recoverVaultWithRemoteSync("invalid recovery key", "ThirdPass!123")
                fail("Expected configured sync rotation to reject invalid input without local fallback")
            } catch (_: FfiException) {
            }
        }
    }

    private fun readHttpRequest(input: java.io.InputStream): Pair<String, String> {
        val buffer = ByteArrayOutputStream()
        val temp = ByteArray(1024)
        var headerEnd = -1
        var raw = ""
        while (true) {
            val n = input.read(temp)
            if (n <= 0) {
                break
            }
            buffer.write(temp, 0, n)
            raw = String(buffer.toByteArray(), Charsets.UTF_8)
            headerEnd = raw.indexOf("\r\n\r\n")
            if (headerEnd >= 0) {
                break
            }
        }
        if (headerEnd < 0) {
            return "" to ""
        }
        val headersPart = raw.substring(0, headerEnd)
        val contentLength = headersPart.lineSequence()
            .firstOrNull { it.startsWith("content-length:", ignoreCase = true) }
            ?.substringAfter(':')
            ?.trim()
            ?.toIntOrNull()
            ?: 0
        val bodyStartByteOffset = raw.substring(0, headerEnd + 4).toByteArray(Charsets.UTF_8).size
        while (buffer.size() < bodyStartByteOffset + contentLength) {
            val n = input.read(temp)
            if (n <= 0) {
                break
            }
            buffer.write(temp, 0, n)
        }
        val allBytes = buffer.toByteArray()
        val bodyText = if (contentLength > 0 && allBytes.size >= bodyStartByteOffset + contentLength) {
            String(allBytes, bodyStartByteOffset, contentLength, Charsets.UTF_8)
        } else {
            ""
        }
        val firstLine = headersPart.lineSequence().firstOrNull().orEmpty()
        return firstLine to bodyText
    }
}

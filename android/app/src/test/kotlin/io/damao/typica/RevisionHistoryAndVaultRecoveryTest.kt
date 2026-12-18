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
import io.damao.typica.auth.TypicaSecretAccounts
import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import io.damao.typica.share.HttpTransportResponse
import io.damao.typica.state.TypicaWorkspaceState
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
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
import uniffi.typica_ffi.FfiVaultRotationResult
import java.io.ByteArrayOutputStream
import java.io.File
import java.net.InetAddress
import java.net.ServerSocket
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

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
                state.updateEditorTitle("Public v2")
                state.updateEditorContent("Second public body", 0, 0)
                assertFalse(state.uiState.value.editorDraft.isDirty)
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

            val serverVaultSalt = AtomicReference(localRotation.vaultKdfSalt)
            val serverVaultCheck = AtomicReference(localRotation.vaultKeyCheck)
            val failNextPush = AtomicInteger(0)
            val pushCalls = AtomicInteger(0)
            val vaultSetupCalls = AtomicInteger(0)
            val serverLock = Any()
            val serverSeq = AtomicLong(0L)
            val itemRevisions = linkedMapOf<String, Long>()
            val storedRevisions = linkedMapOf<String, MutableList<MutableMap<String, JsonValue>>>()

            ServerSocket(0, 50, InetAddress.getLoopbackAddress()).use { server ->
                val serverThread = Thread {
                    while (!server.isClosed) {
                        val socket = runCatching { server.accept() }.getOrNull() ?: break
                        socket.use { sock ->
                            val (firstLine, bodyText) = readHttpRequest(sock.getInputStream())
                            val (statusCode, responseJson) = handleMockVaultSyncRequest(
                                firstLine = firstLine,
                                bodyText = bodyText,
                                defaultItemId = vaultNote.item.id,
                                serverVaultSalt = serverVaultSalt,
                                serverVaultCheck = serverVaultCheck,
                                failNextPush = failNextPush,
                                pushCalls = pushCalls,
                                vaultSetupCalls = vaultSetupCalls,
                                serverLock = serverLock,
                                serverSeq = serverSeq,
                                itemRevisions = itemRevisions,
                                storedRevisions = storedRevisions,
                            )
                            writeMockHttpResponse(sock, statusCode, responseJson)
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
                assertTrue(partialRotation.rekeyedRevisionsCount > 0uL)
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

                Thread.sleep(600L)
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
    fun cancellingCallerScopeMidRotationPreservesRecoveryKeyAndClearsBiometricCache() = runTest {
        val root = tempFolder.newFolder("vault-rotation-cancel")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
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
                authStore.enableBiometricVaultUnlock("InitialPass!123")
                assertTrue(authStore.uiState.value.biometricVaultUnlockEnabled)
                assertEquals("InitialPass!123", secretStore.readSecret(TypicaSecretAccounts.VAULT_PASSPHRASE))

                val vaultNote = state.createNote(
                    title = "Cancel Safety Note",
                    content = "Secret content",
                    encrypt = true,
                )
                requireNotNull(vaultNote)

                val serverVaultSalt = AtomicReference(setup.vaultKdfSalt)
                val serverVaultCheck = AtomicReference(setup.vaultKeyCheck)
                val failNextPush = AtomicInteger(0)
                val pushCalls = AtomicInteger(0)
                val vaultSetupCalls = AtomicInteger(0)
                val serverLock = Any()
                val serverSeq = AtomicLong(0L)
                val itemRevisions = linkedMapOf<String, Long>()
                val storedRevisions = linkedMapOf<String, MutableList<MutableMap<String, JsonValue>>>()
                val setupStartedLatch = CountDownLatch(1)
                val allowSetupFinishLatch = CountDownLatch(1)

                ServerSocket(0, 50, InetAddress.getLoopbackAddress()).use { server ->
                    val serverThread = Thread {
                        while (!server.isClosed) {
                            val socket = runCatching { server.accept() }.getOrNull() ?: break
                            socket.use { sock ->
                                val (firstLine, bodyText) = readHttpRequest(sock.getInputStream())
                                if (firstLine.startsWith("PUT /v1/auth/vault/setup")) {
                                    setupStartedLatch.countDown()
                                    allowSetupFinishLatch.await(10, TimeUnit.SECONDS)
                                }
                                val (statusCode, responseJson) = handleMockVaultSyncRequest(
                                    firstLine = firstLine,
                                    bodyText = bodyText,
                                    defaultItemId = vaultNote.item.id,
                                    serverVaultSalt = serverVaultSalt,
                                    serverVaultCheck = serverVaultCheck,
                                    failNextPush = failNextPush,
                                    pushCalls = pushCalls,
                                    vaultSetupCalls = vaultSetupCalls,
                                    serverLock = serverLock,
                                    serverSeq = serverSeq,
                                    itemRevisions = itemRevisions,
                                    storedRevisions = storedRevisions,
                                )
                                writeMockHttpResponse(sock, statusCode, responseJson)
                            }
                        }
                    }.apply {
                        isDaemon = true
                        start()
                    }

                    authStore.configureManualPat("http://127.0.0.1:${server.localPort}", "pat_test")
                    val uiScope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
                    val uiJob = uiScope.launch {
                        authStore.recoverVaultWithRemoteSync(
                            recoveryInput = setup.recoveryKeyMnemonic,
                            newPassphrase = "RotatedPass!456",
                        )
                    }

                    assertTrue(setupStartedLatch.await(5, TimeUnit.SECONDS))
                    uiScope.cancel()
                    uiJob.join()
                    assertTrue(uiJob.isCancelled)

                    allowSetupFinishLatch.countDown()

                    withContext(Dispatchers.Default) {
                        withTimeout(10_000L) {
                            authStore.uiState.first { !it.isBusy }
                        }
                    }

                    val after = authStore.uiState.value
                    assertNotNull(after.pendingRecoverySetup)
                    assertNotEquals(setup.recoveryKeyMnemonic, after.pendingRecoverySetup?.recoveryKeyMnemonic)
                    assertNotEquals(setup.recoveryKeyBase32, after.pendingRecoverySetup?.recoveryKeyBase32)
                    assertFalse(after.biometricVaultUnlockEnabled)
                    assertNull(secretStore.readSecret(TypicaSecretAccounts.VAULT_PASSPHRASE))
                    assertNull(after.errorMessage)
                    assertTrue(state.uiState.value.vaultUnlocked)

                    assertTrue(authStore.lockVault())
                    assertFalse(authStore.unlockVault("InitialPass!123"))
                    assertTrue(authStore.unlockVault("RotatedPass!456"))

                    server.close()
                    serverThread.join(5_000L)
                }
            }
        }
    }

    @Test
    fun rotationSavesDirtyVaultDraftBeforeRekeyAndSubsequentSavesSucceedWithoutConflict() = runTest {
        val root = tempFolder.newFolder("vault-rotation-dirty-draft")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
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
                    title = "Dirty Vault v1",
                    content = "Initial secret body",
                    encrypt = true,
                )
                requireNotNull(vaultNote)

                state.updateEditorTitle("Dirty Vault Unsaved")
                state.updateEditorContent("Unsaved secret edits", 0, 0)
                assertTrue(state.uiState.value.editorDraft.isDirty)

                val rotated = authStore.recoverVaultWithRemoteSync(
                    recoveryInput = setup.recoveryKeyMnemonic,
                    newPassphrase = "RotatedPass!456",
                )
                authStore.acknowledgeRecoveryKeySaved()

                val persistedAfterRotate = repo.getItem(vaultNote.item.id)!!
                assertEquals("Dirty Vault Unsaved", persistedAfterRotate.item.title)
                assertEquals("Unsaved secret edits", persistedAfterRotate.item.contentInline)
                assertFalse(state.uiState.value.editorDraft.isDirty)
                assertEquals("Dirty Vault Unsaved", state.uiState.value.editorDraft.title)
                assertEquals("Unsaved secret edits", state.uiState.value.editorDraft.content)
                assertEquals(persistedAfterRotate.item.revision, state.uiState.value.editorDraft.baseRevision)

                state.updateEditorTitle("Post Rotation Title")
                state.updateEditorContent("Post rotation edits", 0, 0)
                assertTrue(state.saveCurrentDraft())
                assertNull(state.uiState.value.lastError)

                val afterSave = repo.getItem(vaultNote.item.id)!!
                assertEquals("Post Rotation Title", afterSave.item.title)
                assertEquals("Post rotation edits", afterSave.item.contentInline)

                repo.patchItem(
                    id = vaultNote.item.id,
                    baseRevision = afterSave.item.revision,
                    title = "External Conflict Revision",
                )
                state.updateEditorTitle("Conflicting Dirty Title")
                assertTrue(state.uiState.value.editorDraft.isDirty)

                try {
                    authStore.recoverVaultWithRemoteSync(
                        recoveryInput = rotated.recoveryKeyBase32,
                        newPassphrase = "AbortedPass!789",
                    )
                    fail("Expected rotation to abort when dirty draft fails to save")
                } catch (_: Throwable) {
                    assertNotNull(authStore.uiState.value.errorMessage)
                    assertTrue(state.uiState.value.editorDraft.isDirty)
                    assertEquals("Conflicting Dirty Title", state.uiState.value.editorDraft.title)
                }

                state.updateEditorTitle("Post Rotation Title")
                state.updateEditorContent("Post rotation edits", 0, 0)
                assertTrue(authStore.lockVault())
                assertTrue(authStore.unlockVaultWithRecoveryKey(rotated.recoveryKeyBase32))
            }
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

    @Test
    fun vaultMutationsAreBlockedWhileRotationIsInFlight() = runTest {
        val root = tempFolder.newFolder("vault-rotation-mutation-guard")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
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

                val existingVaultNote = state.createNote(
                    title = "Existing Secret",
                    content = "Original secret body",
                    encrypt = true,
                )
                requireNotNull(existingVaultNote)

                val serverVaultSalt = AtomicReference(setup.vaultKdfSalt)
                val serverVaultCheck = AtomicReference(setup.vaultKeyCheck)
                val failNextPush = AtomicInteger(0)
                val pushCalls = AtomicInteger(0)
                val vaultSetupCalls = AtomicInteger(0)
                val serverLock = Any()
                val serverSeq = AtomicLong(0L)
                val itemRevisions = linkedMapOf<String, Long>()
                val storedRevisions = linkedMapOf<String, MutableList<MutableMap<String, JsonValue>>>()
                val setupStartedLatch = CountDownLatch(1)
                val allowSetupFinishLatch = CountDownLatch(1)

                ServerSocket(0, 50, InetAddress.getLoopbackAddress()).use { server ->
                    val serverThread = Thread {
                        while (!server.isClosed) {
                            val socket = runCatching { server.accept() }.getOrNull() ?: break
                            socket.use { sock ->
                                val (firstLine, bodyText) = readHttpRequest(sock.getInputStream())
                                if (firstLine.startsWith("PUT /v1/auth/vault/setup")) {
                                    setupStartedLatch.countDown()
                                    allowSetupFinishLatch.await(10, TimeUnit.SECONDS)
                                }
                                val (statusCode, responseJson) = handleMockVaultSyncRequest(
                                    firstLine = firstLine,
                                    bodyText = bodyText,
                                    defaultItemId = existingVaultNote.item.id,
                                    serverVaultSalt = serverVaultSalt,
                                    serverVaultCheck = serverVaultCheck,
                                    failNextPush = failNextPush,
                                    pushCalls = pushCalls,
                                    vaultSetupCalls = vaultSetupCalls,
                                    serverLock = serverLock,
                                    serverSeq = serverSeq,
                                    itemRevisions = itemRevisions,
                                    storedRevisions = storedRevisions,
                                )
                                writeMockHttpResponse(sock, statusCode, responseJson)
                            }
                        }
                    }.apply {
                        isDaemon = true
                        start()
                    }

                    authStore.configureManualPat("http://127.0.0.1:${server.localPort}", "pat_test")
                    val rotationScope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
                    val rotationJob = rotationScope.launch {
                        authStore.recoverVaultWithRemoteSync(
                            recoveryInput = setup.recoveryKeyMnemonic,
                            newPassphrase = "RotatedPass!456",
                        )
                    }

                    assertTrue(setupStartedLatch.await(5, TimeUnit.SECONDS))
                    assertTrue(state.uiState.value.isVaultRotating)

                    assertNull(
                        state.createNote(
                            title = "Mid-Rotation Vault Note",
                            content = "Should not encrypt with stale key",
                            encrypt = true,
                        )
                    )
                    assertEquals("Privacy Vault rotation is in progress.", state.uiState.value.lastError)

                    assertNull(state.createFolder("Mid-Rotation Folder", isVault = true))
                    assertEquals("Privacy Vault rotation is in progress.", state.uiState.value.lastError)

                    state.updateEditorTitle("Mid-Rotation Dirty Title")
                    assertFalse(state.saveCurrentDraft())
                    assertEquals("Privacy Vault rotation is in progress.", state.uiState.value.lastError)

                    assertNull(state.restoreRevision(1uL))
                    assertEquals("Privacy Vault rotation is in progress.", state.uiState.value.revisionError)

                    state.togglePinSelectedItem()
                    assertEquals("Privacy Vault rotation is in progress.", state.uiState.value.lastError)
                    assertFalse(repo.getItem(existingVaultNote.item.id)!!.item.pinned)

                    state.updateSelectedItemTags(listOf("blocked"))
                    assertEquals("Privacy Vault rotation is in progress.", state.uiState.value.lastError)

                    state.deleteSelectedItem()
                    assertEquals("Privacy Vault rotation is in progress.", state.uiState.value.lastError)
                    assertNotNull(repo.getItem(existingVaultNote.item.id))

                    assertFalse(state.lockVault())
                    assertTrue(state.uiState.value.vaultUnlocked)
                    assertEquals("Privacy Vault rotation is in progress.", state.uiState.value.lastError)

                    assertNull(state.triggerSyncBlocking())
                    assertEquals("Privacy Vault rotation is in progress.", state.uiState.value.lastError)

                    try {
                        state.unlockVault("InitialPass!123")
                        fail("Expected unlockVault to fail while rotation is in progress")
                    } catch (err: IllegalStateException) {
                        assertEquals("Privacy Vault rotation is in progress.", err.message)
                    }

                    allowSetupFinishLatch.countDown()
                    rotationJob.join()
                    rotationScope.cancel()

                    withContext(Dispatchers.Default) {
                        withTimeout(10_000L) {
                            state.uiState.first { !it.isVaultRotating }
                            authStore.uiState.first { !it.isBusy }
                        }
                    }

                    assertFalse(state.uiState.value.isVaultRotating)
                    assertTrue(state.uiState.value.vaultUnlocked)
                    assertNull(repo.listItems().firstOrNull { it.title == "Mid-Rotation Vault Note" })

                    state.updateEditorTitle("Existing Secret")
                    assertFalse(state.uiState.value.editorDraft.isDirty)

                    val postRotationNote = state.createNote(
                        title = "Post-Rotation Vault Note",
                        content = "Encrypted with new key",
                        encrypt = true,
                    )
                    requireNotNull(postRotationNote)

                    assertTrue(authStore.lockVault())
                    assertFalse(authStore.unlockVault("InitialPass!123"))
                    assertTrue(authStore.unlockVault("RotatedPass!456"))

                    val decrypted = repo.getItem(postRotationNote.item.id)
                    assertNotNull(decrypted)
                    assertFalse(decrypted!!.item.decryptionLocked)
                    assertEquals("Encrypted with new key", decrypted.item.contentInline)

                    server.close()
                    serverThread.join(5_000L)
                }
            }
        }
    }

    @Test
    fun lockingAppMidRotationHidesRecoveryKeyUntilPinUnlock() = runTest {
        val root = tempFolder.newFolder("vault-rotation-lock-app")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                state.setLocalPin("246810")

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
                    title = "Lock Mid-Rotation Note",
                    content = "Secret content",
                    encrypt = true,
                )
                requireNotNull(vaultNote)

                val serverVaultSalt = AtomicReference(setup.vaultKdfSalt)
                val serverVaultCheck = AtomicReference(setup.vaultKeyCheck)
                val failNextPush = AtomicInteger(0)
                val pushCalls = AtomicInteger(0)
                val vaultSetupCalls = AtomicInteger(0)
                val serverLock = Any()
                val serverSeq = AtomicLong(0L)
                val itemRevisions = linkedMapOf<String, Long>()
                val storedRevisions = linkedMapOf<String, MutableList<MutableMap<String, JsonValue>>>()
                val setupStartedLatch = CountDownLatch(1)
                val allowSetupFinishLatch = CountDownLatch(1)

                ServerSocket(0, 50, InetAddress.getLoopbackAddress()).use { server ->
                    val serverThread = Thread {
                        while (!server.isClosed) {
                            val socket = runCatching { server.accept() }.getOrNull() ?: break
                            socket.use { sock ->
                                val (firstLine, bodyText) = readHttpRequest(sock.getInputStream())
                                if (firstLine.startsWith("PUT /v1/auth/vault/setup")) {
                                    setupStartedLatch.countDown()
                                    allowSetupFinishLatch.await(10, TimeUnit.SECONDS)
                                }
                                val (statusCode, responseJson) = handleMockVaultSyncRequest(
                                    firstLine = firstLine,
                                    bodyText = bodyText,
                                    defaultItemId = vaultNote.item.id,
                                    serverVaultSalt = serverVaultSalt,
                                    serverVaultCheck = serverVaultCheck,
                                    failNextPush = failNextPush,
                                    pushCalls = pushCalls,
                                    vaultSetupCalls = vaultSetupCalls,
                                    serverLock = serverLock,
                                    serverSeq = serverSeq,
                                    itemRevisions = itemRevisions,
                                    storedRevisions = storedRevisions,
                                )
                                writeMockHttpResponse(sock, statusCode, responseJson)
                            }
                        }
                    }.apply {
                        isDaemon = true
                        start()
                    }

                    authStore.configureManualPat("http://127.0.0.1:${server.localPort}", "pat_test")
                    val rotatedResult = CompletableDeferred<FfiVaultRotationResult>()
                    val rotationScope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
                    val rotationJob = rotationScope.launch {
                        rotatedResult.complete(
                            authStore.recoverVaultWithRemoteSync(
                                recoveryInput = setup.recoveryKeyMnemonic,
                                newPassphrase = "RotatedPass!456",
                            )
                        )
                    }

                    assertTrue(setupStartedLatch.await(5, TimeUnit.SECONDS))
                    assertTrue(state.uiState.value.isVaultRotating)

                    authStore.lockApp()
                    assertTrue(state.uiState.value.isAppLocked)
                    assertNull(authStore.uiState.value.pendingRecoverySetup)
                    assertNull(authStore.uiState.value.lastVaultRotationResult)

                    allowSetupFinishLatch.countDown()
                    val result = withContext(Dispatchers.Default) {
                        withTimeout(10_000L) {
                            rotationJob.join()
                            state.uiState.first { !it.isVaultRotating }
                            authStore.uiState.first { !it.isBusy }
                            rotatedResult.await()
                        }
                    }
                    rotationScope.cancel()

                    assertTrue(state.uiState.value.isAppLocked)
                    assertNull(authStore.uiState.value.pendingRecoverySetup)
                    assertNull(authStore.uiState.value.lastVaultRotationResult)

                    authStore.lockApp()
                    assertTrue(state.uiState.value.isAppLocked)
                    assertNull(authStore.uiState.value.pendingRecoverySetup)
                    assertNull(authStore.uiState.value.lastVaultRotationResult)

                    assertTrue(authStore.unlockAppWithPin("246810"))
                    assertFalse(state.uiState.value.isAppLocked)

                    val restoredSetup = authStore.uiState.value.pendingRecoverySetup
                    assertNotNull(restoredSetup)
                    assertEquals(result.recoveryKeyMnemonic, restoredSetup?.recoveryKeyMnemonic)
                    assertEquals(result.recoveryKeyBase32, restoredSetup?.recoveryKeyBase32)
                    assertEquals(
                        result.recoveryKeyBase32,
                        authStore.uiState.value.lastVaultRotationResult?.recoveryKeyBase32,
                    )

                    authStore.acknowledgeRecoveryKeySaved()
                    assertNull(authStore.uiState.value.pendingRecoverySetup)
                    assertNull(authStore.uiState.value.lastVaultRotationResult)

                    authStore.lockApp()
                    assertTrue(authStore.unlockAppWithPin("246810"))
                    assertNull(authStore.uiState.value.pendingRecoverySetup)

                    assertTrue(authStore.lockVault())
                    assertTrue(authStore.unlockVaultWithRecoveryKey(restoredSetup!!.recoveryKeyBase32))

                    server.close()
                    serverThread.join(5_000L)
                }
            }
        }
    }

    private fun handleMockVaultSyncRequest(
        firstLine: String,
        bodyText: String,
        defaultItemId: String,
        serverVaultSalt: AtomicReference<String>,
        serverVaultCheck: AtomicReference<String>,
        failNextPush: AtomicInteger,
        pushCalls: AtomicInteger,
        vaultSetupCalls: AtomicInteger,
        serverLock: Any,
        serverSeq: AtomicLong,
        itemRevisions: MutableMap<String, Long>,
        storedRevisions: MutableMap<String, MutableList<MutableMap<String, JsonValue>>>,
    ): Pair<Int, String> {
        val pathWithQuery = firstLine.split(' ').getOrNull(1).orEmpty()
        val path = pathWithQuery.substringBefore('?')
        val query = pathWithQuery.substringAfter('?', "")
        return when {
            firstLine.startsWith("GET ") && path == "/v1/auth/vault/params" -> {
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
            firstLine.startsWith("PUT ") && path == "/v1/auth/vault/setup" -> {
                vaultSetupCalls.incrementAndGet()
                val obj = TypicaJsonCodec.parseObjectOrNull(bodyText)
                val newSalt = TypicaJsonCodec.asString(obj?.get("vault_kdf_salt")) ?: serverVaultSalt.get()
                val newCheck = TypicaJsonCodec.asString(obj?.get("vault_key_check")) ?: serverVaultCheck.get()
                val rekeyedList = (obj?.get("rekeyed_revisions") as? JsonValue.Array)?.elements.orEmpty()
                var updatedCount = 0L
                synchronized(serverLock) {
                    for (entry in rekeyedList) {
                        val revObj = (entry as? JsonValue.Object)?.entries ?: continue
                        val revId = TypicaJsonCodec.asString(revObj["id"]) ?: continue
                        val revItemId = TypicaJsonCodec.asString(revObj["item_id"]) ?: continue
                        val metaJson = TypicaJsonCodec.asString(revObj["encryption_meta_json"]) ?: continue
                        val parsedMeta = runCatching { TypicaJsonCodec.parse(metaJson) }.getOrNull() ?: continue
                        val itemRevList = storedRevisions[revItemId].orEmpty()
                        val target = itemRevList.firstOrNull { TypicaJsonCodec.asString(it["id"]) == revId }
                            ?: continue
                        target["encryption_meta"] = parsedMeta
                        val newContent = TypicaJsonCodec.asString(revObj["content_inline"])
                        if (newContent != null) {
                            target["content_inline"] = JsonValue.Str(newContent)
                        }
                        updatedCount += 1L
                    }
                    serverVaultSalt.set(newSalt)
                    serverVaultCheck.set(newCheck)
                }
                200 to TypicaJsonCodec.encode(
                    JsonValue.Object(
                        mapOf(
                            "configured" to JsonValue.Bool(true),
                            "vault_kdf_salt" to JsonValue.Str(newSalt),
                            "vault_key_check" to JsonValue.Str(newCheck),
                            "updated_at" to JsonValue.Num("2000"),
                            "rekeyed_revisions" to JsonValue.Num(updatedCount.toString()),
                        )
                    )
                )
            }
            firstLine.startsWith("GET ") && path.startsWith("/v1/items/") && path.endsWith("/revisions") -> {
                val targetId = path.removePrefix("/v1/items/").removeSuffix("/revisions")
                val revJsonList = synchronized(serverLock) {
                    storedRevisions[targetId].orEmpty().map { JsonValue.Object(it.toMap()) }
                }
                200 to TypicaJsonCodec.encode(
                    JsonValue.Object(mapOf("revisions" to JsonValue.Array(revJsonList)))
                )
            }
            firstLine.startsWith("POST ") && path == "/v1/sync/push" -> {
                pushCalls.incrementAndGet()
                if (failNextPush.getAndSet(0) > 0) {
                    503 to "{\"error\":\"Service Unavailable\"}"
                } else {
                    val pushObj = TypicaJsonCodec.parseObjectOrNull(bodyText)
                    val mutations = (pushObj?.get("mutations") as? JsonValue.Array)?.elements.orEmpty()
                    synchronized(serverLock) {
                        val resultItems = mutations.mapIndexed { idx, entry ->
                            val m = (entry as? JsonValue.Object)?.entries
                            val cid = TypicaJsonCodec.asString(m?.get("client_mutation_id")) ?: "cid_$idx"
                            val entityType = TypicaJsonCodec.asString(m?.get("entity_type")) ?: "item"
                            val entityId = TypicaJsonCodec.asString(m?.get("entity_id")) ?: defaultItemId
                            val op = TypicaJsonCodec.asString(m?.get("op")) ?: "upsert"
                            val baseRev = TypicaJsonCodec.asLong(m?.get("base_revision"))
                            val nextRev = (itemRevisions[entityId] ?: baseRev ?: 0L) + 1L
                            itemRevisions[entityId] = nextRev
                            val seq = serverSeq.incrementAndGet()
                            if (entityType == "item" && op != "delete") {
                                val dataEntries = (m?.get("data") as? JsonValue.Object)?.entries
                                if (dataEntries != null) {
                                    val encMode = dataEntries["encryption_mode"] ?: JsonValue.Str("none")
                                    val encMeta = dataEntries["encryption_meta"] ?: JsonValue.Null
                                    val contentInline = dataEntries["content_inline"] ?: JsonValue.Null
                                    val revRecord = linkedMapOf<String, JsonValue>(
                                        "id" to JsonValue.Str("rev_${entityId}_$nextRev"),
                                        "item_id" to JsonValue.Str(entityId),
                                        "revision" to JsonValue.Num(nextRev.toString()),
                                        "encryption_mode" to encMode,
                                        "encryption_meta" to encMeta,
                                        "content_inline" to contentInline,
                                    )
                                    val list = storedRevisions.getOrPut(entityId) { mutableListOf() }
                                    if (vaultSetupCalls.get() == 0) {
                                        list.clear()
                                    }
                                    list.add(revRecord)
                                }
                            }
                            JsonValue.Object(
                                mapOf(
                                    "client_mutation_id" to JsonValue.Str(cid),
                                    "status" to JsonValue.Str("applied"),
                                    "replayed" to JsonValue.Bool(false),
                                    "entity_type" to JsonValue.Str(entityType),
                                    "entity_id" to JsonValue.Str(entityId),
                                    "op" to JsonValue.Str(op),
                                    "revision" to JsonValue.Num(nextRev.toString()),
                                    "seq" to JsonValue.Num(seq.toString()),
                                )
                            )
                        }
                        200 to TypicaJsonCodec.encode(
                            JsonValue.Object(
                                mapOf(
                                    "results" to JsonValue.Array(resultItems),
                                    "conflicts" to JsonValue.Array(emptyList()),
                                    "latest_seq" to JsonValue.Num(serverSeq.get().toString()),
                                )
                            )
                        )
                    }
                }
            }
            firstLine.startsWith("GET ") && path == "/v1/sync/delta" -> {
                val sinceSeq = query.split('&')
                    .firstOrNull { it.startsWith("since_seq=") }
                    ?.substringAfter('=')
                    ?.toLongOrNull()
                    ?: 0L
                val currentLatestSeq = synchronized(serverLock) { serverSeq.get() }
                200 to "{\"since_seq\":$sinceSeq,\"latest_seq\":$currentLatestSeq,\"has_more\":false,\"entries\":[],\"entities\":{\"items\":[],\"folders\":[],\"tags\":[],\"config\":[]}}"
            }
            else -> 404 to "{\"error\":\"not found\"}"
        }
    }

    private fun writeMockHttpResponse(
        socket: java.net.Socket,
        statusCode: Int,
        responseJson: String,
    ) {
        val responseBytes = responseJson.toByteArray(Charsets.UTF_8)
        val statusText = when (statusCode) {
            200 -> "OK"
            404 -> "Not Found"
            else -> "Service Unavailable"
        }
        val response =
            "HTTP/1.1 $statusCode $statusText\r\nContent-Type: application/json\r\nContent-Length: ${responseBytes.size}\r\nConnection: close\r\n\r\n"
        val out = socket.getOutputStream()
        out.write(response.toByteArray(Charsets.UTF_8))
        out.write(responseBytes)
        out.flush()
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

package io.damao.typica

import androidx.work.ListenableWorker
import io.damao.typica.auth.FilePinRateLimitStore
import io.damao.typica.auth.TypicaBiometricEvaluating
import io.damao.typica.data.TypicaRepository
import io.damao.typica.share.EndpointValidator
import io.damao.typica.share.HttpTransportResponse
import io.damao.typica.share.RegistryBackedSyncCredentialSource
import io.damao.typica.share.RepositoryShareWorkspaceAccess
import io.damao.typica.share.ShareBlobUploadCoordinator
import io.damao.typica.share.ShareBlobUploadTransport
import io.damao.typica.share.ShareIngestionCoordinator
import io.damao.typica.share.ShareIngestionPayload
import io.damao.typica.share.ShareIngestionResult
import io.damao.typica.share.ShareIntentLoader
import io.damao.typica.share.ShareIntentSnapshot
import io.damao.typica.share.ShareLoadState
import io.damao.typica.share.SharePayloadClassifier
import io.damao.typica.share.SharePinGate
import io.damao.typica.share.ShareStreamAttachment
import io.damao.typica.share.ShareUploadAuthRegistry
import io.damao.typica.share.ShareUploadRunner
import io.damao.typica.share.ShareWorkspaceAccess
import io.damao.typica.share.SyncCredentialSource
import kotlinx.coroutines.Dispatchers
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
import uniffi.typica_ffi.FfiFolder
import uniffi.typica_ffi.FfiItemKind
import java.io.File
import java.net.URI
import java.util.concurrent.atomic.AtomicLong

class ShareIntentAndSyncTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun endpointValidatorRejectsRemoteCleartextHttpWhileAllowingHttpsAndLoopback() {
        assertNotNull(EndpointValidator.normalizedEndpointUrl("https://notes.typica.dev/"))
        assertNotNull(EndpointValidator.normalizedEndpointUrl("http://localhost:8787"))
        assertNotNull(EndpointValidator.normalizedEndpointUrl("http://127.0.0.1:8787/"))
        assertNotNull(EndpointValidator.normalizedEndpointUrl("http://[::1]:8787"))

        assertNull(EndpointValidator.normalizedEndpointUrl("http://example.com"))
        assertNull(EndpointValidator.normalizedEndpointUrl("http://192.168.1.42:8787"))
        assertNull(EndpointValidator.normalizedEndpointUrl("http://typica.workers.dev/v1"))
        assertNull(EndpointValidator.normalizedEndpointUrl("ftp://notes.typica.dev"))
        assertNull(EndpointValidator.normalizedEndpointUrl("javascript:alert(1)"))
        assertFalse(EndpointValidator.isAllowed(URI("http://api.example.com/v1/blobs/upload")))
    }

    @Test
    fun sharePayloadClassifierDetectsAllSupportedFormats() {
        assertEquals(FfiItemKind.MARKDOWN, SharePayloadClassifier.classifyKind("text/plain", "notes.md"))
        assertEquals(FfiItemKind.JSONL, SharePayloadClassifier.classifyKind("application/octet-stream", "events.jsonl"))
        assertEquals(FfiItemKind.JSON, SharePayloadClassifier.classifyKind("application/json", "config.json"))
        assertEquals(FfiItemKind.XML, SharePayloadClassifier.classifyKind("image/svg+xml", "icon.svg"))
        assertEquals(FfiItemKind.HTML, SharePayloadClassifier.classifyKind("text/html", "index.html"))
        assertEquals(FfiItemKind.IMAGE, SharePayloadClassifier.classifyKind("image/png", "photo.png"))
        assertEquals(FfiItemKind.AUDIO, SharePayloadClassifier.classifyKind("audio/mpeg", "voice.mp3"))
        assertEquals(FfiItemKind.VIDEO, SharePayloadClassifier.classifyKind("video/mp4", "clip.mp4"))
        assertEquals(FfiItemKind.FILE, SharePayloadClassifier.classifyKind("application/pdf", "paper.pdf"))
    }

    @Test
    fun shareIngestionWritesOutboxAndStagesBlobsUnderBudget() {
        val baseDir = tempFolder.newFolder("share-base")
        val dbPath = File(baseDir, "typica.db").absolutePath
        val blobsDir = File(baseDir, "blobs").absolutePath

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            val coordinator = ShareIngestionCoordinator(repo, baseDir)

            val urlResult = coordinator.ingest(
                ShareIngestionPayload.Url(
                    url = "https://typica.dev/roadmap",
                    title = "Typica Roadmap",
                    notes = "Check mobile sync",
                )
            )
            assertEquals(FfiItemKind.LINK, urlResult.item.item.kind)
            assertNull(urlResult.stagedBlob)

            val imageBytes = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 1, 2, 3, 4)
            val imageResult = coordinator.ingest(
                ShareIngestionPayload.Image(
                    bytes = imageBytes,
                    filename = "capture.png",
                    mimeType = "image/png",
                    caption = "Screenshot",
                )
            )
            assertEquals(FfiItemKind.IMAGE, imageResult.item.item.kind)
            assertNotNull(imageResult.stagedBlob)
            assertTrue(imageResult.outboxPendingCount >= 2uL)
            assertTrue(imageResult.elapsedMilliseconds < 100.0)

            val multiple = coordinator.ingestAll(
                listOf(
                    ShareIngestionPayload.Markdown("# Shared Heading\nBody", title = null),
                    ShareIngestionPayload.Audio(byteArrayOf(9, 8, 7), "memo.m4a", "audio/m4a", notes = null),
                )
            )
            assertEquals(2, multiple.size)
            assertEquals(2, coordinator.pendingStagedBlobs().size)
        }
    }

    @Test
    fun blobUploadExecutesBeforeSyncAndRejectsRemoteCleartextHttp() = runBlocking {
        val baseDir = tempFolder.newFolder("share-upload")
        val dbPath = File(baseDir, "typica.db").absolutePath
        val blobsDir = File(baseDir, "blobs").absolutePath

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            val coordinator = ShareIngestionCoordinator(repo, baseDir)
            val ingested = coordinator.ingest(
                ShareIngestionPayload.Video(
                    bytes = byteArrayOf(10, 20, 30, 40),
                    filename = "demo.mp4",
                    mimeType = "video/mp4",
                    notes = null,
                )
            )
            val sha = ingested.stagedBlob!!.sha256

            val callOrder = mutableListOf<String>()
            val transport = object : ShareBlobUploadTransport {
                override suspend fun send(
                    method: String,
                    url: String,
                    headers: Map<String, String>,
                    body: ByteArray?,
                ): HttpTransportResponse {
                    callOrder.add("$method $url")
                    return when {
                        url.endsWith("/v1/blobs/presign") -> HttpTransportResponse(
                            statusCode = 200,
                            body = "{\"exists\":false,\"upload_url\":\"https://r2.typica.dev/upload/$sha\"}".toByteArray(),
                        )
                        url.contains("r2.typica.dev/upload") -> HttpTransportResponse(200, ByteArray(0))
                        url.endsWith("/v1/blobs/commit") -> HttpTransportResponse(200, ByteArray(0))
                        else -> HttpTransportResponse(500, ByteArray(0))
                    }
                }
            }

            val uploader = ShareBlobUploadCoordinator(coordinator, transport)

            var rejectedCleartext = false
            try {
                uploader.flushBlobsAndSync(
                    endpointUrl = "http://remote.example.com",
                    bearerToken = "tok",
                    onSync = { callOrder.add("SYNC") },
                )
            } catch (_: IllegalArgumentException) {
                rejectedCleartext = true
            }
            assertTrue(rejectedCleartext)
            assertTrue(callOrder.isEmpty())
            assertEquals(1, coordinator.pendingStagedBlobs().size)

            val badPresignTransport = object : ShareBlobUploadTransport {
                override suspend fun send(
                    method: String,
                    url: String,
                    headers: Map<String, String>,
                    body: ByteArray?,
                ): HttpTransportResponse {
                    callOrder.add("$method $url")
                    return HttpTransportResponse(
                        statusCode = 200,
                        body = "{\"exists\":false,\"upload_url\":\"http://insecure.r2.example.com/put\"}".toByteArray(),
                    )
                }
            }
            val badPresignUploader = ShareBlobUploadCoordinator(coordinator, badPresignTransport)
            var rejectedPresignCleartext = false
            try {
                badPresignUploader.flushBlobsAndSync(
                    endpointUrl = "https://api.typica.dev",
                    bearerToken = "tok",
                    onSync = { callOrder.add("SYNC") },
                )
            } catch (_: IllegalArgumentException) {
                rejectedPresignCleartext = true
            }
            assertTrue(rejectedPresignCleartext)
            assertFalse(callOrder.contains("SYNC"))
            assertEquals(1, coordinator.pendingStagedBlobs().size)

            callOrder.clear()
            val result = uploader.flushBlobsAndSync(
                endpointUrl = "https://api.typica.dev",
                bearerToken = "tok",
                onSync = { callOrder.add("SYNC") },
            )
            assertEquals(1, result.uploadedBlobs)
            assertTrue(result.syncInvoked)
            assertTrue(coordinator.pendingStagedBlobs().isEmpty())
            assertEquals(
                listOf(
                    "POST https://api.typica.dev/v1/blobs/presign",
                    "PUT https://r2.typica.dev/upload/$sha",
                    "POST https://api.typica.dev/v1/blobs/commit",
                    "SYNC",
                ),
                callOrder,
            )
        }
    }

    @Test
    fun shareUploadWorkerRetriesWhenEndpointOrCredentialsUnavailableWithPendingWorkAndRecoversPersistedEndpoint() = runBlocking {
        val baseDir = tempFolder.newFolder("worker-retry")
        val dbPath = File(baseDir, "typica.db").absolutePath
        val blobsDir = File(baseDir, "blobs").absolutePath

        val emptyCreds = object : SyncCredentialSource {
            override fun getSyncEndpoint(): String? = null
            override fun getBearerToken(): String? = null
        }

        val prevEndpointProvider = ShareUploadAuthRegistry.syncEndpointProvider
        val prevTokenProvider = ShareUploadAuthRegistry.bearerTokenProvider
        ShareUploadAuthRegistry.syncEndpointProvider = null
        ShareUploadAuthRegistry.bearerTokenProvider = null
        try {
            TypicaRepository.open(dbPath, blobsDir).close()
            val idleResult = ShareUploadRunner(
                dbPath = dbPath,
                blobsDir = blobsDir,
                storageBaseDir = baseDir,
                credentialSource = RegistryBackedSyncCredentialSource(emptyCreds),
            ).run()
            assertEquals(ListenableWorker.Result.success(), idleResult)

            lateinit var stagedSha: String
            TypicaRepository.open(dbPath, blobsDir).use { repo ->
                val coordinator = ShareIngestionCoordinator(repo, baseDir)
                val ingested = coordinator.ingest(
                    ShareIngestionPayload.Audio(
                        bytes = byteArrayOf(1, 2, 3, 4),
                        filename = "memo.m4a",
                        mimeType = "audio/m4a",
                        notes = null,
                    )
                )
                stagedSha = ingested.stagedBlob!!.sha256
            }

            val missingEndpointResult = ShareUploadRunner(
                dbPath = dbPath,
                blobsDir = blobsDir,
                storageBaseDir = baseDir,
                credentialSource = RegistryBackedSyncCredentialSource(emptyCreds),
            ).run()
            assertEquals(ListenableWorker.Result.retry(), missingEndpointResult)

            TypicaRepository.open(dbPath, blobsDir).use { repo ->
                repo.configureSync("https://api.typica.dev/", null)
                assertEquals("https://api.typica.dev", repo.getPersistedSyncEndpoint())
            }

            val missingTokenWithPersistedEndpoint = ShareUploadRunner(
                dbPath = dbPath,
                blobsDir = blobsDir,
                storageBaseDir = baseDir,
                credentialSource = RegistryBackedSyncCredentialSource(emptyCreds),
            ).run()
            assertEquals(ListenableWorker.Result.retry(), missingTokenWithPersistedEndpoint)

            val invalidEndpointResult = ShareUploadRunner(
                dbPath = dbPath,
                blobsDir = blobsDir,
                storageBaseDir = baseDir,
                credentialSource = RegistryBackedSyncCredentialSource(emptyCreds),
                endpointOverride = "http://insecure.example.com",
            ).run()
            assertEquals(ListenableWorker.Result.failure(), invalidEndpointResult)

            val tokenOnlyCreds = object : SyncCredentialSource {
                override fun getSyncEndpoint(): String? = null
                override fun getBearerToken(): String = "persisted-token"
            }
            val callOrder = mutableListOf<String>()
            val mockTransport = object : ShareBlobUploadTransport {
                override suspend fun send(
                    method: String,
                    url: String,
                    headers: Map<String, String>,
                    body: ByteArray?,
                ): HttpTransportResponse {
                    callOrder.add("$method $url")
                    return when {
                        url.endsWith("/v1/blobs/presign") -> HttpTransportResponse(
                            statusCode = 200,
                            body = "{\"exists\":false,\"upload_url\":\"https://r2.typica.dev/upload/$stagedSha\"}".toByteArray(),
                        )
                        url.contains("r2.typica.dev/upload") -> HttpTransportResponse(200, ByteArray(0))
                        url.endsWith("/v1/blobs/commit") -> HttpTransportResponse(200, ByteArray(0))
                        else -> HttpTransportResponse(500, ByteArray(0))
                    }
                }
            }
            var syncedEndpoint: String? = null
            val recoveredResult = ShareUploadRunner(
                dbPath = dbPath,
                blobsDir = blobsDir,
                storageBaseDir = baseDir,
                credentialSource = RegistryBackedSyncCredentialSource(tokenOnlyCreds),
                transport = mockTransport,
                syncHandler = { _, endpoint, _ -> syncedEndpoint = endpoint },
            ).run()
            assertEquals(ListenableWorker.Result.success(), recoveredResult)
            assertEquals("https://api.typica.dev", syncedEndpoint)
            assertEquals(
                listOf(
                    "POST https://api.typica.dev/v1/blobs/presign",
                    "PUT https://r2.typica.dev/upload/$stagedSha",
                    "POST https://api.typica.dev/v1/blobs/commit",
                ),
                callOrder,
            )
        } finally {
            ShareUploadAuthRegistry.syncEndpointProvider = prevEndpointProvider
            ShareUploadAuthRegistry.bearerTokenProvider = prevTokenProvider
        }
    }

    @Test
    fun shareIntentLoaderExtractsAttachmentsAndFoldersOnIoDispatcher() = runBlocking {
        val baseDir = tempFolder.newFolder("share-loader")
        val dbPath = File(baseDir, "typica.db").absolutePath
        val blobsDir = File(baseDir, "blobs").absolutePath
        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            repo.createFolder("Inbox Notes")
        }

        val callerThreadId = Thread.currentThread().id
        var extractThreadId: Long? = null
        var foldersThreadId: Long? = null

        val snapshot = ShareIntentSnapshot(
            action = "android.intent.action.SEND",
            subject = "Diagram",
            sharedText = "Captured from browser",
            intentMimeType = "image/png",
            attachments = listOf(
                ShareStreamAttachment(
                    mimeType = "image/png",
                    displayName = "diagram.png",
                    readBytes = { byteArrayOf(1, 2, 3, 4) },
                ),
            ),
        )

        val state = ShareIntentLoader.load(
            ioDispatcher = Dispatchers.IO,
            extract = {
                extractThreadId = Thread.currentThread().id
                ShareIntentLoader.extractPayloads(snapshot)
            },
            loadFolders = {
                foldersThreadId = Thread.currentThread().id
                TypicaRepository.open(dbPath, blobsDir).use { it.listFolders() }
            },
        )

        assertTrue(state is ShareLoadState.Ready)
        val ready = state as ShareLoadState.Ready
        assertTrue(extractThreadId != null && extractThreadId != callerThreadId)
        assertTrue(foldersThreadId != null && foldersThreadId != callerThreadId)
        assertEquals("diagram.png", ready.initialTitle)
        assertEquals(1, ready.payloads.size)
        assertTrue(ready.payloads.single() is ShareIngestionPayload.Image)
        assertEquals(listOf("Inbox Notes"), ready.folders.map { it.name })

        val urlOutcome = ShareIntentLoader.extractPayloads(
            ShareIntentSnapshot(
                action = "android.intent.action.SEND",
                subject = "Spec",
                sharedText = "https://typica.dev/spec",
                intentMimeType = "text/plain",
                attachments = emptyList(),
            )
        )
        assertTrue(urlOutcome.payloads.single() is ShareIngestionPayload.Url)

        val emptyState = ShareIntentLoader.load(
            ioDispatcher = Dispatchers.IO,
            extract = {
                ShareIntentLoader.extractPayloads(
                    ShareIntentSnapshot(
                        action = "android.intent.action.SEND",
                        subject = null,
                        sharedText = "   ",
                        intentMimeType = null,
                        attachments = emptyList(),
                    )
                )
            },
            loadFolders = { emptyList() },
        )
        assertEquals(ShareLoadState.Empty, emptyState)

        val errorState = ShareIntentLoader.load(
            ioDispatcher = Dispatchers.IO,
            extract = {
                ShareIntentLoader.extractPayloads(
                    ShareIntentSnapshot(
                        action = "android.intent.action.SEND",
                        subject = null,
                        sharedText = null,
                        intentMimeType = "application/octet-stream",
                        attachments = listOf(
                            ShareStreamAttachment(
                                mimeType = "application/octet-stream",
                                displayName = "huge.bin",
                                readBytes = {
                                    throw IllegalArgumentException("Shared file exceeds 64 MB staging limit")
                                },
                            ),
                        ),
                    )
                )
            },
            loadFolders = { emptyList() },
        )
        assertTrue(errorState is ShareLoadState.Error)
        assertEquals(
            "Shared file exceeds 64 MB staging limit",
            (errorState as ShareLoadState.Error).message,
        )
    }

    @Test
    fun sharePinGateBlocksFolderListingAndSavingUntilPinOrBiometricVerification() = runBlocking {
        val baseDir = tempFolder.newFolder("share-pin-gate")
        val dbPath = File(baseDir, "typica.db").absolutePath
        val blobsDir = File(baseDir, "blobs").absolutePath
        val rateLimitStore = FilePinRateLimitStore(File(baseDir, "pin-rate-limit"))
        val clockMs = AtomicLong(1_700_000_000_000L)

        lateinit var privateFolderId: String
        TypicaRepository.open(
            dbPath = dbPath,
            blobsDir = blobsDir,
            pinRateLimitStore = rateLimitStore,
            nowMs = { clockMs.get() },
        ).use { seeder ->
            privateFolderId = seeder.createFolder("Private Notes").id
            seeder.setLocalPin("246810")
        }

        val delegate = RepositoryShareWorkspaceAccess(
            dbPath = dbPath,
            blobsDir = blobsDir,
            storageBaseDir = baseDir,
            pinRateLimitStore = rateLimitStore,
            nowMs = { clockMs.get() },
        )
        var listFoldersCalls = 0
        var savePayloadsCalls = 0
        val spyAccess = object : ShareWorkspaceAccess by delegate {
            override fun listFolders(): List<FfiFolder> {
                listFoldersCalls += 1
                return delegate.listFolders()
            }

            override fun savePayloads(
                payloads: List<ShareIngestionPayload>,
                titleOverride: String?,
                folderId: String?,
                tagNames: List<String>,
            ): List<ShareIngestionResult> {
                savePayloadsCalls += 1
                return delegate.savePayloads(payloads, titleOverride, folderId, tagNames)
            }
        }

        val bioEvaluator = object : TypicaBiometricEvaluating {
            var available = true
            var result = false
            var calls = 0

            override fun canEvaluateBiometrics(): Boolean = available

            override suspend fun evaluateBiometrics(title: String, subtitle: String): Boolean {
                calls += 1
                return result
            }
        }

        val payloadSnapshot = ShareIntentSnapshot(
            action = "android.intent.action.SEND",
            subject = "Secret Clip",
            sharedText = "Sensitive shared text",
            intentMimeType = "text/plain",
            attachments = emptyList(),
        )
        var extractCalls = 0
        val gate = SharePinGate(
            workspace = spyAccess,
            biometrics = bioEvaluator,
            biometricAppUnlockEnabled = true,
            ioDispatcher = Dispatchers.IO,
        )

        val initial = gate.load {
            extractCalls += 1
            ShareIntentLoader.extractPayloads(payloadSnapshot)
        }
        assertTrue(initial is ShareLoadState.Locked)
        assertTrue((initial as ShareLoadState.Locked).canUseBiometrics)
        assertFalse(gate.isUnlocked)
        assertEquals(0, extractCalls)
        assertEquals(0, listFoldersCalls)
        assertEquals(0, savePayloadsCalls)

        try {
            gate.savePayloads(
                payloads = listOf(ShareIngestionPayload.Text("Sensitive shared text", "Secret Clip")),
                titleOverride = "Secret Clip",
                folderId = privateFolderId,
                tagNames = listOf("inbox"),
            )
            fail("Expected savePayloads to fail while SharePinGate is locked")
        } catch (_: IllegalStateException) {
        }
        assertEquals(0, savePayloadsCalls)

        for (attempt in 1..4) {
            val failed = gate.unlockWithPin("000000")
            assertNotNull(failed)
            assertEquals(attempt, failed!!.failedAttempts)
            assertEquals(0, failed.lockoutRemainingSeconds)
            assertFalse(gate.isUnlocked)
        }

        val lockedOut = gate.unlockWithPin("000000")
        assertNotNull(lockedOut)
        assertEquals(5, lockedOut!!.failedAttempts)
        assertEquals(5, lockedOut.lockoutRemainingSeconds)
        assertFalse(gate.isUnlocked)

        val reopenedGate = SharePinGate(
            workspace = spyAccess,
            biometrics = bioEvaluator,
            biometricAppUnlockEnabled = true,
            ioDispatcher = Dispatchers.IO,
        )
        val reopenedInitial = reopenedGate.load {
            extractCalls += 1
            ShareIntentLoader.extractPayloads(payloadSnapshot)
        }
        assertTrue(reopenedInitial is ShareLoadState.Locked)
        assertEquals(5, (reopenedInitial as ShareLoadState.Locked).failedAttempts)
        assertEquals(5, reopenedInitial.lockoutRemainingSeconds)
        assertEquals(0, listFoldersCalls)

        val rejectedDuringLockout = reopenedGate.unlockWithPin("246810")
        assertNotNull(rejectedDuringLockout)
        assertEquals(5, rejectedDuringLockout!!.lockoutRemainingSeconds)
        assertFalse(reopenedGate.isUnlocked)

        val disabledBioGate = SharePinGate(
            workspace = spyAccess,
            biometrics = bioEvaluator,
            biometricAppUnlockEnabled = false,
            ioDispatcher = Dispatchers.IO,
        )
        val disabledBioLoad = disabledBioGate.load { ShareIntentLoader.extractPayloads(payloadSnapshot) }
        assertFalse((disabledBioLoad as ShareLoadState.Locked).canUseBiometrics)
        assertNotNull(disabledBioGate.unlockWithBiometrics())
        assertEquals(0, bioEvaluator.calls)

        val cancelledBio = reopenedGate.unlockWithBiometrics()
        assertNotNull(cancelledBio)
        assertEquals(1, bioEvaluator.calls)
        assertFalse(reopenedGate.isUnlocked)

        bioEvaluator.result = true
        assertNull(reopenedGate.unlockWithBiometrics())
        assertEquals(2, bioEvaluator.calls)
        assertTrue(reopenedGate.isUnlocked)
        assertEquals(0, spyAccess.pinFailedAttempts())
        assertEquals(0, spyAccess.pinLockoutRemainingSeconds())

        val readyAfterBio = reopenedGate.load {
            extractCalls += 1
            ShareIntentLoader.extractPayloads(payloadSnapshot)
        }
        assertTrue(readyAfterBio is ShareLoadState.Ready)
        val ready = readyAfterBio as ShareLoadState.Ready
        assertEquals(1, extractCalls)
        assertEquals(1, listFoldersCalls)
        assertEquals(listOf("Private Notes"), ready.folders.map { it.name })

        val savedAfterBio = reopenedGate.savePayloads(
            payloads = ready.payloads,
            titleOverride = "Unlocked Save",
            folderId = privateFolderId,
            tagNames = listOf("shared"),
        )
        assertEquals(1, savePayloadsCalls)
        assertEquals(1, savedAfterBio.size)

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            val items = repo.listItems(folderId = privateFolderId)
            assertEquals(listOf("Unlocked Save"), items.map { it.title })
        }

        val pinGateAfterBio = SharePinGate(
            workspace = spyAccess,
            biometrics = null,
            biometricAppUnlockEnabled = false,
            ioDispatcher = Dispatchers.IO,
        )
        repeat(5) {
            assertNotNull(pinGateAfterBio.unlockWithPin("999999"))
        }
        assertEquals(5, pinGateAfterBio.unlockWithPin("246810")!!.lockoutRemainingSeconds)
        clockMs.addAndGet(5_000L)
        assertNull(pinGateAfterBio.unlockWithPin("246810"))
        assertTrue(pinGateAfterBio.isUnlocked)
        assertEquals(0, spyAccess.pinFailedAttempts())
        val readyAfterPin = pinGateAfterBio.load { ShareIntentLoader.extractPayloads(payloadSnapshot) }
        assertTrue(readyAfterPin is ShareLoadState.Ready)
        pinGateAfterPin as ShareLoadState.Ready
        pinGateAfterBio.savePayloads(
            payloads = readyAfterPin.payloads,
            titleOverride = "Pin Save",
            folderId = privateFolderId,
            tagNames = emptyList(),
        )
        assertEquals(2, savePayloadsCalls)
    }

    @Test
    fun sharePinGateAllowsImmediateAccessWhenNoPinConfigured() = runBlocking {
        val baseDir = tempFolder.newFolder("share-no-pin")
        val dbPath = File(baseDir, "typica.db").absolutePath
        val blobsDir = File(baseDir, "blobs").absolutePath
        val rateLimitStore = FilePinRateLimitStore(File(baseDir, "pin-rate-limit"))

        TypicaRepository.open(dbPath, blobsDir, pinRateLimitStore = rateLimitStore).use { repo ->
            repo.createFolder("Inbox Notes")
        }

        val gate = SharePinGate(
            workspace = RepositoryShareWorkspaceAccess(
                dbPath = dbPath,
                blobsDir = blobsDir,
                storageBaseDir = baseDir,
                pinRateLimitStore = rateLimitStore,
            ),
            biometrics = null,
            biometricAppUnlockEnabled = false,
            ioDispatcher = Dispatchers.IO,
        )

        val state = gate.load {
            ShareIntentLoader.extractPayloads(
                ShareIntentSnapshot(
                    action = "android.intent.action.SEND",
                    subject = "Quick Note",
                    sharedText = "Unprotected workspace note",
                    intentMimeType = "text/plain",
                    attachments = emptyList(),
                )
            )
        }
        assertTrue(gate.isUnlocked)
        assertTrue(state is ShareLoadState.Ready)
        val ready = state as ShareLoadState.Ready
        assertEquals(listOf("Inbox Notes"), ready.folders.map { it.name })

        val saved = gate.savePayloads(
            payloads = ready.payloads,
            titleOverride = "Quick Note",
            folderId = null,
            tagNames = emptyList(),
        )
        assertEquals(1, saved.size)
        assertEquals("Quick Note", saved.single().item.item.title)
    }
}

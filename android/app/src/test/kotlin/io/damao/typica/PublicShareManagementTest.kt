package io.damao.typica

import io.damao.typica.auth.InMemoryAuthMetadataStore
import io.damao.typica.auth.InMemorySecretStore
import io.damao.typica.auth.InMemoryVaultBiometricProtector
import io.damao.typica.auth.PasskeyAuthorizer
import io.damao.typica.auth.TypicaAuthApiClient
import io.damao.typica.auth.TypicaAuthStore
import io.damao.typica.auth.TypicaBiometricEvaluating
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import io.damao.typica.share.CreatePublicShareRequest
import io.damao.typica.share.HttpTransport
import io.damao.typica.share.HttpTransportResponse
import io.damao.typica.share.PublicShareController
import io.damao.typica.share.ShareClipboardWriter
import io.damao.typica.share.ShareExpiryPreset
import io.damao.typica.share.ShareFlowException
import io.damao.typica.share.TypicaShareApiClient
import io.damao.typica.state.TypicaWorkspaceState
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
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
import uniffi.typica_ffi.FfiEncryptionMode
import java.io.IOException
import java.net.URI
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

private class ShareAsyncGate {
    private val arrived = CompletableDeferred<Unit>()
    private val release = CompletableDeferred<Unit>()

    suspend fun signalArrivalAndWaitForRelease() {
        arrived.complete(Unit)
        release.await()
    }

    suspend fun waitForArrival() {
        arrived.await()
    }

    fun release() {
        release.complete(Unit)
    }
}

private data class RecordedShareRequest(
    val method: String,
    val url: String,
    val headers: Map<String, String>,
    val bodyText: String?,
)

private class MockShareHttpTransport(
    initialHandler: suspend (RecordedShareRequest) -> HttpTransportResponse,
) : HttpTransport {
    private val handlerRef = AtomicReference(initialHandler)
    val requests = CopyOnWriteArrayList<RecordedShareRequest>()

    fun setHandler(next: suspend (RecordedShareRequest) -> HttpTransportResponse) {
        handlerRef.set(next)
    }

    override suspend fun send(
        method: String,
        url: String,
        headers: Map<String, String>,
        body: ByteArray?,
    ): HttpTransportResponse {
        val req = RecordedShareRequest(
            method = method,
            url = url,
            headers = headers,
            bodyText = body?.toString(Charsets.UTF_8),
        )
        requests.add(req)
        return handlerRef.get().invoke(req)
    }
}

private class MockShareClipboardWriter : ShareClipboardWriter {
    val copied = mutableListOf<String>()

    override fun copyText(text: String) {
        copied.add(text)
    }
}

private class NoopBiometrics : TypicaBiometricEvaluating {
    override fun canEvaluateBiometrics(): Boolean = false
    override suspend fun evaluateBiometrics(title: String, subtitle: String): Boolean = false
}

private class NoopPasskeyAuthorizer : PasskeyAuthorizer {
    override suspend fun createPasskey(requestJson: String): String = error("unused")
    override suspend fun getPasskey(requestJson: String): String = error("unused")
}

class PublicShareManagementTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun shareApiClientValidatesEndpointsAndEncodesListCreateRevokeRequests() = runBlocking {
        val endpoint = URI("https://notes.example.com")
        val token = "tok_share_owner_123"
        val nowMs = 1_735_650_000_000L

        val transport = MockShareHttpTransport { req ->
            when {
                req.method == "GET" && req.url == "https://notes.example.com/v1/shares?item_id=01ITEMXYZ" -> {
                    assertEquals("Bearer $token", req.headers["Authorization"])
                    assertEquals("application/json", req.headers["Accept"])
                    val payload = """
                        {
                          "shares": [
                            {
                              "slug": "active-1",
                              "item_id": "01ITEMXYZ",
                              "has_password": false,
                              "expires_at": ${nowMs + 86_400_000L},
                              "allow_download": true,
                              "created_at": 1735603200000,
                              "revoked_at": null,
                              "share_url": "/s/active-1"
                            },
                            {
                              "slug": "revoked-1",
                              "item_id": "01ITEMXYZ",
                              "has_password": true,
                              "expires_at": null,
                              "allow_download": false,
                              "created_at": 1735603100000,
                              "revoked_at": 1735603150000,
                              "share_url": "/s/revoked-1"
                            },
                            {
                              "slug": "expired-1",
                              "item_id": "01ITEMXYZ",
                              "has_password": false,
                              "expires_at": ${nowMs - 60_000L},
                              "allow_download": true,
                              "created_at": 1735603000000,
                              "revoked_at": null,
                              "share_url": "/s/expired-1"
                            }
                          ]
                        }
                    """.trimIndent()
                    HttpTransportResponse(200, payload.toByteArray(Charsets.UTF_8))
                }
                req.method == "POST" && req.url == "https://notes.example.com/v1/shares" -> {
                    assertEquals("Bearer $token", req.headers["Authorization"])
                    assertEquals("application/json", req.headers["Content-Type"])
                    val parsed = TypicaJsonCodec.parseObjectOrNull(req.bodyText!!)!!
                    assertEquals("01ITEMABC", TypicaJsonCodec.asString(parsed["item_id"]))
                    assertEquals("custom-slug-1", TypicaJsonCodec.asString(parsed["slug"]))
                    assertEquals("s3cr3t", TypicaJsonCodec.asString(parsed["password"]))
                    assertEquals(3600L, TypicaJsonCodec.asLong(parsed["expires_in_seconds"]))
                    assertEquals(false, TypicaJsonCodec.asBoolean(parsed["allow_download"]))
                    val payload = """
                        {
                          "slug": "custom-slug-1",
                          "item_id": "01ITEMABC",
                          "has_password": true,
                          "expires_at": 1735689600000,
                          "allow_download": false,
                          "created_at": 1735603200000,
                          "revoked_at": null,
                          "share_url": "/s/custom-slug-1"
                        }
                    """.trimIndent()
                    HttpTransportResponse(201, payload.toByteArray(Charsets.UTF_8))
                }
                req.method == "DELETE" && req.url == "https://notes.example.com/v1/shares/slug_123" -> {
                    assertEquals("Bearer $token", req.headers["Authorization"])
                    HttpTransportResponse(
                        200,
                        "{\"ok\":true,\"slug\":\"slug_123\",\"revoked_at\":1735609999000}".toByteArray(Charsets.UTF_8),
                    )
                }
                else -> HttpTransportResponse(404, "{\"error\":\"not found\"}".toByteArray(Charsets.UTF_8))
            }
        }

        val client = TypicaShareApiClient(transport)

        val listed = client.listShares(endpoint, token, itemId = "01ITEMXYZ")
        assertEquals(3, listed.size)
        assertTrue(listed[0].isActive(nowMs))
        assertFalse(listed[1].isActive(nowMs))
        assertTrue(listed[1].isRevoked)
        assertFalse(listed[2].isActive(nowMs))
        assertTrue(listed[2].isExpired(nowMs))
        assertEquals("https://notes.example.com/s/active-1", listed[0].resolvedUrl(endpoint))

        val created = client.createShare(
            endpoint = endpoint,
            token = token,
            request = CreatePublicShareRequest(
                itemId = "01ITEMABC",
                slug = "custom-slug-1",
                password = "s3cr3t",
                expiresInSeconds = 3600,
                allowDownload = false,
            ),
            encryptionMode = FfiEncryptionMode.NONE,
        )
        assertEquals("custom-slug-1", created.slug)
        assertTrue(created.hasPassword)
        assertFalse(created.allowDownload)
        assertEquals("https://notes.example.com/s/custom-slug-1", created.resolvedUrl(endpoint))

        val revoked = client.revokeShare(endpoint, token, slug = "slug_123")
        assertTrue(revoked.ok)
        assertEquals("slug_123", revoked.slug)
        assertEquals(1_735_609_999_000L, revoked.revokedAt)

        try {
            client.listShares(URI("http://notes.example.com"), token, itemId = "01ITEMXYZ")
            fail("Expected InvalidEndpoint for remote cleartext http://")
        } catch (_: ShareFlowException.InvalidEndpoint) {
        }

        try {
            client.createShare(
                endpoint = endpoint,
                token = token,
                request = CreatePublicShareRequest(itemId = "01ITEMABC", slug = "bad slug!"),
            )
            fail("Expected InvalidInput for invalid slug")
        } catch (_: ShareFlowException.InvalidInput) {
        }

        try {
            client.createShare(
                endpoint = endpoint,
                token = token,
                request = CreatePublicShareRequest(itemId = "01VAULT"),
                encryptionMode = FfiEncryptionMode.E2EE_V1,
            )
            fail("Expected VaultItemNotShareable for e2ee_v1")
        } catch (_: ShareFlowException.VaultItemNotShareable) {
        }

        assertEquals(3, transport.requests.size)
    }

    @Test
    fun shareApiClientMapsOfflineAndHttpErrorsAndOmitsEmptyOptionalFields() = runBlocking {
        val endpoint = URI("http://127.0.0.1:8787")
        val token = "tok_local"
        val transport = MockShareHttpTransport { req ->
            val parsed = TypicaJsonCodec.parseObjectOrNull(req.bodyText!!)!!
            assertEquals("01ITEMDEFAULT", TypicaJsonCodec.asString(parsed["item_id"]))
            assertFalse(parsed.containsKey("slug"))
            assertFalse(parsed.containsKey("password"))
            assertFalse(parsed.containsKey("expires_in_seconds"))
            assertFalse(parsed.containsKey("expires_at"))
            assertEquals(true, TypicaJsonCodec.asBoolean(parsed["allow_download"]))
            HttpTransportResponse(
                201,
                "{\"slug\":\"autoSlug99\",\"item_id\":\"01ITEMDEFAULT\",\"has_password\":false,\"expires_at\":null,\"allow_download\":true,\"created_at\":1735603200000,\"revoked_at\":null,\"share_url\":\"/s/autoSlug99\"}".toByteArray(),
            )
        }
        val client = TypicaShareApiClient(transport)
        val created = client.createShare(
            endpoint = endpoint,
            token = token,
            request = CreatePublicShareRequest(itemId = "01ITEMDEFAULT", slug = "   ", password = ""),
        )
        assertEquals("autoSlug99", created.slug)
        assertEquals("http://127.0.0.1:8787/s/autoSlug99", created.resolvedUrl(endpoint))

        transport.setHandler {
            HttpTransportResponse(409, "{\"error\":\"Share slug already exists\"}".toByteArray())
        }
        try {
            client.createShare(
                endpoint = endpoint,
                token = token,
                request = CreatePublicShareRequest(itemId = "01ITEMDEFAULT", slug = "taken-slug"),
            )
            fail("Expected HttpError 409")
        } catch (err: ShareFlowException.HttpError) {
            assertEquals(409, err.status)
            assertTrue(err.message!!.contains("Share slug already exists"))
        }

        transport.setHandler { throw IOException("Network unreachable") }
        try {
            client.listShares(endpoint, token, itemId = "01ITEMDEFAULT")
            fail("Expected OfflineOrUnreachable")
        } catch (err: ShareFlowException.OfflineOrUnreachable) {
            assertTrue(err.message!!.contains("Network unreachable"))
        }
    }

    @Test
    fun shareControllerRejectsE2eeVaultItemsLocallyAndHandlesLifecycleAndCopy() = runBlocking {
        val blobsDir = tempFolder.newFolder("share-ctrl-blobs").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val workspaceState = TypicaWorkspaceState(repo)
            workspaceState.bootstrapColdStart()

            val publicNote = workspaceState.createNote(title = "Public Note", content = "Hello world")!!
            workspaceState.setupVault("vault-secret-passphrase")
            val vaultFolder = workspaceState.createFolder("Vault", isVault = true)!!
            val vaultNote = workspaceState.createNote(
                title = "Vault Note",
                content = "Top secret",
                folderId = vaultFolder.id,
                encrypt = true,
            )!!

            val clockMs = AtomicLong(1_735_650_000_000L)
            val transport = MockShareHttpTransport { req ->
                when {
                    req.method == "GET" && req.url == "https://notes.example.com/v1/shares?item_id=${publicNote.item.id}" -> {
                        val payload = """
                            {
                              "shares": [
                                {
                                  "slug": "existing-1",
                                  "item_id": "${publicNote.item.id}",
                                  "has_password": false,
                                  "expires_at": null,
                                  "allow_download": true,
                                  "created_at": 1735603200000,
                                  "revoked_at": null,
                                  "share_url": "/s/existing-1"
                                },
                                {
                                  "slug": "revoked-old",
                                  "item_id": "${publicNote.item.id}",
                                  "has_password": false,
                                  "expires_at": null,
                                  "allow_download": true,
                                  "created_at": 1735603100000,
                                  "revoked_at": 1735603150000,
                                  "share_url": "/s/revoked-old"
                                }
                              ]
                            }
                        """.trimIndent()
                        HttpTransportResponse(200, payload.toByteArray())
                    }
                    req.method == "POST" && req.url == "https://notes.example.com/v1/shares" -> {
                        val parsed = TypicaJsonCodec.parseObjectOrNull(req.bodyText!!)!!
                        assertEquals("new-slug-7", TypicaJsonCodec.asString(parsed["slug"]))
                        assertEquals("pw1234", TypicaJsonCodec.asString(parsed["password"]))
                        assertEquals(86_400L, TypicaJsonCodec.asLong(parsed["expires_in_seconds"]))
                        assertEquals(false, TypicaJsonCodec.asBoolean(parsed["allow_download"]))
                        val payload = """
                            {
                              "slug": "new-slug-7",
                              "item_id": "${publicNote.item.id}",
                              "has_password": true,
                              "expires_at": ${clockMs.get() + 86_400_000L},
                              "allow_download": false,
                              "created_at": 1735603300000,
                              "revoked_at": null,
                              "share_url": "/s/new-slug-7"
                            }
                        """.trimIndent()
                        HttpTransportResponse(201, payload.toByteArray())
                    }
                    req.method == "DELETE" && req.url == "https://notes.example.com/v1/shares/new-slug-7" -> {
                        HttpTransportResponse(200, "{\"ok\":true,\"slug\":\"new-slug-7\",\"revoked_at\":1735603400000}".toByteArray())
                    }
                    else -> HttpTransportResponse(404, "{}".toByteArray())
                }
            }

            val secretStore = InMemorySecretStore()
            val metadataStore = InMemoryAuthMetadataStore()
            val biometrics = NoopBiometrics()
            val authStore = TypicaAuthStore(
                workspaceState = workspaceState,
                secretStore = secretStore,
                metadataStore = metadataStore,
                biometrics = biometrics,
                vaultProtector = InMemoryVaultBiometricProtector(biometrics, secretStore),
                passkeyAuthorizer = NoopPasskeyAuthorizer(),
                apiClient = TypicaAuthApiClient(),
            )

            val clipboard = MockShareClipboardWriter()
            val preSyncCount = AtomicInteger(0)
            val controller = PublicShareController(
                apiClient = TypicaShareApiClient(transport),
                clipboardWriter = clipboard,
                preShareSync = { preSyncCount.incrementAndGet() },
                nowMs = { clockMs.get() },
            )

            controller.loadShares(publicNote.item, authStore)
            assertTrue(controller.state.value.activeShares.isEmpty())
            assertEquals(ShareFlowException.NotSignedIn().message, controller.state.value.errorMessage)
            assertTrue(transport.requests.isEmpty())

            authStore.configureManualPat("https://notes.example.com/", "pat_share_1")

            controller.loadShares(publicNote.item, authStore)
            assertNull(controller.state.value.errorMessage)
            assertFalse(controller.state.value.isVaultBlocked)
            assertEquals(listOf("existing-1"), controller.state.value.activeShares.map { it.slug })

            controller.updateCustomSlug("new-slug-7")
            controller.updatePassword("pw1234")
            controller.updateExpiryPreset(ShareExpiryPreset.TWENTY_FOUR_HOURS)
            controller.updateAllowDownload(false)
            val created = controller.createShare(publicNote.item, authStore)
            assertNotNull(created)
            assertEquals(1, preSyncCount.get())
            assertEquals("new-slug-7", created!!.slug)
            assertEquals(listOf("new-slug-7", "existing-1"), controller.state.value.activeShares.map { it.slug })
            assertEquals("", controller.state.value.customSlug)
            assertEquals("", controller.state.value.password)

            controller.copyShareLink(created, authStore)
            assertEquals(listOf("https://notes.example.com/s/new-slug-7"), clipboard.copied)
            assertEquals("https://notes.example.com/s/new-slug-7", controller.state.value.lastCopiedShareUrl)

            val revoked = controller.revokeShare("new-slug-7", authStore)
            assertTrue(revoked)
            assertEquals(listOf("existing-1"), controller.state.value.activeShares.map { it.slug })

            val requestsBeforeVault = transport.requests.size
            controller.loadShares(vaultNote.item, authStore)
            assertTrue(controller.state.value.isVaultBlocked)
            assertTrue(controller.state.value.activeShares.isEmpty())
            assertEquals(ShareFlowException.VaultItemNotShareable().message, controller.state.value.errorMessage)
            assertEquals(requestsBeforeVault, transport.requests.size)

            val vaultCreateResult = controller.createShare(vaultNote.item, authStore)
            assertNull(vaultCreateResult)
            assertTrue(controller.state.value.isVaultBlocked)
            assertEquals(ShareFlowException.VaultItemNotShareable().message, controller.state.value.errorMessage)
            assertEquals(requestsBeforeVault, transport.requests.size)
            assertEquals(1, preSyncCount.get())

            workspaceState.close()
        }
    }

    @Test
    fun shareControllerTracksPerSlugRevokesConcurrentlyWithoutDroppingErrorsOrSiblingState() = runBlocking {
        val blobsDir = tempFolder.newFolder("share-concurrent-revoke").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val workspaceState = TypicaWorkspaceState(repo)
            workspaceState.bootstrapColdStart()
            val note = workspaceState.createNote(title = "Multi Share Note", content = "Body")!!

            val gateAlpha = ShareAsyncGate()
            val gateBeta = ShareAsyncGate()
            val gateGamma = ShareAsyncGate()
            val gateDelta = ShareAsyncGate()

            val transport = MockShareHttpTransport { req ->
                when {
                    req.method == "GET" && req.url.contains("/v1/shares") -> {
                        val payload = """
                            {
                              "shares": [
                                {"slug":"slug-alpha","item_id":"${note.item.id}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603100000,"revoked_at":null,"share_url":"/s/slug-alpha"},
                                {"slug":"slug-beta","item_id":"${note.item.id}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603200000,"revoked_at":null,"share_url":"/s/slug-beta"},
                                {"slug":"slug-gamma","item_id":"${note.item.id}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603300000,"revoked_at":null,"share_url":"/s/slug-gamma"},
                                {"slug":"slug-delta","item_id":"${note.item.id}","has_password":false,"expires_at":null,"allow_download":true,"created_at":1735603400000,"revoked_at":null,"share_url":"/s/slug-delta"}
                              ]
                            }
                        """.trimIndent()
                        HttpTransportResponse(200, payload.toByteArray())
                    }
                    req.method == "DELETE" && req.url.endsWith("/v1/shares/slug-alpha") -> {
                        gateAlpha.signalArrivalAndWaitForRelease()
                        HttpTransportResponse(200, "{\"ok\":true,\"slug\":\"slug-alpha\",\"revoked_at\":1735603500000}".toByteArray())
                    }
                    req.method == "DELETE" && req.url.endsWith("/v1/shares/slug-beta") -> {
                        gateBeta.signalArrivalAndWaitForRelease()
                        HttpTransportResponse(200, "{\"ok\":true,\"slug\":\"slug-beta\",\"revoked_at\":1735603501000}".toByteArray())
                    }
                    req.method == "DELETE" && req.url.endsWith("/v1/shares/slug-gamma") -> {
                        gateGamma.signalArrivalAndWaitForRelease()
                        HttpTransportResponse(500, "{\"error\":\"Failed to revoke gamma\"}".toByteArray())
                    }
                    req.method == "DELETE" && req.url.endsWith("/v1/shares/slug-delta") -> {
                        gateDelta.signalArrivalAndWaitForRelease()
                        HttpTransportResponse(200, "{\"ok\":true,\"slug\":\"slug-delta\",\"revoked_at\":1735603502000}".toByteArray())
                    }
                    else -> HttpTransportResponse(404, "{}".toByteArray())
                }
            }

            val endpoint = "https://notes.example.com"
            val token = "pat_revoke_test"
            val controller = PublicShareController(apiClient = TypicaShareApiClient(transport))
            controller.loadShares(note.item, endpoint, token)
            assertEquals(
                listOf("slug-alpha", "slug-beta", "slug-gamma", "slug-delta"),
                controller.state.value.activeShares.map { it.slug },
            )

            val alphaJob = async(Dispatchers.Default) { controller.revokeShare("slug-alpha", endpoint, token) }
            gateAlpha.waitForArrival()
            assertEquals(setOf("slug-alpha"), controller.state.value.revokingSlugs)

            val betaJob = async(Dispatchers.Default) { controller.revokeShare("slug-beta", endpoint, token) }
            gateBeta.waitForArrival()
            assertEquals(setOf("slug-alpha", "slug-beta"), controller.state.value.revokingSlugs)

            gateAlpha.release()
            assertTrue(alphaJob.await())
            assertEquals(listOf("slug-beta", "slug-gamma", "slug-delta"), controller.state.value.activeShares.map { it.slug })
            assertEquals("Revoked share link slug-alpha.", controller.state.value.statusMessage)
            assertNull(controller.state.value.errorMessage)
            assertEquals(setOf("slug-beta"), controller.state.value.revokingSlugs)

            gateBeta.release()
            assertTrue(betaJob.await())
            assertEquals(listOf("slug-gamma", "slug-delta"), controller.state.value.activeShares.map { it.slug })
            assertEquals("Revoked share link slug-beta.", controller.state.value.statusMessage)
            assertTrue(controller.state.value.revokingSlugs.isEmpty())

            val gammaJob = async(Dispatchers.Default) { controller.revokeShare("slug-gamma", endpoint, token) }
            gateGamma.waitForArrival()
            assertEquals(setOf("slug-gamma"), controller.state.value.revokingSlugs)

            val deltaJob = async(Dispatchers.Default) { controller.revokeShare("slug-delta", endpoint, token) }
            gateDelta.waitForArrival()
            assertEquals(setOf("slug-gamma", "slug-delta"), controller.state.value.revokingSlugs)

            gateGamma.release()
            assertFalse(gammaJob.await())
            assertEquals(listOf("slug-gamma", "slug-delta"), controller.state.value.activeShares.map { it.slug })
            assertTrue(controller.state.value.errorMessage!!.contains("Failed to revoke gamma"))
            assertEquals(setOf("slug-delta"), controller.state.value.revokingSlugs)

            gateDelta.release()
            assertTrue(deltaJob.await())
            assertEquals(listOf("slug-gamma"), controller.state.value.activeShares.map { it.slug })
            assertEquals("Revoked share link slug-delta.", controller.state.value.statusMessage)
            assertTrue(controller.state.value.revokingSlugs.isEmpty())

            workspaceState.close()
        }
    }

    @Test
    fun shareControllerIgnoresStaleInFlightCallbacksAfterItemChangeOrMutation() = runBlocking {
        val blobsDir = tempFolder.newFolder("share-stale-callbacks").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val workspaceState = TypicaWorkspaceState(repo)
            workspaceState.bootstrapColdStart()
            val itemA = workspaceState.createNote(title = "Item A", content = "Alpha")!!
            val itemB = workspaceState.createNote(title = "Item B", content = "Beta")!!

            val loadGateA = ShareAsyncGate()
            val loadGateB = ShareAsyncGate()
            val failLoadGateA = ShareAsyncGate()
            val failLoadGateB = ShareAsyncGate()
            val createGateA = ShareAsyncGate()
            val revokeGateB = ShareAsyncGate()
            val loadDuringCreateGate = ShareAsyncGate()
            val refreshAfterCreateGate = ShareAsyncGate()
            val loadAttemptA = AtomicInteger(0)
            val loadAttemptB = AtomicInteger(0)

            val transport = MockShareHttpTransport { req ->
                when {
                    req.method == "GET" && req.url.endsWith("item_id=${itemA.item.id}") -> {
                        when (loadAttemptA.incrementAndGet()) {
                            1 -> {
                                loadGateA.signalArrivalAndWaitForRelease()
                                HttpTransportResponse(
                                    200,
                                    "{\"shares\":[{\"slug\":\"stale-a-slug\",\"item_id\":\"${itemA.item.id}\",\"has_password\":false,\"expires_at\":null,\"allow_download\":true,\"created_at\":1735603200000,\"revoked_at\":null,\"share_url\":\"/s/stale-a-slug\"}]}".toByteArray(),
                                )
                            }
                            2 -> {
                                failLoadGateA.signalArrivalAndWaitForRelease()
                                throw IOException("Delayed A failure")
                            }
                            3 -> {
                                loadDuringCreateGate.signalArrivalAndWaitForRelease()
                                HttpTransportResponse(
                                    200,
                                    "{\"shares\":[{\"slug\":\"stale-from-load-1\",\"item_id\":\"${itemA.item.id}\",\"has_password\":false,\"expires_at\":null,\"allow_download\":true,\"created_at\":1735603100000,\"revoked_at\":null,\"share_url\":\"/s/stale-from-load-1\"}]}".toByteArray(),
                                )
                            }
                            else -> {
                                refreshAfterCreateGate.signalArrivalAndWaitForRelease()
                                HttpTransportResponse(
                                    200,
                                    "{\"shares\":[{\"slug\":\"existing-on-server\",\"item_id\":\"${itemA.item.id}\",\"has_password\":false,\"expires_at\":null,\"allow_download\":true,\"created_at\":1735603150000,\"revoked_at\":null,\"share_url\":\"/s/existing-on-server\"},{\"slug\":\"created-during-load\",\"item_id\":\"${itemA.item.id}\",\"has_password\":false,\"expires_at\":null,\"allow_download\":true,\"created_at\":1735603300000,\"revoked_at\":null,\"share_url\":\"/s/created-during-load\"}]}".toByteArray(),
                                )
                            }
                        }
                    }
                    req.method == "GET" && req.url.endsWith("item_id=${itemB.item.id}") -> {
                        if (loadAttemptB.incrementAndGet() == 1) {
                            loadGateB.signalArrivalAndWaitForRelease()
                        } else {
                            failLoadGateB.signalArrivalAndWaitForRelease()
                        }
                        HttpTransportResponse(
                            200,
                            "{\"shares\":[{\"slug\":\"fresh-b-slug\",\"item_id\":\"${itemB.item.id}\",\"has_password\":false,\"expires_at\":null,\"allow_download\":true,\"created_at\":1735603250000,\"revoked_at\":null,\"share_url\":\"/s/fresh-b-slug\"}]}".toByteArray(),
                        )
                    }
                    req.method == "POST" && req.url.endsWith("/v1/shares") -> {
                        val parsed = TypicaJsonCodec.parseObjectOrNull(req.bodyText!!)!!
                        val bodyItemId = TypicaJsonCodec.asString(parsed["item_id"])!!
                        if (loadAttemptA.get() < 3) {
                            createGateA.signalArrivalAndWaitForRelease()
                        }
                        HttpTransportResponse(
                            201,
                            "{\"slug\":\"created-during-load\",\"item_id\":\"$bodyItemId\",\"has_password\":false,\"expires_at\":null,\"allow_download\":true,\"created_at\":1735603300000,\"revoked_at\":null,\"share_url\":\"/s/created-during-load\"}".toByteArray(),
                        )
                    }
                    req.method == "DELETE" && req.url.endsWith("/v1/shares/fresh-b-slug") -> {
                        revokeGateB.signalArrivalAndWaitForRelease()
                        HttpTransportResponse(200, "{\"ok\":true,\"slug\":\"fresh-b-slug\",\"revoked_at\":1735603400000}".toByteArray())
                    }
                    else -> HttpTransportResponse(404, "{}".toByteArray())
                }
            }

            val endpoint = "https://notes.example.com"
            val token = "pat_stale_test"
            val controller = PublicShareController(apiClient = TypicaShareApiClient(transport))

            val loadAJob = async(Dispatchers.Default) { controller.loadShares(itemA.item, endpoint, token) }
            loadGateA.waitForArrival()
            assertTrue(controller.state.value.isLoading)

            controller.resetForItemChange()
            assertFalse(controller.state.value.isLoading)

            val loadBJob = async(Dispatchers.Default) { controller.loadShares(itemB.item, endpoint, token) }
            loadGateB.waitForArrival()
            assertTrue(controller.state.value.isLoading)

            loadGateA.release()
            loadAJob.await()
            assertTrue(controller.state.value.isLoading)
            assertTrue(controller.state.value.activeShares.isEmpty())
            assertNull(controller.state.value.errorMessage)

            loadGateB.release()
            loadBJob.await()
            assertFalse(controller.state.value.isLoading)
            assertEquals(listOf("fresh-b-slug"), controller.state.value.activeShares.map { it.slug })
            assertNull(controller.state.value.errorMessage)

            val failLoadAJob = async(Dispatchers.Default) { controller.loadShares(itemA.item, endpoint, token) }
            failLoadGateA.waitForArrival()

            val loadB2Job = async(Dispatchers.Default) { controller.loadShares(itemB.item, endpoint, token) }
            failLoadGateB.waitForArrival()
            failLoadGateB.release()
            loadB2Job.await()
            assertEquals(listOf("fresh-b-slug"), controller.state.value.activeShares.map { it.slug })
            assertNull(controller.state.value.errorMessage)

            failLoadGateA.release()
            failLoadAJob.await()
            assertEquals(listOf("fresh-b-slug"), controller.state.value.activeShares.map { it.slug })
            assertNull(controller.state.value.errorMessage)

            val createAJob = async(Dispatchers.Default) { controller.createShare(itemA.item, endpoint, token) }
            createGateA.waitForArrival()
            assertTrue(controller.state.value.isSubmitting)

            controller.resetForItemChange()
            assertFalse(controller.state.value.isSubmitting)

            createGateA.release()
            assertNull(createAJob.await())
            assertTrue(controller.state.value.activeShares.isEmpty())
            assertNull(controller.state.value.statusMessage)
            assertNull(controller.state.value.errorMessage)
            assertFalse(controller.state.value.isSubmitting)

            controller.loadShares(itemB.item, endpoint, token)
            val revokeJob = async(Dispatchers.Default) { controller.revokeShare("fresh-b-slug", endpoint, token) }
            revokeGateB.waitForArrival()
            assertEquals(setOf("fresh-b-slug"), controller.state.value.revokingSlugs)

            controller.resetForItemChange()
            assertTrue(controller.state.value.revokingSlugs.isEmpty())

            revokeGateB.release()
            assertFalse(revokeJob.await())
            assertNull(controller.state.value.statusMessage)
            assertNull(controller.state.value.errorMessage)
            assertTrue(controller.state.value.revokingSlugs.isEmpty())

            val staleLoadJob = async(Dispatchers.Default) { controller.loadShares(itemA.item, endpoint, token) }
            loadDuringCreateGate.waitForArrival()
            assertTrue(controller.state.value.isLoading)

            val createDuringLoadJob = async(Dispatchers.Default) { controller.createShare(itemA.item, endpoint, token) }
            refreshAfterCreateGate.waitForArrival()
            assertTrue(controller.state.value.isLoading)
            assertFalse(controller.state.value.isSubmitting)
            assertEquals(listOf("created-during-load"), controller.state.value.activeShares.map { it.slug })
            assertEquals(
                "Share link created: https://notes.example.com/s/created-during-load",
                controller.state.value.statusMessage,
            )

            loadDuringCreateGate.release()
            staleLoadJob.await()
            assertTrue(controller.state.value.isLoading)
            assertEquals(listOf("created-during-load"), controller.state.value.activeShares.map { it.slug })

            refreshAfterCreateGate.release()
            val created = createDuringLoadJob.await()
            assertEquals("created-during-load", created?.slug)
            assertFalse(controller.state.value.isLoading)
            assertNull(controller.state.value.errorMessage)
            assertEquals(
                "Share link created: https://notes.example.com/s/created-during-load",
                controller.state.value.statusMessage,
            )
            assertEquals(
                listOf("existing-on-server", "created-during-load"),
                controller.state.value.activeShares.map { it.slug },
            )

            workspaceState.close()
        }
    }

    @Test
    fun shareControllerReloadsSharesWhenRevokeCompletesDuringInFlightLoadAndFallsBackOnRefreshError() = runBlocking {
        val blobsDir = tempFolder.newFolder("share-reload-during-mutation").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val workspaceState = TypicaWorkspaceState(repo)
            workspaceState.bootstrapColdStart()
            val note = workspaceState.createNote(title = "Reload Note", content = "Content")!!

            val loadDuringRevokeGate = ShareAsyncGate()
            val refreshAfterRevokeGate = ShareAsyncGate()
            val loadBeforeRefreshErrorGate = ShareAsyncGate()
            val getAttempt = AtomicInteger(0)

            val transport = MockShareHttpTransport { req ->
                when {
                    req.method == "GET" && req.url.endsWith("item_id=${note.item.id}") -> {
                        when (getAttempt.incrementAndGet()) {
                            1 -> {
                                loadDuringRevokeGate.signalArrivalAndWaitForRelease()
                                HttpTransportResponse(
                                    200,
                                    "{\"shares\":[{\"slug\":\"target-slug\",\"item_id\":\"${note.item.id}\",\"has_password\":false,\"expires_at\":null,\"allow_download\":true,\"created_at\":1735603000000,\"revoked_at\":null,\"share_url\":\"/s/target-slug\"},{\"slug\":\"stale-only-slug\",\"item_id\":\"${note.item.id}\",\"has_password\":false,\"expires_at\":null,\"allow_download\":true,\"created_at\":1735603050000,\"revoked_at\":null,\"share_url\":\"/s/stale-only-slug\"}]}".toByteArray(),
                                )
                            }
                            2 -> {
                                refreshAfterRevokeGate.signalArrivalAndWaitForRelease()
                                HttpTransportResponse(
                                    200,
                                    "{\"shares\":[{\"slug\":\"server-kept-1\",\"item_id\":\"${note.item.id}\",\"has_password\":false,\"expires_at\":null,\"allow_download\":true,\"created_at\":1735603100000,\"revoked_at\":null,\"share_url\":\"/s/server-kept-1\"},{\"slug\":\"server-added-2\",\"item_id\":\"${note.item.id}\",\"has_password\":false,\"expires_at\":null,\"allow_download\":true,\"created_at\":1735603200000,\"revoked_at\":null,\"share_url\":\"/s/server-added-2\"}]}".toByteArray(),
                                )
                            }
                            3 -> {
                                loadBeforeRefreshErrorGate.signalArrivalAndWaitForRelease()
                                HttpTransportResponse(
                                    200,
                                    "{\"shares\":[{\"slug\":\"stale-before-error\",\"item_id\":\"${note.item.id}\",\"has_password\":false,\"expires_at\":null,\"allow_download\":true,\"created_at\":1735603250000,\"revoked_at\":null,\"share_url\":\"/s/stale-before-error\"}]}".toByteArray(),
                                )
                            }
                            else -> throw IOException("Refresh network timeout")
                        }
                    }
                    req.method == "DELETE" && req.url.endsWith("/v1/shares/target-slug") -> {
                        HttpTransportResponse(
                            200,
                            "{\"ok\":true,\"slug\":\"target-slug\",\"revoked_at\":1735603300000}".toByteArray(),
                        )
                    }
                    req.method == "POST" && req.url.endsWith("/v1/shares") -> {
                        HttpTransportResponse(
                            201,
                            "{\"slug\":\"created-fallback\",\"item_id\":\"${note.item.id}\",\"has_password\":false,\"expires_at\":null,\"allow_download\":true,\"created_at\":1735603400000,\"revoked_at\":null,\"share_url\":\"/s/created-fallback\"}".toByteArray(),
                        )
                    }
                    else -> HttpTransportResponse(404, "{}".toByteArray())
                }
            }

            val endpoint = "https://notes.example.com"
            val token = "pat_reload_test"
            val controller = PublicShareController(apiClient = TypicaShareApiClient(transport))

            val staleLoadDuringRevokeJob = async(Dispatchers.Default) {
                controller.loadShares(note.item, endpoint, token)
            }
            loadDuringRevokeGate.waitForArrival()
            assertTrue(controller.state.value.isLoading)

            val revokeJob = async(Dispatchers.Default) {
                controller.revokeShare("target-slug", endpoint, token)
            }
            refreshAfterRevokeGate.waitForArrival()
            assertTrue(controller.state.value.isLoading)
            assertEquals("Revoked share link target-slug.", controller.state.value.statusMessage)

            loadDuringRevokeGate.release()
            staleLoadDuringRevokeJob.await()
            assertTrue(controller.state.value.isLoading)
            assertTrue(controller.state.value.activeShares.isEmpty())

            refreshAfterRevokeGate.release()
            assertTrue(revokeJob.await())
            assertFalse(controller.state.value.isLoading)
            assertNull(controller.state.value.errorMessage)
            assertEquals("Revoked share link target-slug.", controller.state.value.statusMessage)
            assertEquals(
                listOf("server-kept-1", "server-added-2"),
                controller.state.value.activeShares.map { it.slug },
            )

            val staleLoadBeforeErrorJob = async(Dispatchers.Default) {
                controller.loadShares(note.item, endpoint, token)
            }
            loadBeforeRefreshErrorGate.waitForArrival()
            assertTrue(controller.state.value.isLoading)

            val createdFallback = controller.createShare(note.item, endpoint, token)
            assertEquals("created-fallback", createdFallback?.slug)

            loadBeforeRefreshErrorGate.release()
            staleLoadBeforeErrorJob.await()

            assertFalse(controller.state.value.isLoading)
            assertEquals(
                listOf("created-fallback", "server-kept-1", "server-added-2"),
                controller.state.value.activeShares.map { it.slug },
            )
            assertEquals(
                "Share link created: https://notes.example.com/s/created-fallback",
                controller.state.value.statusMessage,
            )
            assertTrue(controller.state.value.errorMessage!!.contains("Refresh network timeout"))

            workspaceState.close()
        }
    }

    @Test
    fun shareControllerAbortsCreateWhenPreShareSyncFailsAndWorkspaceCommandOpensSheet() = runBlocking {
        val blobsDir = tempFolder.newFolder("share-workspace-cmd").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val workspaceState = TypicaWorkspaceState(repo)
            workspaceState.bootstrapColdStart()

            val note = workspaceState.createNote(title = "Sync Note", content = "Body")!!
            val transport = MockShareHttpTransport {
                throw AssertionError("Transport should not be called when preShareSync fails")
            }

            val controller = PublicShareController(
                apiClient = TypicaShareApiClient(transport),
                preShareSync = { throw ShareFlowException.SyncFailed("Local changes are pending") },
            )
            val aborted = controller.createShare(note.item, "https://notes.example.com", "tok_1")
            assertNull(aborted)
            assertTrue(controller.state.value.errorMessage!!.contains("Local changes are pending"))
            assertTrue(transport.requests.isEmpty())

            workspaceState.selectItem(note.item.id)
            assertFalse(workspaceState.uiState.value.isShareSheetVisible)
            workspaceState.openCommandPalette()
            workspaceState.dispatchCommand("item.share")
            assertTrue(workspaceState.uiState.value.isShareSheetVisible)
            assertFalse(workspaceState.uiState.value.isCommandPaletteVisible)

            workspaceState.closeShareSheet()
            assertFalse(workspaceState.uiState.value.isShareSheetVisible)

            workspaceState.dispatchCommand("item.share")
            assertTrue(workspaceState.uiState.value.isShareSheetVisible)
            workspaceState.setLocalPin("246810")
            workspaceState.lockApp()
            assertFalse(workspaceState.uiState.value.isShareSheetVisible)
            workspaceState.dispatchCommand("item.share")
            assertFalse(workspaceState.uiState.value.isShareSheetVisible)

            workspaceState.close()
        }
    }
}

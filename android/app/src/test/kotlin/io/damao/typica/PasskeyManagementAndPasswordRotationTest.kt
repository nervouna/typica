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
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import io.damao.typica.share.HttpTransportResponse
import io.damao.typica.state.TypicaWorkspaceState
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.runBlocking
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
import java.io.ByteArrayOutputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.URI
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

private class PasskeyAsyncGate {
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

private data class RecordedPasskeyAuthRequest(
    val method: String,
    val url: String,
    val headers: Map<String, String>,
    val bodyText: String?,
)

private class MockPasskeyAuthHttpTransport(
    initialHandler: suspend (RecordedPasskeyAuthRequest) -> HttpTransportResponse,
) : AuthHttpTransport {
    private val handlerRef = AtomicReference(initialHandler)
    val requests = CopyOnWriteArrayList<RecordedPasskeyAuthRequest>()

    fun setHandler(next: suspend (RecordedPasskeyAuthRequest) -> HttpTransportResponse) {
        handlerRef.set(next)
    }

    override suspend fun send(
        method: String,
        url: String,
        headers: Map<String, String>,
        body: ByteArray?,
    ): HttpTransportResponse {
        val req = RecordedPasskeyAuthRequest(
            method = method,
            url = url,
            headers = headers,
            bodyText = body?.toString(Charsets.UTF_8),
        )
        requests.add(req)
        return handlerRef.get().invoke(req)
    }
}

private class StubPasskeyBiometrics : TypicaBiometricEvaluating {
    override fun canEvaluateBiometrics(): Boolean = false
    override suspend fun evaluateBiometrics(title: String, subtitle: String): Boolean = false
}

private class StubPasskeyAuthorizer : PasskeyAuthorizer {
    override suspend fun createPasskey(requestJson: String): String = error("unused")
    override suspend fun getPasskey(requestJson: String): String = error("unused")
}

class PasskeyManagementAndPasswordRotationTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun passkeyListAndRevokeUrlEncodingStateUpdatesEndpointSwitchLockAndLogoutReset() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-passkey-mgmt").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val workspaceState = TypicaWorkspaceState(repo)
            workspaceState.bootstrapColdStart()

            val secretStore = InMemorySecretStore()
            val metadataStore = InMemoryAuthMetadataStore()
            val biometrics = StubPasskeyBiometrics()
            val vaultProtector = InMemoryVaultBiometricProtector(biometrics, secretStore)
            val transport = MockPasskeyAuthHttpTransport { req ->
                when {
                    req.url == "https://notes.example.com/v1/auth/passkeys" && req.method == "GET" ->
                        HttpTransportResponse(
                            200,
                            """
                            {"passkeys":[
                              {"credential_id":"cred/alpha+1","device_name":"Pixel 9 Passkey","transports":["internal"],"created_at":1700000000000,"last_used_at":1700000500000},
                              {"credential_id":"cred-beta","device_name":"YubiKey 5C","transports":["usb","nfc"],"created_at":1699999000000,"last_used_at":null}
                            ]}
                            """.trimIndent().toByteArray(Charsets.UTF_8),
                        )
                    req.url == "https://notes.example.com/v1/auth/passkeys/cred%2Falpha%2B1" && req.method == "DELETE" ->
                        HttpTransportResponse(
                            200,
                            "{\"ok\":true,\"credential_id\":\"cred/alpha+1\",\"deleted\":true}".toByteArray(Charsets.UTF_8),
                        )
                    req.url == "https://other.example.com/v1/auth/passkeys" && req.method == "GET" ->
                        HttpTransportResponse(
                            200,
                            "{\"passkeys\":[{\"credential_id\":\"cred-gamma\",\"device_name\":\"Tablet Passkey\",\"transports\":[\"internal\"],\"created_at\":1700001000000,\"last_used_at\":null}]}".toByteArray(Charsets.UTF_8),
                        )
                    req.url.endsWith("/v1/auth/logout") && req.method == "POST" ->
                        HttpTransportResponse(200, "{\"ok\":true}".toByteArray(Charsets.UTF_8))
                    else -> HttpTransportResponse(404, "{\"error\":\"not found\"}".toByteArray(Charsets.UTF_8))
                }
            }

            val apiClient = TypicaAuthApiClient(transport)
            val listed = apiClient.listPasskeys(URI("https://notes.example.com"), "owner_session_tok")
            assertEquals(2, listed.size)
            assertEquals("cred/alpha+1", listed[0].credentialId)
            assertEquals("Pixel 9 Passkey", listed[0].deviceName)
            assertEquals(listOf("internal"), listed[0].transports)
            assertEquals(1_700_000_500_000L, listed[0].lastUsedAt)
            assertNull(listed[1].lastUsedAt)

            val authStore = TypicaAuthStore(
                workspaceState = workspaceState,
                secretStore = secretStore,
                metadataStore = metadataStore,
                biometrics = biometrics,
                vaultProtector = vaultProtector,
                passkeyAuthorizer = StubPasskeyAuthorizer(),
                apiClient = apiClient,
            )
            authStore.configureManualPat("https://notes.example.com", "owner_session_tok")

            authStore.refreshPasskeys()
            assertEquals(listOf("cred/alpha+1", "cred-beta"), authStore.uiState.value.passkeys.map { it.credentialId })
            assertNull(authStore.uiState.value.errorMessage)

            val revokeResp = authStore.revokePasskey("cred/alpha+1")
            assertTrue(revokeResp.ok)
            assertTrue(revokeResp.deleted)
            assertEquals("cred/alpha+1", revokeResp.credentialId)
            assertEquals(listOf("cred-beta"), authStore.uiState.value.passkeys.map { it.credentialId })
            assertTrue(authStore.uiState.value.statusMessage?.contains("Pixel 9 Passkey") == true)

            val deleteReq = transport.requests.last { it.method == "DELETE" }
            assertEquals("https://notes.example.com/v1/auth/passkeys/cred%2Falpha%2B1", deleteReq.url)
            assertEquals("Bearer owner_session_tok", deleteReq.headers["Authorization"])

            val nonceBeforeSwitch = authStore.uiState.value.formResetNonce
            authStore.configureManualPat("https://other.example.com", "other_session_tok")
            assertTrue(authStore.uiState.value.passkeys.isEmpty())
            assertNotEquals(nonceBeforeSwitch, authStore.uiState.value.formResetNonce)

            authStore.refreshPasskeys()
            assertEquals(listOf("cred-gamma"), authStore.uiState.value.passkeys.map { it.credentialId })

            val nonceBeforeLock = authStore.uiState.value.formResetNonce
            authStore.setLocalPin("246810", "246810")
            authStore.lockApp()
            assertTrue(authStore.uiState.value.passkeys.isEmpty())
            assertNotEquals(nonceBeforeLock, authStore.uiState.value.formResetNonce)

            assertTrue(authStore.unlockAppWithPin("246810"))
            authStore.refreshPasskeys()
            assertEquals(listOf("cred-gamma"), authStore.uiState.value.passkeys.map { it.credentialId })

            val nonceBeforeLogout = authStore.uiState.value.formResetNonce
            authStore.logout()
            assertTrue(authStore.uiState.value.passkeys.isEmpty())
            assertFalse(authStore.uiState.value.isSignedIn)
            assertNotEquals(nonceBeforeLogout, authStore.uiState.value.formResetNonce)
        }
    }

    @Test
    fun ownerPasswordRotationValidatesInputExposesRevokedSessionsAndResetsState() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-password-rotate").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val workspaceState = TypicaWorkspaceState(repo)
            workspaceState.bootstrapColdStart()

            val secretStore = InMemorySecretStore()
            val metadataStore = InMemoryAuthMetadataStore()
            val biometrics = StubPasskeyBiometrics()
            val vaultProtector = InMemoryVaultBiometricProtector(biometrics, secretStore)
            val nextRevokedCount = AtomicInteger(2)
            val transport = MockPasskeyAuthHttpTransport { req ->
                when {
                    req.url.endsWith("/v1/auth/password") && req.method == "PUT" -> {
                        val parsed = TypicaJsonCodec.parseObjectOrNull(req.bodyText.orEmpty())
                        val revoke = TypicaJsonCodec.asBoolean(parsed?.get("revoke_other_sessions")) ?: true
                        val revoked = if (revoke) nextRevokedCount.get() else 0
                        HttpTransportResponse(
                            200,
                            "{\"ok\":true,\"updated_at\":1700002000000,\"revoked_sessions\":$revoked}".toByteArray(Charsets.UTF_8),
                        )
                    }
                    req.url.endsWith("/v1/auth/logout") && req.method == "POST" ->
                        HttpTransportResponse(200, "{\"ok\":true}".toByteArray(Charsets.UTF_8))
                    else -> HttpTransportResponse(404, "{}".toByteArray(Charsets.UTF_8))
                }
            }

            val authStore = TypicaAuthStore(
                workspaceState = workspaceState,
                secretStore = secretStore,
                metadataStore = metadataStore,
                biometrics = biometrics,
                vaultProtector = vaultProtector,
                passkeyAuthorizer = StubPasskeyAuthorizer(),
                apiClient = TypicaAuthApiClient(transport),
            )
            authStore.configureManualPat("https://notes.example.com", "owner_session_tok")

            try {
                authStore.changePassword("", "new-strong-password-1", "new-strong-password-1")
                fail("Expected InvalidInput for empty current password")
            } catch (err: AuthFlowException.InvalidInput) {
                assertEquals("Current password must not be empty.", err.message)
                assertEquals("Current password must not be empty.", authStore.uiState.value.errorMessage)
            }

            try {
                authStore.changePassword("old-password", "short", "short")
                fail("Expected InvalidInput for short new password")
            } catch (err: AuthFlowException.InvalidInput) {
                assertEquals("New password must be at least 8 characters.", err.message)
            }

            try {
                authStore.changePassword("old-password", "valid-password-1", "different-password-2")
                fail("Expected InvalidInput for confirmation mismatch")
            } catch (err: AuthFlowException.InvalidInput) {
                assertEquals("New password and confirmation do not match.", err.message)
            }
            assertTrue(transport.requests.isEmpty())

            val pluralRes = authStore.changePassword(
                currentPassword = "old-password",
                newPassword = "new-strong-password-1",
                confirmation = "new-strong-password-1",
                revokeOtherSessions = true,
            )
            assertTrue(pluralRes.ok)
            assertEquals(2, pluralRes.revokedSessions)
            assertEquals(2, authStore.uiState.value.lastPasswordRotation?.revokedSessions)
            assertTrue(authStore.uiState.value.statusMessage?.contains("2 other sessions revoked") == true)
            assertNull(authStore.uiState.value.errorMessage)

            nextRevokedCount.set(1)
            val singularRes = authStore.changePassword(
                currentPassword = "new-strong-password-1",
                newPassword = "new-strong-password-2",
                confirmation = "new-strong-password-2",
                revokeOtherSessions = true,
            )
            assertEquals(1, singularRes.revokedSessions)
            assertTrue(authStore.uiState.value.statusMessage?.contains("1 other session revoked") == true)

            val keepRes = authStore.changePassword(
                currentPassword = "new-strong-password-2",
                newPassword = "new-strong-password-3",
                confirmation = "new-strong-password-3",
                revokeOtherSessions = false,
            )
            assertEquals(0, keepRes.revokedSessions)
            assertEquals(0, authStore.uiState.value.lastPasswordRotation?.revokedSessions)

            val putRequests = transport.requests.filter { it.method == "PUT" && it.url.endsWith("/v1/auth/password") }
            assertEquals(3, putRequests.size)
            val lastBody = TypicaJsonCodec.parseObjectOrNull(putRequests.last().bodyText.orEmpty())
            assertEquals("new-strong-password-2", TypicaJsonCodec.asString(lastBody?.get("current_password")))
            assertEquals("new-strong-password-3", TypicaJsonCodec.asString(lastBody?.get("new_password")))
            assertEquals(false, TypicaJsonCodec.asBoolean(lastBody?.get("revoke_other_sessions")))

            val nonceBeforeSwitch = authStore.uiState.value.formResetNonce
            authStore.configureManualPat("https://notes.example.com", "owner_session_tok_2")
            assertNull(authStore.uiState.value.lastPasswordRotation)
            assertNotEquals(nonceBeforeSwitch, authStore.uiState.value.formResetNonce)

            authStore.changePassword("new-strong-password-3", "new-strong-password-4", "new-strong-password-4")
            assertNotNull(authStore.uiState.value.lastPasswordRotation)
            authStore.logout()
            assertNull(authStore.uiState.value.lastPasswordRotation)
        }
    }

    @Test
    fun passkeyAndPasswordErrorsHandle401_403_429AndRetryAfterHeader() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-auth-errors").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val workspaceState = TypicaWorkspaceState(repo)
            workspaceState.bootstrapColdStart()

            val secretStore = InMemorySecretStore()
            val metadataStore = InMemoryAuthMetadataStore()
            val biometrics = StubPasskeyBiometrics()
            val vaultProtector = InMemoryVaultBiometricProtector(biometrics, secretStore)

            val mode = AtomicReference("forbidden")
            val transport = MockPasskeyAuthHttpTransport { req ->
                when (mode.get()) {
                    "forbidden" -> when {
                        req.url.endsWith("/v1/auth/passkeys") && req.method == "GET" ->
                            HttpTransportResponse(
                                403,
                                "{\"error\":\"Forbidden\",\"message\":\"Owner scope required\"}".toByteArray(Charsets.UTF_8),
                            )
                        req.url.contains("/v1/auth/passkeys/") && req.method == "DELETE" ->
                            HttpTransportResponse(
                                403,
                                "{\"error\":\"Forbidden\"}".toByteArray(Charsets.UTF_8),
                            )
                        req.url.endsWith("/v1/auth/password") && req.method == "PUT" ->
                            HttpTransportResponse(
                                403,
                                "{\"error\":\"Forbidden\",\"message\":\"Changing password requires an owner session\"}".toByteArray(Charsets.UTF_8),
                            )
                        else -> HttpTransportResponse(404, "{}".toByteArray(Charsets.UTF_8))
                    }
                    "unauthorized" ->
                        HttpTransportResponse(
                            401,
                            "{\"error\":\"Invalid current password\"}".toByteArray(Charsets.UTF_8),
                        )
                    "rate-limit-header" ->
                        HttpTransportResponse(
                            429,
                            "{\"error\":\"Too many password attempts\"}".toByteArray(Charsets.UTF_8),
                            mapOf("Retry-After" to "120"),
                        )
                    "rate-limit-body" ->
                        HttpTransportResponse(
                            429,
                            "{\"error\":\"Too many password attempts\",\"retry_after_seconds\":45}".toByteArray(Charsets.UTF_8),
                        )
                    else -> HttpTransportResponse(404, "{}".toByteArray(Charsets.UTF_8))
                }
            }

            val authStore = TypicaAuthStore(
                workspaceState = workspaceState,
                secretStore = secretStore,
                metadataStore = metadataStore,
                biometrics = biometrics,
                vaultProtector = vaultProtector,
                passkeyAuthorizer = StubPasskeyAuthorizer(),
                apiClient = TypicaAuthApiClient(transport),
            )
            authStore.configureManualPat("https://notes.example.com", "pat_non_owner")

            try {
                authStore.refreshPasskeys()
                fail("Expected 403 on listPasskeys")
            } catch (err: AuthFlowException.HttpError) {
                assertEquals(403, err.status)
                assertTrue(authStore.uiState.value.errorMessage?.contains("Owner scope required") == true)
            }

            try {
                authStore.revokePasskey("cred-1")
                fail("Expected 403 on revokePasskey")
            } catch (err: AuthFlowException.HttpError) {
                assertEquals(403, err.status)
                assertTrue(authStore.uiState.value.errorMessage?.contains("owner session") == true)
            }

            try {
                authStore.changePassword("old-password", "new-password-123")
                fail("Expected 403 on changePassword")
            } catch (err: AuthFlowException.HttpError) {
                assertEquals(403, err.status)
                assertTrue(authStore.uiState.value.errorMessage?.contains("owner session") == true)
            }

            mode.set("unauthorized")
            try {
                authStore.changePassword("wrong-password", "new-password-123")
                fail("Expected 401 on changePassword")
            } catch (err: AuthFlowException.HttpError) {
                assertEquals(401, err.status)
                assertTrue(authStore.uiState.value.isSignedIn)
                assertTrue(authStore.uiState.value.errorMessage?.contains("Invalid current password") == true)
            }

            mode.set("rate-limit-header")
            try {
                authStore.changePassword("old-password", "new-password-123")
                fail("Expected 429 on changePassword with Retry-After header")
            } catch (err: AuthFlowException.HttpError) {
                assertEquals(429, err.status)
                assertEquals(120, err.retryAfterSeconds)
                assertTrue(err.detailMessage.contains("120"))
                assertTrue(authStore.uiState.value.errorMessage?.contains("120") == true)
            }

            mode.set("rate-limit-body")
            try {
                authStore.changePassword("old-password", "new-password-123")
                fail("Expected 429 on changePassword with retry_after_seconds body")
            } catch (err: AuthFlowException.HttpError) {
                assertEquals(429, err.status)
                assertEquals(45, err.retryAfterSeconds)
                assertTrue(authStore.uiState.value.errorMessage?.contains("45") == true)
            }

            ServerSocket(0, 1, InetAddress.getLoopbackAddress()).use { server ->
                val serverThread = Thread {
                    runCatching {
                        server.accept().use { socket ->
                            val input = socket.getInputStream()
                            val buf = ByteArrayOutputStream()
                            val temp = ByteArray(1024)
                            while (true) {
                                val read = input.read(temp)
                                if (read <= 0) break
                                buf.write(temp, 0, read)
                                if (buf.toString(Charsets.UTF_8).contains("\r\n\r\n")) {
                                    break
                                }
                            }
                            val bodyBytes = "{\"error\":\"Too many password attempts\"}".toByteArray(Charsets.UTF_8)
                            val resp = "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nRetry-After: 77\r\nContent-Length: ${bodyBytes.size}\r\nConnection: close\r\n\r\n"
                            val out = socket.getOutputStream()
                            out.write(resp.toByteArray(Charsets.UTF_8))
                            out.write(bodyBytes)
                            out.flush()
                        }
                    }
                }.apply {
                    isDaemon = true
                    start()
                }
                val realClient = TypicaAuthApiClient()
                try {
                    realClient.changePassword(
                        endpoint = URI("http://127.0.0.1:${server.localPort}"),
                        token = "owner_tok",
                        currentPassword = "old-password",
                        newPassword = "new-password-123",
                    )
                    fail("Expected 429 from loopback server")
                } catch (err: AuthFlowException.HttpError) {
                    assertEquals(429, err.status)
                    assertEquals(77, err.retryAfterSeconds)
                    assertTrue(err.detailMessage.contains("77"))
                } finally {
                    server.close()
                    serverThread.join(5_000L)
                }
            }
        }
    }

    @Test
    fun staleInFlightPasskeyAndPasswordResponsesAreDiscardedOnEndpointSwitchLockAndLogout() = runBlocking {
        val blobsDir = tempFolder.newFolder("blobs-stale-gen").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val workspaceState = TypicaWorkspaceState(repo)
            workspaceState.bootstrapColdStart()

            val secretStore = InMemorySecretStore()
            val metadataStore = InMemoryAuthMetadataStore()
            val biometrics = StubPasskeyBiometrics()
            val vaultProtector = InMemoryVaultBiometricProtector(biometrics, secretStore)

            val switchGate = PasskeyAsyncGate()
            val overlapGateA = PasskeyAsyncGate()
            val overlapGateB = PasskeyAsyncGate()
            val logoutRefreshGate = PasskeyAsyncGate()
            val lockRefreshGate = PasskeyAsyncGate()
            val revokeGate = PasskeyAsyncGate()
            val passwordGate = PasskeyAsyncGate()

            val mode = AtomicReference("switch")
            val transport = MockPasskeyAuthHttpTransport { req ->
                if (req.url.endsWith("/v1/auth/logout") && req.method == "POST") {
                    return@MockPasskeyAuthHttpTransport HttpTransportResponse(
                        200,
                        "{\"ok\":true}".toByteArray(Charsets.UTF_8),
                    )
                }
                when (mode.get()) {
                    "switch" -> {
                        switchGate.signalArrivalAndWaitForRelease()
                        HttpTransportResponse(
                            200,
                            "{\"passkeys\":[{\"credential_id\":\"cred-stale-a\",\"device_name\":\"Stale A\",\"transports\":[\"internal\"],\"created_at\":1700000000000,\"last_used_at\":null}]}".toByteArray(Charsets.UTF_8),
                        )
                    }
                    "overlap" -> {
                        if (req.url.startsWith("https://a.example.com")) {
                            overlapGateA.signalArrivalAndWaitForRelease()
                            HttpTransportResponse(
                                200,
                                "{\"passkeys\":[{\"credential_id\":\"cred-stale-overlap\",\"device_name\":\"Stale Overlap\",\"transports\":[\"internal\"],\"created_at\":1700000000000,\"last_used_at\":null}]}".toByteArray(Charsets.UTF_8),
                            )
                        } else {
                            overlapGateB.signalArrivalAndWaitForRelease()
                            HttpTransportResponse(
                                200,
                                "{\"passkeys\":[{\"credential_id\":\"cred-fresh-b\",\"device_name\":\"Fresh B\",\"transports\":[\"internal\"],\"created_at\":1700000001000,\"last_used_at\":null}]}".toByteArray(Charsets.UTF_8),
                            )
                        }
                    }
                    "logout-refresh" -> {
                        logoutRefreshGate.signalArrivalAndWaitForRelease()
                        HttpTransportResponse(
                            200,
                            "{\"passkeys\":[{\"credential_id\":\"cred-after-logout\",\"device_name\":\"After Logout\",\"transports\":[\"internal\"],\"created_at\":1700000000000,\"last_used_at\":null}]}".toByteArray(Charsets.UTF_8),
                        )
                    }
                    "lock-refresh" -> {
                        lockRefreshGate.signalArrivalAndWaitForRelease()
                        HttpTransportResponse(
                            200,
                            "{\"passkeys\":[{\"credential_id\":\"cred-after-lock\",\"device_name\":\"After Lock\",\"transports\":[\"internal\"],\"created_at\":1700000000000,\"last_used_at\":null}]}".toByteArray(Charsets.UTF_8),
                        )
                    }
                    "revoke-session-change" -> {
                        revokeGate.signalArrivalAndWaitForRelease()
                        HttpTransportResponse(
                            401,
                            "{\"error\":\"Unauthorized\"}".toByteArray(Charsets.UTF_8),
                        )
                    }
                    "password-logout" -> {
                        passwordGate.signalArrivalAndWaitForRelease()
                        HttpTransportResponse(
                            200,
                            "{\"ok\":true,\"updated_at\":1700003000000,\"revoked_sessions\":1}".toByteArray(Charsets.UTF_8),
                        )
                    }
                    else -> HttpTransportResponse(404, "{}".toByteArray(Charsets.UTF_8))
                }
            }

            val authStore = TypicaAuthStore(
                workspaceState = workspaceState,
                secretStore = secretStore,
                metadataStore = metadataStore,
                biometrics = biometrics,
                vaultProtector = vaultProtector,
                passkeyAuthorizer = StubPasskeyAuthorizer(),
                apiClient = TypicaAuthApiClient(transport),
            )

            authStore.configureManualPat("https://a.example.com", "tok_a")
            val switchJob = async(Dispatchers.Default) { authStore.refreshPasskeys() }
            switchGate.waitForArrival()
            assertTrue(authStore.uiState.value.isBusy)
            authStore.configureManualPat("https://b.example.com", "tok_b")
            switchGate.release()
            switchJob.await()
            assertTrue(authStore.uiState.value.passkeys.isEmpty())
            assertNull(authStore.uiState.value.errorMessage)
            assertFalse(authStore.uiState.value.isBusy)

            mode.set("overlap")
            authStore.configureManualPat("https://a.example.com", "tok_a")
            val overlapA = async(Dispatchers.Default) { authStore.refreshPasskeys() }
            overlapGateA.waitForArrival()
            authStore.configureManualPat("https://b.example.com", "tok_b")
            val overlapB = async(Dispatchers.Default) { authStore.refreshPasskeys() }
            overlapGateB.waitForArrival()
            overlapGateA.release()
            overlapA.await()
            assertTrue(authStore.uiState.value.passkeys.isEmpty())
            assertTrue(authStore.uiState.value.isBusy)
            overlapGateB.release()
            overlapB.await()
            assertEquals(listOf("cred-fresh-b"), authStore.uiState.value.passkeys.map { it.credentialId })
            assertFalse(authStore.uiState.value.isBusy)

            mode.set("logout-refresh")
            val logoutRefreshJob = async(Dispatchers.Default) { authStore.refreshPasskeys() }
            logoutRefreshGate.waitForArrival()
            authStore.logout()
            assertEquals("Signed out.", authStore.uiState.value.statusMessage)
            assertTrue(authStore.uiState.value.passkeys.isEmpty())
            logoutRefreshGate.release()
            logoutRefreshJob.await()
            assertTrue(authStore.uiState.value.passkeys.isEmpty())
            assertEquals("Signed out.", authStore.uiState.value.statusMessage)
            assertNull(authStore.uiState.value.errorMessage)

            mode.set("lock-refresh")
            authStore.configureManualPat("https://b.example.com", "tok_b")
            authStore.setLocalPin("246810", "246810")
            val lockRefreshJob = async(Dispatchers.Default) { authStore.refreshPasskeys() }
            lockRefreshGate.waitForArrival()
            authStore.lockApp()
            lockRefreshGate.release()
            lockRefreshJob.await()
            assertTrue(authStore.uiState.value.passkeys.isEmpty())
            assertNull(authStore.uiState.value.errorMessage)
            assertTrue(authStore.unlockAppWithPin("246810"))

            mode.set("revoke-session-change")
            authStore.configureManualPat("https://b.example.com", "tok_session_1")
            val revokeJob = async(Dispatchers.Default) {
                try {
                    authStore.revokePasskey("cred-keep")
                    fail("Expected 401 from stale revokePasskey")
                } catch (err: AuthFlowException.HttpError) {
                    assertEquals(401, err.status)
                }
            }
            revokeGate.waitForArrival()
            authStore.configureManualPat("https://b.example.com", "tok_session_2")
            revokeGate.release()
            revokeJob.await()
            assertEquals("Sync endpoint and PAT saved to Android Keystore.", authStore.uiState.value.statusMessage)
            assertNull(authStore.uiState.value.errorMessage)

            mode.set("password-logout")
            val passwordJob = async(Dispatchers.Default) {
                authStore.changePassword("old-password-1", "new-password-2")
            }
            passwordGate.waitForArrival()
            authStore.logout()
            passwordGate.release()
            passwordJob.await()
            assertNull(authStore.uiState.value.lastPasswordRotation)
            assertEquals("Signed out.", authStore.uiState.value.statusMessage)
            assertNull(authStore.uiState.value.errorMessage)
        }
    }
}

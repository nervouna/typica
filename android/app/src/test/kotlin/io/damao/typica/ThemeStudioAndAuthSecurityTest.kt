package io.damao.typica

import io.damao.typica.auth.AuthFlowException
import io.damao.typica.auth.AuthHttpTransport
import io.damao.typica.auth.AuthTokenScope
import io.damao.typica.auth.AuthTokenType
import io.damao.typica.auth.FilePinRateLimitStore
import io.damao.typica.auth.InMemoryAuthMetadataStore
import io.damao.typica.auth.InMemorySecretStore
import io.damao.typica.auth.InMemoryVaultBiometricProtector
import io.damao.typica.auth.PasskeyAuthorizer
import io.damao.typica.auth.PinLockoutException
import io.damao.typica.auth.TypicaAuthApiClient
import io.damao.typica.auth.TypicaAuthStore
import io.damao.typica.auth.TypicaBiometricEvaluating
import io.damao.typica.auth.TypicaSecretAccounts
import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import io.damao.typica.settings.ThemeStudioController
import io.damao.typica.share.HttpTransportResponse
import io.damao.typica.state.TypicaWorkspaceState
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import io.damao.typica.ui.theme.parseHexColor
import io.damao.typica.ui.theme.toTypicaColors
import io.damao.typica.ui.theme.toTypicaTypography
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
import uniffi.typica_ffi.FfiKeymapMode
import uniffi.typica_ffi.FfiThemeAppearance
import java.io.File
import java.net.InetAddress
import java.net.ServerSocket
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong

private class FakeBiometricEvaluator(
    var available: Boolean = true,
    var result: Boolean = true,
) : TypicaBiometricEvaluating {
    var calls: Int = 0
        private set

    override fun canEvaluateBiometrics(): Boolean = available

    override suspend fun evaluateBiometrics(title: String, subtitle: String): Boolean {
        calls += 1
        return result
    }
}

private data class RecordedAuthRequest(
    val method: String,
    val url: String,
    val headers: Map<String, String>,
    val bodyText: String?,
)

private class FakeAuthHttpTransport(
    private var handler: (RecordedAuthRequest) -> HttpTransportResponse,
) : AuthHttpTransport {
    val requests = mutableListOf<RecordedAuthRequest>()

    fun setHandler(next: (RecordedAuthRequest) -> HttpTransportResponse) {
        handler = next
    }

    override suspend fun send(
        method: String,
        url: String,
        headers: Map<String, String>,
        body: ByteArray?,
    ): HttpTransportResponse {
        val req = RecordedAuthRequest(
            method = method,
            url = url,
            headers = headers,
            bodyText = body?.toString(Charsets.UTF_8),
        )
        requests.add(req)
        return handler(req)
    }
}

private class FakePasskeyAuthorizer : PasskeyAuthorizer {
    var lastCreateRequestJson: String? = null
    var lastGetRequestJson: String? = null
    var createResult: Result<String> = Result.failure(AuthFlowException.PasskeyCancelled())
    var getResult: Result<String> = Result.failure(AuthFlowException.PasskeyCancelled())

    override suspend fun createPasskey(requestJson: String): String {
        lastCreateRequestJson = requestJson
        return createResult.getOrThrow()
    }

    override suspend fun getPasskey(requestJson: String): String {
        lastGetRequestJson = requestJson
        return getResult.getOrThrow()
    }
}

class ThemeStudioAndAuthSecurityTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun themePresetsResolutionCustomValidationAndConfigPersistenceRoundTrip() {
        val root = tempFolder.newFolder("theme-studio")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            val state = TypicaWorkspaceState(repo)
            state.bootstrapColdStart()

            val studio = ThemeStudioController(state)
            val presetIds = studio.state.value.builtinPresets.map { it.id }.toSet()
            assertEquals(setOf("light", "dark", "high-contrast"), presetIds)

            studio.selectPreset("dark")
            assertEquals("dark", state.uiState.value.activeTheme?.id)
            assertEquals(FfiThemeAppearance.DARK, state.uiState.value.activeTheme?.appearance)

            val hc = repo.resolveThemeById("high-contrast")
            assertEquals(17.0, hc.typography.fontSize, 0.001)
            assertEquals(1.65, hc.typography.lineHeightMultiple, 0.001)

            val threeDigitColor = parseHexColor("#abc", Color.Black)
            assertEquals(0xFFAABBCC.toInt(), threeDigitColor.toArgb())
            val eightDigitRgba = parseHexColor("#11223380", Color.Black)
            assertEquals(0x80112233.toInt(), eightDigitRgba.toArgb())

            studio.updateDraft { draft ->
                draft.copy(
                    id = "tokyo-ink",
                    name = "Tokyo Ink",
                    base = "dark",
                    appearance = FfiThemeAppearance.DARK,
                    proseFont = "Charter, Georgia, serif",
                    uiFont = "Inter, Roboto, sans-serif",
                    monoFont = "JetBrains Mono, monospace",
                    cjkFallbackFont = "Noto Sans CJK SC, sans-serif",
                    fontSize = 18.5,
                    lineHeightMultiple = 1.75,
                    paragraphSpacing = 16.0,
                    letterSpacing = 0.25,
                    maxLineWidthChars = 64u,
                    cjkLatinAutoSpacing = false,
                    semanticColors = draft.semanticColors.copy(
                        bgPrimary = "#16161E",
                        accent = "#7AA2F7",
                    ),
                    syntaxColors = draft.syntaxColors.copy(
                        heading = "#C0CAF5",
                        link = "#7DCFFF",
                    ),
                )
            }

            val previewState = studio.state.value
            assertNull(previewState.validationError)
            assertEquals("tokyo-ink", previewState.resolvedPreviewTheme.id)
            assertEquals("Tokyo Ink", previewState.resolvedPreviewTheme.name)
            assertEquals("Charter, Georgia, serif", previewState.resolvedPreviewTheme.typography.proseFont)
            assertEquals(18.5, previewState.resolvedPreviewTheme.typography.fontSize, 0.001)
            assertEquals(64u, previewState.resolvedPreviewTheme.typography.maxLineWidthChars)
            assertFalse(previewState.resolvedPreviewTheme.typography.cjkLatinAutoSpacing)
            assertEquals("#16161E", previewState.resolvedPreviewTheme.tokens.bgPrimary)
            assertEquals("#7AA2F7", previewState.resolvedPreviewTheme.tokens.accent)
            assertEquals("#C0CAF5", previewState.resolvedPreviewTheme.syntax.heading)
            assertEquals("tokyo-ink", state.uiState.value.activeTheme?.id)

            val typicaColors = previewState.resolvedPreviewTheme.toTypicaColors()
            assertTrue(typicaColors.isDark)
            val typicaTypo = previewState.resolvedPreviewTheme.toTypicaTypography()
            assertEquals(64, typicaTypo.maxLineWidthChars)
            assertFalse(typicaTypo.cjkLatinAutoSpacing)

            val previousValid = previewState.resolvedPreviewTheme
            studio.updateDraft { draft ->
                draft.copy(semanticColors = draft.semanticColors.copy(bgPrimary = "invalid-hex"))
            }
            assertNotNull(studio.state.value.validationError)
            assertEquals(previousValid, studio.state.value.resolvedPreviewTheme)

            studio.updateDraft { draft ->
                draft.copy(
                    semanticColors = draft.semanticColors.copy(bgPrimary = "#16161E"),
                    fontSize = 120.0,
                )
            }
            assertNotNull(studio.state.value.validationError)

            studio.updateDraft { draft -> draft.copy(fontSize = 18.5) }
            assertNull(studio.state.value.validationError)

            studio.saveAndApplyCustomTheme()
            studio.setKeymapMode(FfiKeymapMode.VIM)

            assertEquals("\"tokyo-ink\"", repo.getConfig("theme.active"))
            assertNotNull(repo.getConfig("theme.custom.tokyo-ink"))
            assertNotNull(repo.getConfig("theme.custom.index"))
            assertEquals("\"vim\"", repo.getConfig("editor.keymap_mode"))
            assertTrue(repo.outboxPendingCount() >= 4uL)
        }

        TypicaRepository.open(dbPath, blobsDir).use { reopenedRepo ->
            val reopenedState = TypicaWorkspaceState(reopenedRepo)
            reopenedState.bootstrapColdStart()

            val active = reopenedState.uiState.value.activeTheme
            assertNotNull(active)
            assertEquals("tokyo-ink", active?.id)
            assertEquals("Tokyo Ink", active?.name)
            assertEquals("#16161E", active?.tokens?.bgPrimary)
            assertEquals("#7DCFFF", active?.syntax?.link)
            assertEquals(18.5, active?.typography?.fontSize ?: 0.0, 0.001)
            assertEquals(64u, active?.typography?.maxLineWidthChars)
            assertEquals(FfiKeymapMode.VIM, reopenedState.uiState.value.keymapMode)
            assertTrue(reopenedState.uiState.value.customThemes.any { it.id == "tokyo-ink" })

            val reopenedStudio = ThemeStudioController(reopenedState)
            assertTrue(reopenedStudio.state.value.customThemes.any { it.id == "tokyo-ink" })
        }
    }

    @Test
    fun authEndpointValidationRejectsRemoteCleartextHttpWhileAllowingHttpsAndLoopback() {
        assertEquals(
            "https://notes.example.com",
            TypicaAuthApiClient.normalizeEndpoint("https://notes.example.com/").toString(),
        )
        assertEquals(
            "http://localhost:8787",
            TypicaAuthApiClient.normalizeEndpoint("http://localhost:8787/").toString(),
        )
        assertEquals(
            "http://127.0.0.1:8787",
            TypicaAuthApiClient.normalizeEndpoint("http://127.0.0.1:8787").toString(),
        )
        assertEquals(
            "http://[::1]:8787",
            TypicaAuthApiClient.normalizeEndpoint("http://[::1]:8787").toString(),
        )

        val rejected = listOf(
            "http://notes.example.com",
            "http://192.168.1.50:8787",
            "ftp://notes.example.com",
            "javascript:alert(1)",
            "",
        )
        for (raw in rejected) {
            try {
                TypicaAuthApiClient.normalizeEndpoint(raw)
                fail("Expected InvalidEndpoint for $raw")
            } catch (_: AuthFlowException.InvalidEndpoint) {
            }
        }
    }

    @Test
    fun persistedPinRateLimitingEnforcesBelowUiPersistsAcrossRestartAndResetsOnSuccess() = runTest {
        val root = tempFolder.newFolder("pin-rate-limit")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath
        val rateLimitDir = File(root, "pin-rate-limit-store")
        val rateLimitStore = FilePinRateLimitStore(rateLimitDir)
        val clockMs = AtomicLong(1_700_000_000_000L)

        lateinit var publicItemId: String
        TypicaRepository.open(
            dbPath = dbPath,
            blobsDir = blobsDir,
            pinRateLimitStore = rateLimitStore,
            nowMs = { clockMs.get() },
        ).use { seeder ->
            val created = seeder.createItem(
                title = "Protected Public Note",
                content = "Must stay hidden until PIN unlock",
            )
            publicItemId = created.item.id
            seeder.setLastOpenItemId(publicItemId)
            seeder.setLocalPin("246810")
        }

        TypicaRepository.open(
            dbPath = dbPath,
            blobsDir = blobsDir,
            pinRateLimitStore = rateLimitStore,
            nowMs = { clockMs.get() },
        ).use { repo1 ->
            val state1 = TypicaWorkspaceState(repo1)
            state1.bootstrapColdStart()

            assertTrue(state1.uiState.value.pinConfigured)
            assertTrue(state1.uiState.value.isAppLocked)
            assertTrue(state1.uiState.value.items.isEmpty())
            assertTrue(state1.uiState.value.folders.isEmpty())
            assertNull(state1.uiState.value.selectedItemId)
            assertNull(state1.uiState.value.selectedItemDetail)
            assertEquals("", state1.uiState.value.editorDraft.content)

            for (attempt in 1..4) {
                assertFalse(state1.unlockAppWithPin("000000"))
                assertEquals(attempt, state1.uiState.value.pinFailedAttempts)
                assertEquals(0, state1.uiState.value.pinLockoutRemainingSeconds)
                assertTrue(state1.uiState.value.isAppLocked)
            }

            assertFalse(state1.unlockAppWithPin("000000"))
            assertEquals(5, state1.uiState.value.pinFailedAttempts)
            assertEquals(5, state1.uiState.value.pinLockoutRemainingSeconds)

            try {
                repo1.verifyLocalPin("246810")
                fail("Expected PinLockoutException directly from repository below UI")
            } catch (err: PinLockoutException) {
                assertEquals(5, err.remainingSeconds)
            }
            assertFalse(state1.unlockAppWithPin("246810"))
            assertTrue(state1.uiState.value.isAppLocked)
            assertNotNull(state1.uiState.value.lastError)
        }

        TypicaRepository.open(
            dbPath = dbPath,
            blobsDir = blobsDir,
            pinRateLimitStore = FilePinRateLimitStore(rateLimitDir),
            nowMs = { clockMs.get() },
        ).use { restartedRepo ->
            val restartedState = TypicaWorkspaceState(restartedRepo)
            restartedState.bootstrapColdStart()
            assertTrue(restartedState.uiState.value.isAppLocked)
            assertEquals(5, restartedState.uiState.value.pinFailedAttempts)
            assertEquals(5, restartedState.uiState.value.pinLockoutRemainingSeconds)

            assertFalse(restartedState.unlockAppWithPin("246810"))
            assertTrue(restartedState.uiState.value.isAppLocked)

            val expectedCooldowns = listOf(15, 30, 60, 120, 300, 300)
            var prevCooldown = 5L
            for (expected in expectedCooldowns) {
                clockMs.addAndGet(prevCooldown * 1000L)
                assertEquals(0, restartedRepo.pinLockoutRemainingSeconds())
                assertFalse(restartedState.unlockAppWithPin("111111"))
                assertEquals(expected, restartedState.uiState.value.pinLockoutRemainingSeconds)
                prevCooldown = expected.toLong()
            }

            clockMs.addAndGet(300_000L)
            assertTrue(restartedState.unlockAppWithPin("246810"))
            assertFalse(restartedState.uiState.value.isAppLocked)
            assertEquals(0, restartedState.uiState.value.pinFailedAttempts)
            assertEquals(0, restartedState.uiState.value.pinLockoutRemainingSeconds)
            assertTrue(restartedState.uiState.value.items.any { it.id == publicItemId })
            assertEquals("Must stay hidden until PIN unlock", restartedState.uiState.value.editorDraft.content)

            restartedState.lockApp()
            assertTrue(restartedState.uiState.value.isAppLocked)
            assertTrue(restartedState.uiState.value.items.isEmpty())
            assertNull(restartedState.uiState.value.selectedItemDetail)
            assertEquals("", restartedState.uiState.value.editorDraft.content)

            repeat(5) {
                assertFalse(restartedState.unlockAppWithPin("999999"))
            }
            assertEquals(5, restartedState.uiState.value.pinLockoutRemainingSeconds)

            val bioFail = FakeBiometricEvaluator(available = true, result = false)
            assertFalse(restartedState.unlockAppWithBiometrics(bioFail))
            assertTrue(restartedState.uiState.value.isAppLocked)

            val bioSuccess = FakeBiometricEvaluator(available = true, result = true)
            assertTrue(restartedState.unlockAppWithBiometrics(bioSuccess))
            assertFalse(restartedState.uiState.value.isAppLocked)
            assertEquals(0, restartedState.uiState.value.pinFailedAttempts)
            assertEquals(0, restartedState.uiState.value.pinLockoutRemainingSeconds)

            restartedRepo.setLocalPin("654321")
            assertEquals(0, restartedRepo.pinFailedAttempts())
            assertEquals(0, restartedRepo.pinLockoutRemainingSeconds())
        }
    }

    @Test
    fun passwordLoginPatTokensPasskeyCoordinatorAndKeystoreSecretsRoundTrip() = runTest {
        val blobsDir = tempFolder.newFolder("blobs-auth").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val state = TypicaWorkspaceState(repo)
            state.bootstrapColdStart()

            val secretStore = InMemorySecretStore()
            val metadataStore = InMemoryAuthMetadataStore()
            val biometrics = FakeBiometricEvaluator(available = true, result = true)
            val vaultProtector = InMemoryVaultBiometricProtector(biometrics, secretStore)
            val passkeyAuthorizer = FakePasskeyAuthorizer()

            val transport = FakeAuthHttpTransport { req ->
                when {
                    req.url.endsWith("/v1/auth/login/password") -> HttpTransportResponse(
                        200,
                        "{\"owner\":{\"username\":\"nervouna\"},\"token\":\"tok_pw_123\",\"token_id\":\"tid_pw\",\"token_type\":\"session\",\"scopes\":[\"owner\"],\"expires_at\":null}".toByteArray(),
                    )
                    req.url.endsWith("/v1/auth/tokens") && req.method == "POST" -> HttpTransportResponse(
                        201,
                        "{\"id\":\"pat_1\",\"name\":\"CLI\",\"token\":\"pat_raw_secret\",\"token_type\":\"pat\",\"scopes\":[\"items:read\",\"search\"],\"folder_scope\":null,\"expires_at\":null,\"created_at\":1000}".toByteArray(),
                    )
                    req.url.endsWith("/v1/auth/tokens") && req.method == "GET" -> HttpTransportResponse(
                        200,
                        "{\"tokens\":[{\"id\":\"pat_1\",\"name\":\"CLI\",\"token_type\":\"pat\",\"scopes\":[\"items:read\",\"search\"],\"folder_scope\":null,\"expires_at\":null,\"last_used_at\":null,\"revoked_at\":null,\"created_at\":1000}]}".toByteArray(),
                    )
                    req.url.endsWith("/v1/auth/tokens/pat_1") && req.method == "DELETE" -> HttpTransportResponse(
                        200,
                        "{\"ok\":true,\"id\":\"pat_1\",\"revoked_at\":2000}".toByteArray(),
                    )
                    req.url.endsWith("/v1/auth/logout") && req.method == "POST" -> HttpTransportResponse(
                        200,
                        "{\"ok\":true,\"revoked\":true}".toByteArray(),
                    )
                    req.url.endsWith("/v1/auth/passkey/register/options") -> HttpTransportResponse(
                        200,
                        "{\"challenge_id\":\"chg_reg\",\"expires_at\":9999999,\"options\":{\"challenge\":\"AQIDBA\",\"rp\":{\"id\":\"notes.example.com\",\"name\":\"Typica\"},\"user\":{\"id\":\"b3duZXI\",\"name\":\"nervouna\",\"displayName\":\"nervouna\"}}}".toByteArray(),
                    )
                    req.url.endsWith("/v1/auth/passkey/register/verify") -> HttpTransportResponse(
                        201,
                        "{\"verified\":true,\"credential_id\":\"cred_1\",\"device_name\":\"Pixel 9 Passkey\",\"credential_device_type\":\"multiDevice\",\"credential_backed_up\":true,\"created_at\":1234}".toByteArray(),
                    )
                    req.url.endsWith("/v1/auth/passkey/login/options") -> HttpTransportResponse(
                        200,
                        "{\"challenge_id\":\"chg_login\",\"expires_at\":9999999,\"options\":{\"challenge\":\"BQYHCA\",\"rpId\":\"notes.example.com\",\"allowCredentials\":[{\"id\":\"cred_1\",\"type\":\"public-key\"}]}}".toByteArray(),
                    )
                    req.url.endsWith("/v1/auth/passkey/login/verify") -> HttpTransportResponse(
                        200,
                        "{\"verified\":true,\"owner\":{\"username\":\"nervouna\"},\"credential_id\":\"cred_1\",\"token\":\"tok_passkey_999\",\"token_id\":\"tid_pk\",\"token_type\":\"session\",\"scopes\":[\"owner\"],\"expires_at\":null}".toByteArray(),
                    )
                    else -> HttpTransportResponse(404, "{\"error\":\"not found\"}".toByteArray())
                }
            }

            passkeyAuthorizer.createResult = Result.success(
                "{\"id\":\"cred_1\",\"rawId\":\"cred_1\",\"type\":\"public-key\",\"response\":{\"clientDataJSON\":\"Y2xpZW50\",\"attestationObject\":\"YXR0ZXN0\"}}"
            )
            passkeyAuthorizer.getResult = Result.success(
                "{\"id\":\"cred_1\",\"rawId\":\"cred_1\",\"type\":\"public-key\",\"response\":{\"clientDataJSON\":\"Y2xpZW50\",\"authenticatorData\":\"YXV0aA\",\"signature\":\"c2ln\"}}"
            )

            val authStore = TypicaAuthStore(
                workspaceState = state,
                secretStore = secretStore,
                metadataStore = metadataStore,
                biometrics = biometrics,
                vaultProtector = vaultProtector,
                passkeyAuthorizer = passkeyAuthorizer,
                apiClient = TypicaAuthApiClient(transport),
            )

            authStore.updateEndpointUrl("https://notes.example.com/")
            authStore.loginWithPassword("nervouna", "strong-password-123")

            val afterLogin = authStore.uiState.value
            assertTrue(afterLogin.isSignedIn)
            assertEquals("nervouna", afterLogin.signedInUsername)
            assertEquals("https://notes.example.com", afterLogin.endpointUrl)
            assertTrue(state.uiState.value.syncConfigured)
            assertEquals("tok_pw_123", secretStore.readSecret(TypicaSecretAccounts.BEARER_TOKEN))
            assertNull(repo.getConfig("auth.token"))

            val created = authStore.createScopedToken(
                name = "CLI",
                tokenType = AuthTokenType.PAT,
                scopes = listOf(AuthTokenScope.ITEMS_READ, AuthTokenScope.SEARCH),
            )
            assertEquals("pat_raw_secret", created.token)
            assertEquals("pat_raw_secret", authStore.uiState.value.lastCreatedRawToken)

            authStore.refreshTokens()
            assertEquals(1, authStore.uiState.value.tokens.size)

            authStore.revokeToken("pat_1")
            assertTrue(authStore.uiState.value.tokens.isEmpty())

            val regResult = authStore.registerPasskey("Pixel 9 Passkey")
            assertTrue(regResult.verified)
            assertEquals("cred_1", regResult.credentialId)
            val createReqParsed = TypicaJsonCodec.parseObjectOrNull(passkeyAuthorizer.lastCreateRequestJson!!)
            assertEquals("AQIDBA", TypicaJsonCodec.asString(createReqParsed?.get("challenge")))

            authStore.logout()
            assertFalse(authStore.uiState.value.isSignedIn)
            assertFalse(state.uiState.value.syncConfigured)
            assertNull(secretStore.readSecret(TypicaSecretAccounts.BEARER_TOKEN))

            authStore.updateEndpointUrl("https://notes.example.com")
            authStore.loginWithPasskey()
            assertTrue(authStore.uiState.value.isSignedIn)
            assertEquals("tok_passkey_999", secretStore.readSecret(TypicaSecretAccounts.BEARER_TOKEN))
            val getReqParsed = TypicaJsonCodec.parseObjectOrNull(passkeyAuthorizer.lastGetRequestJson!!)
            assertEquals("BQYHCA", TypicaJsonCodec.asString(getReqParsed?.get("challenge")))

            val verifyReq = transport.requests.last { it.url.endsWith("/v1/auth/passkey/login/verify") }
            val verifyBody = TypicaJsonCodec.parseObjectOrNull(verifyReq.bodyText!!)
            assertEquals("chg_login", TypicaJsonCodec.asString(verifyBody?.get("challenge_id")))
            assertTrue(verifyBody?.get("response") is JsonValue.Object)

            authStore.configureManualPat("https://sync.example.com", "manual_pat_555")
            assertEquals("https://sync.example.com", authStore.uiState.value.endpointUrl)
            assertEquals("manual_pat_555", secretStore.readSecret(TypicaSecretAccounts.BEARER_TOKEN))
        }
    }

    @Test
    fun privacyVaultSetupRecoveryServerReconciliationAndImmediateRedactionOnLock() = runTest {
        val root = tempFolder.newFolder("vault-reconcile")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        lateinit var serverSalt: String
        lateinit var serverCheck: String
        TypicaRepository.openInMemory(tempFolder.newFolder("server-sim").absolutePath).use { serverRepo ->
            val res = serverRepo.setupVault("server-master-pass-1")
            serverSalt = res.vaultKdfSalt
            serverCheck = res.vaultKeyCheck
        }

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            val state = TypicaWorkspaceState(repo)
            state.bootstrapColdStart()

            val secretStore = InMemorySecretStore()
            secretStore.saveSecret(TypicaSecretAccounts.BEARER_TOKEN, "tok_owner")
            val metadataStore = InMemoryAuthMetadataStore()
            val biometrics = FakeBiometricEvaluator(available = true, result = true)
            val vaultProtector = InMemoryVaultBiometricProtector(biometrics, secretStore)
            val transport = FakeAuthHttpTransport { req ->
                when {
                    req.url.endsWith("/v1/auth/vault/params") && req.method == "GET" -> HttpTransportResponse(
                        200,
                        "{\"configured\":true,\"vault_kdf_salt\":\"$serverSalt\",\"vault_key_check\":\"$serverCheck\",\"updated_at\":1000}".toByteArray(),
                    )
                    else -> HttpTransportResponse(500, "{}".toByteArray())
                }
            }

            val authStore = TypicaAuthStore(
                workspaceState = state,
                secretStore = secretStore,
                metadataStore = metadataStore,
                biometrics = biometrics,
                vaultProtector = vaultProtector,
                passkeyAuthorizer = FakePasskeyAuthorizer(),
                apiClient = TypicaAuthApiClient(transport),
            )
            authStore.configureManualPat("https://notes.example.com", "tok_owner")

            try {
                authStore.setupPrivacyVault("conflicting-local-pass", syncToServer = true)
                fail("Expected VaultAlreadyConfiguredOnServer")
            } catch (_: AuthFlowException.VaultAlreadyConfiguredOnServer) {
            }
            assertFalse(state.uiState.value.vaultConfigured)
            assertFalse(state.uiState.value.vaultUnlocked)
            assertFalse(transport.requests.any { it.url.endsWith("/v1/auth/vault/setup") })

            authStore.syncVaultParamsFromServer()
            assertTrue(state.uiState.value.vaultConfigured)
            assertFalse(state.uiState.value.vaultUnlocked)
            assertFalse(authStore.unlockVault("conflicting-local-pass"))
            assertTrue(authStore.unlockVault("server-master-pass-1"))
            assertTrue(state.uiState.value.vaultUnlocked)

            val vaultFolder = state.createFolder("Vault", isVault = true)
            requireNotNull(vaultFolder)
            val vaultItem = state.createNote(
                title = "Vault Secret Title",
                content = "Top secret recovery needle",
                folderId = vaultFolder.id,
            )
            val publicItem = state.createNote(
                title = "Public Note",
                content = "Public recovery needle",
                folderId = null,
            )
            requireNotNull(vaultItem)
            requireNotNull(publicItem)

            state.selectItem(vaultItem.item.id)
            state.updateEditorTitle("Unsaved Vault Title")
            state.updateEditorContent(
                content = "Unsaved Vault Secret Body",
                selectionStart = 5,
                selectionEnd = 5,
                compositionStart = 0,
                compositionEnd = 5,
            )
            val tokenBeforeLock = state.uiState.value.editorDraft.detailSyncToken
            state.updateSearchQuery("recovery")
            assertTrue(state.uiState.value.searchHits.any { it.itemId == vaultItem.item.id && it.fromVault })

            authStore.enableBiometricVaultUnlock("server-master-pass-1")
            assertTrue(authStore.uiState.value.biometricVaultUnlockEnabled)

            authStore.lockVault()

            val lockedState = state.uiState.value
            assertFalse(lockedState.vaultUnlocked)
            assertEquals("", lockedState.searchQuery)
            assertTrue(lockedState.searchHits.isEmpty())
            assertTrue(lockedState.editorDraft.isLocked)
            assertEquals("", lockedState.editorDraft.title)
            assertEquals("", lockedState.editorDraft.content)
            assertEquals("", lockedState.editorDraft.cleanTitle)
            assertEquals("", lockedState.editorDraft.cleanContent)
            assertNull(lockedState.editorDraft.compositionStart)
            assertNull(lockedState.editorDraft.compositionEnd)
            assertNotEquals(tokenBeforeLock, lockedState.editorDraft.detailSyncToken)
            assertEquals(true, lockedState.selectedItemDetail?.item?.decryptionLocked)
            assertNull(lockedState.selectedItemDetail?.item?.contentInline)
            assertEquals(FfiEncryptionMode.E2EE_V1, lockedState.selectedItemDetail?.item?.encryptionMode)

            assertTrue(authStore.unlockVaultWithBiometrics())
            assertTrue(state.uiState.value.vaultUnlocked)
            assertFalse(state.uiState.value.editorDraft.isLocked)
            assertEquals("Unsaved Vault Title", state.uiState.value.editorDraft.title)
            assertEquals("Unsaved Vault Secret Body", state.uiState.value.editorDraft.content)

            state.selectItem(publicItem.item.id)
            state.updateEditorTitle("Dirty Public Title")
            state.updateEditorContent("Dirty Public Content", 5, 5)
            state.updateSearchQuery("recovery")
            assertFalse(state.uiState.value.searchHits.isEmpty())

            authStore.lockVault()
            assertFalse(state.uiState.value.vaultUnlocked)
            assertTrue(state.uiState.value.searchHits.isEmpty())
            assertFalse(state.uiState.value.editorDraft.isLocked)
            assertEquals("Dirty Public Title", state.uiState.value.editorDraft.title)
            assertEquals("Dirty Public Content", state.uiState.value.editorDraft.content)
        }

        TypicaRepository.openInMemory(tempFolder.newFolder("vault-retry").absolutePath).use { retryRepo ->
            val retryState = TypicaWorkspaceState(retryRepo)
            retryState.bootstrapColdStart()

            val secretStore = InMemorySecretStore()
            secretStore.saveSecret(TypicaSecretAccounts.BEARER_TOKEN, "tok_retry")
            val metadataStore = InMemoryAuthMetadataStore()
            val biometrics = FakeBiometricEvaluator(available = true, result = true)
            val vaultProtector = InMemoryVaultBiometricProtector(biometrics, secretStore)
            val transport = FakeAuthHttpTransport { req ->
                when {
                    req.url.endsWith("/v1/auth/vault/params") && req.method == "GET" -> HttpTransportResponse(
                        200,
                        "{\"configured\":false,\"vault_kdf_salt\":null,\"vault_key_check\":null,\"updated_at\":1000}".toByteArray(),
                    )
                    req.url.endsWith("/v1/auth/vault/setup") && req.method == "PUT" -> HttpTransportResponse(
                        503,
                        "{\"error\":\"service unavailable\"}".toByteArray(),
                    )
                    else -> HttpTransportResponse(404, "{}".toByteArray())
                }
            }

            val authStore = TypicaAuthStore(
                workspaceState = retryState,
                secretStore = secretStore,
                metadataStore = metadataStore,
                biometrics = biometrics,
                vaultProtector = vaultProtector,
                passkeyAuthorizer = FakePasskeyAuthorizer(),
                apiClient = TypicaAuthApiClient(transport),
            )
            authStore.configureManualPat("https://notes.example.com", "tok_retry")

            try {
                authStore.setupPrivacyVault("correct-horse-battery-staple", syncToServer = true)
                fail("Expected HTTP 503 error")
            } catch (err: AuthFlowException.HttpError) {
                assertEquals(503, err.status)
            }

            val recovery = authStore.uiState.value.pendingRecoverySetup
            assertNotNull(recovery)
            assertEquals(24, recovery!!.recoveryKeyMnemonic.trim().split(Regex("\\s+")).size)
            assertTrue(recovery.recoveryKeyBase32.isNotBlank())
            assertTrue(authStore.uiState.value.vaultServerSyncPending)
            assertTrue(retryState.uiState.value.vaultConfigured)

            authStore.acknowledgeRecoveryKeySaved()
            assertNull(authStore.uiState.value.pendingRecoverySetup)

            transport.setHandler { req ->
                when {
                    req.url.endsWith("/v1/auth/vault/setup") && req.method == "PUT" -> {
                        val obj = TypicaJsonCodec.parseObjectOrNull(req.bodyText!!)
                        val salt = TypicaJsonCodec.asString(obj?.get("vault_kdf_salt")) ?: ""
                        val check = TypicaJsonCodec.asString(obj?.get("vault_key_check")) ?: ""
                        HttpTransportResponse(
                            200,
                            "{\"configured\":true,\"vault_kdf_salt\":\"$salt\",\"vault_key_check\":\"$check\",\"updated_at\":2000}".toByteArray(),
                        )
                    }
                    else -> HttpTransportResponse(404, "{}".toByteArray())
                }
            }

            val restartedAuth = TypicaAuthStore(
                workspaceState = retryState,
                secretStore = secretStore,
                metadataStore = metadataStore,
                biometrics = biometrics,
                vaultProtector = vaultProtector,
                passkeyAuthorizer = FakePasskeyAuthorizer(),
                apiClient = TypicaAuthApiClient(transport),
            )
            restartedAuth.loadPersistedSessionIfUnlocked()
            assertTrue(restartedAuth.uiState.value.vaultServerSyncPending)

            restartedAuth.retrySyncVaultParamsToServer()
            assertFalse(restartedAuth.uiState.value.vaultServerSyncPending)
        }
    }

    @Test
    fun lockAppSavesDirtyDraftBeforeRedactingAndHandlesSaveFailureCleanly() {
        val root = tempFolder.newFolder("lock-saves-draft")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                state.setLocalPin("246810")

                val note = state.createNote(title = "Original Note", content = "Initial text")
                requireNotNull(note)

                state.updateEditorTitle("Edited Before Lock")
                state.updateEditorContent("Unsaved edits before lock", 5, 11)
                assertTrue(state.uiState.value.editorDraft.isDirty)

                state.lockApp()

                val locked = state.uiState.value
                assertTrue(locked.isAppLocked)
                assertNull(locked.selectedItemId)
                assertNull(locked.selectedItemDetail)
                assertTrue(locked.items.isEmpty())
                assertEquals("", locked.editorDraft.title)
                assertEquals("", locked.editorDraft.content)

                val persisted = repo.getItem(note.item.id)
                assertEquals("Edited Before Lock", persisted?.item?.title)
                assertEquals("Unsaved edits before lock", persisted?.item?.contentInline)

                assertTrue(state.unlockAppWithPin("246810"))
                val unlocked = state.uiState.value
                assertFalse(unlocked.isAppLocked)
                assertEquals(note.item.id, unlocked.selectedItemId)
                assertEquals("Edited Before Lock", unlocked.editorDraft.title)
                assertEquals("Unsaved edits before lock", unlocked.editorDraft.content)
                assertFalse(unlocked.editorDraft.isDirty)

                val baseRev = unlocked.editorDraft.baseRevision!!
                repo.patchItem(
                    id = note.item.id,
                    baseRevision = baseRev,
                    title = "External Conflicting Edit",
                )

                state.updateEditorTitle("Conflicting Dirty Title")
                state.updateEditorContent("Conflicting Dirty Body", 4, 4)
                assertTrue(state.uiState.value.editorDraft.isDirty)

                state.lockApp()
                assertTrue(state.uiState.value.isAppLocked)
                assertEquals("", state.uiState.value.editorDraft.title)
                assertEquals("", state.uiState.value.editorDraft.content)

                assertTrue(state.unlockAppWithPin("246810"))
                val recovered = state.uiState.value
                assertFalse(recovered.isAppLocked)
                assertEquals("Conflicting Dirty Title", recovered.editorDraft.title)
                assertEquals("Conflicting Dirty Body", recovered.editorDraft.content)
                assertTrue(recovered.editorDraft.isDirty)
                assertNotNull(recovered.lastError)
            }
        }
    }

    @Test
    fun unlockVaultPreservesUnrelatedDirtyPublicDraftAndUnlocksSealedVaultDraft() = runTest {
        val root = tempFolder.newFolder("unlock-preserves-public")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                state.setupVault("vault-passphrase-123")

                val publicNote = state.createNote(title = "Public Note", content = "Initial public body")
                val vaultFolder = state.createFolder("Vault", isVault = true)
                requireNotNull(publicNote)
                requireNotNull(vaultFolder)
                val vaultNote = state.createNote(
                    title = "Secret Note",
                    content = "Secret body",
                    folderId = vaultFolder.id,
                )
                requireNotNull(vaultNote)

                state.lockVault()
                assertFalse(state.uiState.value.vaultUnlocked)

                state.selectItem(publicNote.item.id)
                state.updateEditorTitle("Unsaved Public Title")
                state.updateEditorContent("Unsaved Public Content", selectionStart = 7, selectionEnd = 12)
                val tokenBeforeUnlock = state.uiState.value.editorDraft.detailSyncToken
                assertTrue(state.uiState.value.editorDraft.isDirty)

                assertTrue(state.unlockVault("vault-passphrase-123"))
                val afterUnlock = state.uiState.value
                assertTrue(afterUnlock.vaultUnlocked)
                assertEquals(publicNote.item.id, afterUnlock.selectedItemId)
                assertEquals("Unsaved Public Title", afterUnlock.editorDraft.title)
                assertEquals("Unsaved Public Content", afterUnlock.editorDraft.content)
                assertEquals(7, afterUnlock.editorDraft.selectionStart)
                assertEquals(12, afterUnlock.editorDraft.selectionEnd)
                assertEquals(tokenBeforeUnlock, afterUnlock.editorDraft.detailSyncToken)
                assertTrue(afterUnlock.editorDraft.isDirty)

                val secretStore = InMemorySecretStore()
                val metadataStore = InMemoryAuthMetadataStore()
                val biometrics = FakeBiometricEvaluator(available = true, result = true)
                val vaultProtector = InMemoryVaultBiometricProtector(biometrics, secretStore)
                val authStore = TypicaAuthStore(
                    workspaceState = state,
                    secretStore = secretStore,
                    metadataStore = metadataStore,
                    biometrics = biometrics,
                    vaultProtector = vaultProtector,
                    passkeyAuthorizer = FakePasskeyAuthorizer(),
                    apiClient = TypicaAuthApiClient(
                        FakeAuthHttpTransport { HttpTransportResponse(404, "{}".toByteArray()) }
                    ),
                )
                authStore.enableBiometricVaultUnlock("vault-passphrase-123")
                assertEquals("Unsaved Public Title", state.uiState.value.editorDraft.title)
                assertEquals("Unsaved Public Content", state.uiState.value.editorDraft.content)
                assertTrue(state.uiState.value.editorDraft.isDirty)

                state.saveCurrentDraft()
                state.selectItem(vaultNote.item.id)
                state.lockVault()
                assertTrue(state.uiState.value.editorDraft.isLocked)

                assertTrue(state.unlockVault("vault-passphrase-123"))
                assertFalse(state.uiState.value.editorDraft.isLocked)
                assertEquals("Secret Note", state.uiState.value.editorDraft.title)
                assertEquals("Secret body", state.uiState.value.editorDraft.content)
            }
        }
    }

    @Test
    fun dispatchCommandSyncTriggerRunsOffMainThreadWithoutBlockingOrThrowing() {
        val root = tempFolder.newFolder("async-sync-cmd")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()

                state.openCommandPalette()
                state.dispatchCommand("sync.trigger")
                assertFalse(state.uiState.value.isCommandPaletteVisible)

                ServerSocket(0, 1, InetAddress.getLoopbackAddress()).use { server ->
                    val acceptedLatch = CountDownLatch(1)
                    val releaseLatch = CountDownLatch(1)
                    val deltaJson =
                        "{\"since_seq\":0,\"latest_seq\":1,\"has_more\":false,\"entries\":[],\"entities\":{\"items\":[],\"folders\":[],\"tags\":[],\"config\":[]}}"
                    val serverThread = Thread {
                        while (!server.isClosed) {
                            val socket = runCatching { server.accept() }.getOrNull() ?: break
                            socket.use { sock ->
                                val (firstLine, bodyText) = readHttpRequest(sock.getInputStream())
                                acceptedLatch.countDown()
                                releaseLatch.await(5, TimeUnit.SECONDS)
                                val responseJson = if (firstLine.contains("/v1/sync/push")) {
                                    val pushObj = TypicaJsonCodec.parseObjectOrNull(bodyText)
                                    val mutations = (pushObj?.get("mutations") as? JsonValue.Array)?.elements.orEmpty()
                                    val resultItems = mutations.mapIndexed { idx, entry ->
                                        val m = (entry as? JsonValue.Object)?.entries
                                        val cid = TypicaJsonCodec.asString(m?.get("client_mutation_id")) ?: "cid_$idx"
                                        val entityType = TypicaJsonCodec.asString(m?.get("entity_type")) ?: "config"
                                        val entityId = TypicaJsonCodec.asString(m?.get("entity_id")) ?: "sync.endpoint"
                                        val op = TypicaJsonCodec.asString(m?.get("op")) ?: "upsert"
                                        JsonValue.Object(
                                            mapOf(
                                                "client_mutation_id" to JsonValue.Str(cid),
                                                "status" to JsonValue.Str("applied"),
                                                "replayed" to JsonValue.Bool(false),
                                                "entity_type" to JsonValue.Str(entityType),
                                                "entity_id" to JsonValue.Str(entityId),
                                                "op" to JsonValue.Str(op),
                                                "revision" to JsonValue.Num("1"),
                                                "seq" to JsonValue.Num("1"),
                                            )
                                        )
                                    }
                                    TypicaJsonCodec.encode(
                                        JsonValue.Object(
                                            mapOf(
                                                "results" to JsonValue.Array(resultItems),
                                                "conflicts" to JsonValue.Array(emptyList()),
                                                "latest_seq" to JsonValue.Num("1"),
                                            )
                                        )
                                    )
                                } else {
                                    deltaJson
                                }
                                val responseBytes = responseJson.toByteArray(Charsets.UTF_8)
                                val response =
                                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: ${responseBytes.size}\r\nConnection: close\r\n\r\n"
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

                    state.configureSync("http://127.0.0.1:${server.localPort}", "pat_test", "android")
                    state.openCommandPalette()
                    state.dispatchCommand("sync.trigger")
                    assertFalse(state.uiState.value.isCommandPaletteVisible)

                    assertTrue(acceptedLatch.await(5, TimeUnit.SECONDS))
                    assertTrue(state.uiState.value.isSyncing)

                    releaseLatch.countDown()
                    val deadlineMs = System.currentTimeMillis() + 5_000L
                    while (state.uiState.value.isSyncing && System.currentTimeMillis() < deadlineMs) {
                        Thread.sleep(10)
                    }
                    server.close()
                    serverThread.join(5_000L)

                    assertFalse(state.uiState.value.isSyncing)
                    assertNull(state.uiState.value.syncError)
                    assertEquals(1uL, state.uiState.value.lastSyncedSeq)
                    assertEquals(0uL, state.uiState.value.outboxPending)
                }
            }
        }
    }

    @Test
    fun lockVaultSavesDirtyVaultDraftBeforeRedactingAndAbortsOnSaveFailure() {
        val root = tempFolder.newFolder("lock-vault-dirty-draft")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                state.setupVault("vault-pass-123")

                val vaultFolder = state.createFolder("Vault", isVault = true)
                requireNotNull(vaultFolder)
                val vaultNote = state.createNote(
                    title = "Vault Original",
                    content = "Initial vault body",
                    folderId = vaultFolder.id,
                )
                requireNotNull(vaultNote)

                state.updateEditorTitle("Dirty Vault Title")
                state.updateEditorContent("Dirty Vault Body", 2, 6)
                assertTrue(state.uiState.value.editorDraft.isDirty)

                assertTrue(state.lockVault())
                assertFalse(state.uiState.value.vaultUnlocked)
                assertTrue(state.uiState.value.editorDraft.isLocked)
                assertEquals("", state.uiState.value.editorDraft.title)
                assertEquals("", state.uiState.value.editorDraft.content)

                assertTrue(state.unlockVault("vault-pass-123"))
                assertTrue(state.uiState.value.vaultUnlocked)
                assertFalse(state.uiState.value.editorDraft.isLocked)
                assertEquals("Dirty Vault Title", state.uiState.value.editorDraft.title)
                assertEquals("Dirty Vault Body", state.uiState.value.editorDraft.content)
                assertFalse(state.uiState.value.editorDraft.isDirty)

                val baseRev = state.uiState.value.editorDraft.baseRevision!!
                repo.patchItem(
                    id = vaultNote.item.id,
                    baseRevision = baseRev,
                    title = "External Conflicting Vault Title",
                )

                state.updateEditorTitle("Unsaved Conflicting Vault Title")
                state.updateEditorContent("Unsaved Conflicting Vault Body", 3, 8)
                assertTrue(state.uiState.value.editorDraft.isDirty)

                assertFalse(state.lockVault())
                val abortedState = state.uiState.value
                assertTrue(abortedState.vaultUnlocked)
                assertFalse(abortedState.editorDraft.isLocked)
                assertTrue(abortedState.editorDraft.isDirty)
                assertEquals("Unsaved Conflicting Vault Title", abortedState.editorDraft.title)
                assertEquals("Unsaved Conflicting Vault Body", abortedState.editorDraft.content)
                assertNotNull(abortedState.lastError)
            }
        }
    }

    @Test
    fun persistedCredentialsRemainBoundToAuthenticatedEndpointAcrossDraftEditsAndLogout() = runTest {
        val blobsDir = tempFolder.newFolder("blobs-endpoint-binding").absolutePath
        TypicaRepository.openInMemory(blobsDir).use { repo ->
            val state = TypicaWorkspaceState(repo)
            state.bootstrapColdStart()

            val secretStore = InMemorySecretStore()
            secretStore.saveSecret(TypicaSecretAccounts.BEARER_TOKEN, "orphan_tok")
            val metadataStore = InMemoryAuthMetadataStore()
            val biometrics = FakeBiometricEvaluator(available = true, result = true)
            val vaultProtector = InMemoryVaultBiometricProtector(biometrics, secretStore)
            val passkeyAuthorizer = FakePasskeyAuthorizer()
            passkeyAuthorizer.createResult = Result.success(
                "{\"id\":\"cred_1\",\"rawId\":\"cred_1\",\"type\":\"public-key\",\"response\":{\"clientDataJSON\":\"Y2xpZW50\",\"attestationObject\":\"YXR0ZXN0\"}}"
            )
            val sessionCallbacks = mutableListOf<Pair<String?, String?>>()
            val transport = FakeAuthHttpTransport { req ->
                when {
                    req.url.endsWith("/v1/auth/login/password") -> HttpTransportResponse(
                        200,
                        "{\"owner\":{\"username\":\"nervouna\"},\"token\":\"tok_good_server\",\"token_id\":\"tid_1\",\"token_type\":\"session\",\"scopes\":[\"owner\"],\"expires_at\":null}".toByteArray(),
                    )
                    req.url.endsWith("/v1/auth/tokens") && req.method == "GET" -> HttpTransportResponse(
                        200,
                        "{\"tokens\":[]}".toByteArray(),
                    )
                    req.url.endsWith("/v1/auth/tokens") && req.method == "POST" -> HttpTransportResponse(
                        201,
                        "{\"id\":\"pat_1\",\"name\":\"CLI\",\"token\":\"pat_secret\",\"token_type\":\"pat\",\"scopes\":[\"items:read\"],\"folder_scope\":null,\"expires_at\":null,\"created_at\":1000}".toByteArray(),
                    )
                    req.url.endsWith("/v1/auth/tokens/pat_1") && req.method == "DELETE" -> HttpTransportResponse(
                        200,
                        "{\"ok\":true,\"id\":\"pat_1\",\"revoked_at\":2000}".toByteArray(),
                    )
                    req.url.endsWith("/v1/auth/passkey/register/options") -> HttpTransportResponse(
                        200,
                        "{\"challenge_id\":\"chg_1\",\"expires_at\":9999999,\"options\":{\"challenge\":\"AQIDBA\",\"rp\":{\"id\":\"good.example.com\",\"name\":\"Typica\"},\"user\":{\"id\":\"b3duZXI\",\"name\":\"nervouna\",\"displayName\":\"nervouna\"}}}".toByteArray(),
                    )
                    req.url.endsWith("/v1/auth/passkey/register/verify") -> HttpTransportResponse(
                        201,
                        "{\"verified\":true,\"credential_id\":\"cred_1\",\"device_name\":\"Phone\",\"credential_device_type\":\"multiDevice\",\"credential_backed_up\":true,\"created_at\":1234}".toByteArray(),
                    )
                    req.url.endsWith("/v1/auth/vault/params") && req.method == "GET" -> HttpTransportResponse(
                        404,
                        "{\"error\":\"not configured\"}".toByteArray(),
                    )
                    req.url.endsWith("/v1/auth/logout") && req.method == "POST" -> HttpTransportResponse(
                        200,
                        "{\"ok\":true}".toByteArray(),
                    )
                    else -> HttpTransportResponse(404, "{}".toByteArray())
                }
            }

            val authStore = TypicaAuthStore(
                workspaceState = state,
                secretStore = secretStore,
                metadataStore = metadataStore,
                biometrics = biometrics,
                vaultProtector = vaultProtector,
                passkeyAuthorizer = passkeyAuthorizer,
                apiClient = TypicaAuthApiClient(transport),
                onSessionChanged = { endpoint, token -> sessionCallbacks.add(endpoint to token) },
            )

            authStore.updateEndpointUrl("https://attacker.example.com")
            authStore.loadPersistedSessionIfUnlocked()
            assertFalse(authStore.uiState.value.isSignedIn)
            assertNull(authStore.uiState.value.authenticatedEndpointUrl)
            assertFalse(state.uiState.value.syncConfigured)

            authStore.updateEndpointUrl("https://good.example.com/")
            authStore.loginWithPassword("nervouna", "pw-123")
            assertEquals("https://good.example.com", authStore.uiState.value.authenticatedEndpointUrl)
            assertEquals("https://good.example.com", authStore.uiState.value.endpointUrl)
            assertEquals("https://good.example.com", metadataStore.getString("typica.auth.endpoint_url"))

            authStore.updateEndpointUrl("https://attacker.example.com")
            assertEquals("https://attacker.example.com", authStore.uiState.value.endpointUrl)
            assertEquals("https://good.example.com", authStore.uiState.value.authenticatedEndpointUrl)
            assertEquals("https://good.example.com", authStore.normalizedEndpointUrl)

            authStore.loadPersistedSessionIfUnlocked()
            assertTrue(authStore.uiState.value.isSignedIn)
            assertEquals("https://good.example.com", authStore.uiState.value.authenticatedEndpointUrl)
            assertEquals("https://good.example.com" to "tok_good_server", sessionCallbacks.last())

            transport.requests.clear()
            authStore.refreshTokens()
            authStore.createScopedToken("CLI", AuthTokenType.PAT, listOf(AuthTokenScope.ITEMS_READ))
            authStore.revokeToken("pat_1")
            authStore.registerPasskey("Phone")
            try {
                authStore.syncVaultParamsFromServer()
            } catch (_: AuthFlowException.HttpError) {
            }
            assertTrue(transport.requests.isNotEmpty())
            assertTrue(transport.requests.all { it.url.startsWith("https://good.example.com/") })
            assertFalse(transport.requests.any { it.url.contains("attacker.example.com") })

            transport.requests.clear()
            authStore.logout()
            assertEquals(1, transport.requests.size)
            assertEquals("https://good.example.com/v1/auth/logout", transport.requests.single().url)
            assertFalse(authStore.uiState.value.isSignedIn)
            assertNull(authStore.uiState.value.authenticatedEndpointUrl)
            assertNull(metadataStore.getString("typica.auth.endpoint_url"))
            assertNull(secretStore.readSecret(TypicaSecretAccounts.BEARER_TOKEN))

            secretStore.saveSecret(TypicaSecretAccounts.BEARER_TOKEN, "stale_token_after_logout")
            authStore.loadPersistedSessionIfUnlocked()
            assertFalse(authStore.uiState.value.isSignedIn)
            assertNull(authStore.uiState.value.authenticatedEndpointUrl)
            assertFalse(state.uiState.value.syncConfigured)
            transport.requests.clear()
            try {
                authStore.refreshTokens()
                fail("Expected NotSignedIn after logout")
            } catch (_: AuthFlowException.NotSignedIn) {
            }
            assertTrue(transport.requests.isEmpty())
        }
    }

    @Test
    fun triggerSyncBlockingRefreshesCleanSelectedNoteAndPreservesDirtyDraft() {
        val root = tempFolder.newFolder("sync-refresh-selected")
        val dbPath = File(root, "typica.db").absolutePath
        val blobsDir = File(root, "blobs").absolutePath

        TypicaRepository.open(dbPath, blobsDir).use { repo ->
            TypicaWorkspaceState(repo).use { state ->
                state.bootstrapColdStart()
                val note = state.createNote(title = "Local Title", content = "Local Body")
                requireNotNull(note)

                val pullResponse = java.util.concurrent.atomic.AtomicReference(
                    "{\"since_seq\":0,\"latest_seq\":1,\"has_more\":false,\"entries\":[],\"entities\":{\"items\":[],\"folders\":[],\"tags\":[],\"config\":[]}}"
                )

                ServerSocket(0, 1, InetAddress.getLoopbackAddress()).use { server ->
                    val serverThread = Thread {
                        while (!server.isClosed) {
                            val socket = runCatching { server.accept() }.getOrNull() ?: break
                            socket.use { sock ->
                                val (firstLine, bodyText) = readHttpRequest(sock.getInputStream())
                                val responseJson = if (firstLine.contains("/v1/sync/push")) {
                                    val pushObj = TypicaJsonCodec.parseObjectOrNull(bodyText)
                                    val mutations = (pushObj?.get("mutations") as? JsonValue.Array)?.elements.orEmpty()
                                    val resultItems = mutations.mapIndexed { idx, entry ->
                                        val m = (entry as? JsonValue.Object)?.entries
                                        val cid = TypicaJsonCodec.asString(m?.get("client_mutation_id")) ?: "cid_$idx"
                                        val entityType = TypicaJsonCodec.asString(m?.get("entity_type")) ?: "item"
                                        val entityId = TypicaJsonCodec.asString(m?.get("entity_id")) ?: note.item.id
                                        val op = TypicaJsonCodec.asString(m?.get("op")) ?: "upsert"
                                        JsonValue.Object(
                                            mapOf(
                                                "client_mutation_id" to JsonValue.Str(cid),
                                                "status" to JsonValue.Str("applied"),
                                                "replayed" to JsonValue.Bool(false),
                                                "entity_type" to JsonValue.Str(entityType),
                                                "entity_id" to JsonValue.Str(entityId),
                                                "op" to JsonValue.Str(op),
                                                "revision" to JsonValue.Num("1"),
                                                "seq" to JsonValue.Num("1"),
                                            )
                                        )
                                    }
                                    TypicaJsonCodec.encode(
                                        JsonValue.Object(
                                            mapOf(
                                                "results" to JsonValue.Array(resultItems),
                                                "conflicts" to JsonValue.Array(emptyList()),
                                                "latest_seq" to JsonValue.Num("1"),
                                            )
                                        )
                                    )
                                } else {
                                    pullResponse.get()
                                }
                                val responseBytes = responseJson.toByteArray(Charsets.UTF_8)
                                val response =
                                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: ${responseBytes.size}\r\nConnection: close\r\n\r\n"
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

                    state.configureSync("http://127.0.0.1:${server.localPort}", "pat_test", "android")
                    assertNotNull(state.triggerSyncBlocking())
                    assertEquals(0uL, state.uiState.value.outboxPending)
                    assertFalse(state.uiState.value.editorDraft.isDirty)
                    val tokenBeforePull = state.uiState.value.editorDraft.detailSyncToken

                    val remoteRev2Json = TypicaJsonCodec.encode(
                        JsonValue.Object(
                            mapOf(
                                "since_seq" to JsonValue.Num("1"),
                                "latest_seq" to JsonValue.Num("2"),
                                "has_more" to JsonValue.Bool(false),
                                "entries" to JsonValue.Array(
                                    listOf(
                                        JsonValue.Object(
                                            mapOf(
                                                "seq" to JsonValue.Num("2"),
                                                "entity_type" to JsonValue.Str("item"),
                                                "entity_id" to JsonValue.Str(note.item.id),
                                                "op" to JsonValue.Str("upsert"),
                                                "payload" to JsonValue.Null,
                                                "created_at" to JsonValue.Num("1700000001000"),
                                            )
                                        )
                                    )
                                ),
                                "entities" to JsonValue.Object(
                                    mapOf(
                                        "items" to JsonValue.Array(
                                            listOf(
                                                JsonValue.Object(
                                                    mapOf(
                                                        "id" to JsonValue.Str(note.item.id),
                                                        "kind" to JsonValue.Str("markdown"),
                                                        "mime_type" to JsonValue.Str("text/markdown"),
                                                        "title" to JsonValue.Str("Remote Updated Title"),
                                                        "content_inline" to JsonValue.Str("Remote Updated Body"),
                                                        "folder_id" to JsonValue.Null,
                                                        "encryption_mode" to JsonValue.Str("none"),
                                                        "ai_index_status" to JsonValue.Str("disabled"),
                                                        "pinned" to JsonValue.Bool(false),
                                                        "revision" to JsonValue.Num("2"),
                                                        "created_at" to JsonValue.Num(note.item.createdAt.toString()),
                                                        "updated_at" to JsonValue.Num("1700000001000"),
                                                        "deleted_at" to JsonValue.Null,
                                                        "tags" to JsonValue.Array(emptyList()),
                                                        "backlinks" to JsonValue.Array(emptyList()),
                                                        "outgoing_links" to JsonValue.Array(emptyList()),
                                                    )
                                                )
                                            )
                                        ),
                                        "folders" to JsonValue.Array(emptyList()),
                                        "tags" to JsonValue.Array(emptyList()),
                                        "config" to JsonValue.Array(emptyList()),
                                    )
                                ),
                            )
                        )
                    )
                    pullResponse.set(remoteRev2Json)

                    assertNotNull(state.triggerSyncBlocking())
                    val afterCleanPull = state.uiState.value
                    assertEquals("Remote Updated Title", afterCleanPull.selectedItemDetail?.item?.title)
                    assertEquals("Remote Updated Body", afterCleanPull.selectedItemDetail?.item?.contentInline)
                    assertEquals(2uL, afterCleanPull.selectedItemDetail?.item?.revision)
                    assertEquals("Remote Updated Title", afterCleanPull.editorDraft.title)
                    assertEquals("Remote Updated Body", afterCleanPull.editorDraft.content)
                    assertEquals(2uL, afterCleanPull.editorDraft.baseRevision)
                    assertFalse(afterCleanPull.editorDraft.isDirty)
                    assertNotEquals(tokenBeforePull, afterCleanPull.editorDraft.detailSyncToken)

                    state.updateEditorTitle("Dirty Local Title")
                    state.updateEditorContent("Dirty Local Body", 5, 5)
                    assertTrue(state.uiState.value.editorDraft.isDirty)
                    val dirtyToken = state.uiState.value.editorDraft.detailSyncToken

                    val remoteRev3Json = TypicaJsonCodec.encode(
                        JsonValue.Object(
                            mapOf(
                                "since_seq" to JsonValue.Num("2"),
                                "latest_seq" to JsonValue.Num("3"),
                                "has_more" to JsonValue.Bool(false),
                                "entries" to JsonValue.Array(
                                    listOf(
                                        JsonValue.Object(
                                            mapOf(
                                                "seq" to JsonValue.Num("3"),
                                                "entity_type" to JsonValue.Str("item"),
                                                "entity_id" to JsonValue.Str(note.item.id),
                                                "op" to JsonValue.Str("upsert"),
                                                "payload" to JsonValue.Null,
                                                "created_at" to JsonValue.Num("1700000002000"),
                                            )
                                        )
                                    )
                                ),
                                "entities" to JsonValue.Object(
                                    mapOf(
                                        "items" to JsonValue.Array(
                                            listOf(
                                                JsonValue.Object(
                                                    mapOf(
                                                        "id" to JsonValue.Str(note.item.id),
                                                        "kind" to JsonValue.Str("markdown"),
                                                        "mime_type" to JsonValue.Str("text/markdown"),
                                                        "title" to JsonValue.Str("Remote Revision 3"),
                                                        "content_inline" to JsonValue.Str("Remote Body 3"),
                                                        "folder_id" to JsonValue.Null,
                                                        "encryption_mode" to JsonValue.Str("none"),
                                                        "ai_index_status" to JsonValue.Str("disabled"),
                                                        "pinned" to JsonValue.Bool(false),
                                                        "revision" to JsonValue.Num("3"),
                                                        "created_at" to JsonValue.Num(note.item.createdAt.toString()),
                                                        "updated_at" to JsonValue.Num("1700000002000"),
                                                        "deleted_at" to JsonValue.Null,
                                                        "tags" to JsonValue.Array(emptyList()),
                                                        "backlinks" to JsonValue.Array(emptyList()),
                                                        "outgoing_links" to JsonValue.Array(emptyList()),
                                                    )
                                                )
                                            )
                                        ),
                                        "folders" to JsonValue.Array(emptyList()),
                                        "tags" to JsonValue.Array(emptyList()),
                                        "config" to JsonValue.Array(emptyList()),
                                    )
                                ),
                            )
                        )
                    )
                    pullResponse.set(remoteRev3Json)

                    assertNotNull(state.triggerSyncBlocking())
                    val afterDirtyPull = state.uiState.value
                    assertTrue(afterDirtyPull.editorDraft.isDirty)
                    assertEquals("Dirty Local Title", afterDirtyPull.editorDraft.title)
                    assertEquals("Dirty Local Body", afterDirtyPull.editorDraft.content)
                    assertEquals(2uL, afterDirtyPull.editorDraft.baseRevision)
                    assertEquals(dirtyToken, afterDirtyPull.editorDraft.detailSyncToken)
                    assertEquals("Remote Revision 3", repo.getItem(note.item.id)?.item?.title)

                    server.close()
                    serverThread.join(5_000L)
                }
            }
        }
    }

    private fun readHttpRequest(input: java.io.InputStream): Pair<String, String> {
        val buffer = java.io.ByteArrayOutputStream()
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

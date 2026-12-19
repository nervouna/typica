package io.damao.typica.auth

import io.damao.typica.data.unwrapFfiErrorMessage
import io.damao.typica.state.TypicaWorkspaceState
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import uniffi.typica_ffi.FfiVaultRotationResult
import uniffi.typica_ffi.FfiVaultSetupResult
import java.net.URI
import java.util.concurrent.atomic.AtomicInteger

data class AuthUiState(
    val endpointUrl: String = "",
    val authenticatedEndpointUrl: String? = null,
    val signedInUsername: String? = null,
    val isSignedIn: Boolean = false,
    val passkeys: List<PasskeyRecord> = emptyList(),
    val tokens: List<AuthTokenRecord> = emptyList(),
    val lastCreatedRawToken: String? = null,
    val lastPasswordRotation: ChangePasswordResponse? = null,
    val formResetNonce: Int = 0,
    val biometricAppUnlockEnabled: Boolean = true,
    val biometricVaultUnlockEnabled: Boolean = false,
    val canUseBiometrics: Boolean = false,
    val pendingRecoverySetup: FfiVaultSetupResult? = null,
    val lastVaultRotationResult: FfiVaultRotationResult? = null,
    val incompleteRotationWarning: String? = null,
    val vaultServerSyncPending: Boolean = false,
    val isBusy: Boolean = false,
    val statusMessage: String? = null,
    val errorMessage: String? = null,
)

class TypicaAuthStore(
    private val workspaceState: TypicaWorkspaceState,
    private val secretStore: TypicaSecretStore,
    private val metadataStore: AuthMetadataStore,
    private val biometrics: TypicaBiometricEvaluating,
    private val vaultProtector: VaultBiometricSecretProtector,
    passkeyAuthorizer: PasskeyAuthorizer,
    private val apiClient: TypicaAuthApiClient = TypicaAuthApiClient(),
    private val onSessionChanged: ((endpoint: String?, token: String?) -> Unit)? = null,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
) {
    private val passkeyCoordinator = PasskeyCoordinator(apiClient = apiClient, authorizer = passkeyAuthorizer)
    private val storeSupervisor = SupervisorJob()
    private val storeScope = CoroutineScope(storeSupervisor + ioDispatcher)
    private val rotationMutex = Mutex()
    private val activeBusyCount = AtomicInteger(0)
    private val authStateGeneration = AtomicInteger(0)
    private val deferredRecoveryLock = Any()
    private var deferredRecoverySetupWhileLocked: FfiVaultSetupResult? = null
    private var deferredRotationResultWhileLocked: FfiVaultRotationResult? = null

    private val _uiState = MutableStateFlow(
        run {
            val persistedEndpoint = metadataStore.getString(KEY_ENDPOINT_URL)
                ?.let { runCatching { TypicaAuthApiClient.normalizeEndpoint(it).toString() }.getOrNull() }
            AuthUiState(
                endpointUrl = persistedEndpoint.orEmpty(),
                authenticatedEndpointUrl = persistedEndpoint,
                signedInUsername = metadataStore.getString(KEY_USERNAME),
                biometricAppUnlockEnabled = isBiometricAppUnlockEnabled(metadataStore),
                biometricVaultUnlockEnabled = metadataStore.getBoolean(KEY_BIOMETRIC_VAULT_UNLOCK, false),
                canUseBiometrics = biometrics.canEvaluateBiometrics(),
                vaultServerSyncPending = metadataStore.getBoolean(KEY_VAULT_SERVER_SYNC_PENDING, false),
            )
        }
    )
    val uiState: StateFlow<AuthUiState> = _uiState.asStateFlow()

    val normalizedEndpointUrl: String
        get() = persistedAuthenticatedEndpoint()?.toString().orEmpty()

    init {
        storeScope.launch {
            var wasLocked = workspaceState.uiState.value.isAppLocked
            workspaceState.uiState.collect { wsState ->
                val isLocked = wsState.isAppLocked
                if (wasLocked && !isLocked) {
                    restoreDeferredRecoveryMaterialIfUnlocked()
                } else if (!wasLocked && isLocked) {
                    synchronized(deferredRecoveryLock) {
                        if (workspaceState.uiState.value.isAppLocked) {
                            authStateGeneration.incrementAndGet()
                            clearSensitiveTransientState()
                        }
                    }
                }
                wasLocked = isLocked
            }
        }
    }

    fun updateEndpointUrl(raw: String) {
        _uiState.update { it.copy(endpointUrl = raw) }
    }

    fun clearError() {
        _uiState.update { it.copy(errorMessage = null) }
    }

    fun refreshCapabilities() {
        _uiState.update { it.copy(canUseBiometrics = biometrics.canEvaluateBiometrics()) }
    }

    fun loadPersistedSessionIfUnlocked() {
        if (workspaceState.uiState.value.isAppLocked) {
            return
        }
        restoreDeferredRecoveryMaterialIfUnlocked()
        val endpoint = persistedAuthenticatedEndpoint()
        val token = secretStore.readSecret(TypicaSecretAccounts.BEARER_TOKEN)?.takeIf { it.isNotBlank() }
        if (endpoint == null || token == null) {
            authStateGeneration.incrementAndGet()
            _uiState.update {
                it.copy(
                    isSignedIn = false,
                    authenticatedEndpointUrl = null,
                    passkeys = emptyList(),
                    tokens = emptyList(),
                    lastCreatedRawToken = null,
                    lastPasswordRotation = null,
                    formResetNonce = it.formResetNonce + 1,
                )
            }
            onSessionChanged?.invoke(null, null)
            return
        }
        val endpointStr = endpoint.toString()
        val previousEndpoint = _uiState.value.authenticatedEndpointUrl
        val sessionEndpointChanged = previousEndpoint != null && previousEndpoint != endpointStr
        if (sessionEndpointChanged) {
            authStateGeneration.incrementAndGet()
        }
        workspaceState.configureSync(
            baseUrl = endpointStr,
            bearerToken = token,
            deviceId = "android-client",
        )
        _uiState.update {
            it.copy(
                isSignedIn = true,
                authenticatedEndpointUrl = endpointStr,
                endpointUrl = it.endpointUrl.ifBlank { endpointStr },
                passkeys = if (sessionEndpointChanged) emptyList() else it.passkeys,
                tokens = if (sessionEndpointChanged) emptyList() else it.tokens,
                lastCreatedRawToken = if (sessionEndpointChanged) null else it.lastCreatedRawToken,
                lastPasswordRotation = if (sessionEndpointChanged) null else it.lastPasswordRotation,
                formResetNonce = if (sessionEndpointChanged) it.formResetNonce + 1 else it.formResetNonce,
            )
        }
        onSessionChanged?.invoke(endpointStr, token)
    }

    fun configureManualPat(endpoint: String, token: String) {
        try {
            val normalized = TypicaAuthApiClient.normalizeEndpoint(endpoint)
            val trimmedToken = token.trim()
            if (trimmedToken.isEmpty()) {
                throw AuthFlowException.InvalidInput("Bearer token must not be empty.")
            }
            applyAuthenticatedSession(
                endpoint = normalized,
                token = trimmedToken,
                username = _uiState.value.signedInUsername ?: "PAT Owner",
            )
            _uiState.update {
                it.copy(
                    statusMessage = "Sync endpoint and PAT saved to Android Keystore.",
                    errorMessage = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update { it.copy(errorMessage = err.message ?: "Invalid endpoint or token.") }
            throw err
        }
    }

    suspend fun setupOwner(
        username: String,
        password: String,
        bootstrapSecret: String?,
        deviceName: String? = "Typica Android",
    ) {
        val endpoint = TypicaAuthApiClient.normalizeEndpoint(_uiState.value.endpointUrl)
        setBusy(true)
        try {
            val response = apiClient.setupOwner(
                endpoint = endpoint,
                username = username.trim(),
                password = password,
                bootstrapSecret = bootstrapSecret,
                deviceName = deviceName,
            )
            applyAuthenticatedSession(
                endpoint = endpoint,
                token = response.token,
                username = response.owner.username,
            )
            _uiState.update {
                it.copy(
                    statusMessage = "Initialized owner ${response.owner.username}.",
                    errorMessage = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update { it.copy(errorMessage = err.message ?: "Owner setup failed") }
            throw err
        } finally {
            setBusy(false)
        }
    }

    suspend fun loginWithPassword(
        username: String,
        password: String,
        deviceName: String? = "Typica Android",
    ) {
        val endpoint = TypicaAuthApiClient.normalizeEndpoint(_uiState.value.endpointUrl)
        setBusy(true)
        try {
            val response = apiClient.loginWithPassword(
                endpoint = endpoint,
                username = username.trim(),
                password = password,
                deviceName = deviceName,
            )
            applyAuthenticatedSession(
                endpoint = endpoint,
                token = response.token,
                username = response.owner.username,
            )
            _uiState.update {
                it.copy(
                    statusMessage = "Signed in as ${response.owner.username}.",
                    errorMessage = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update { it.copy(errorMessage = err.message ?: "Login failed") }
            throw err
        } finally {
            setBusy(false)
        }
    }

    suspend fun registerPasskey(deviceName: String): PasskeyRegisterVerifyResponse {
        val endpoint = requireAuthenticatedEndpoint()
        val token = requireBearerToken()
        val resolvedDevice = deviceName.trim().ifEmpty { "Android Passkey" }
        setBusy(true)
        return try {
            val response = passkeyCoordinator.registerPasskey(
                endpoint = endpoint,
                token = token,
                deviceName = resolvedDevice,
            )
            _uiState.update {
                it.copy(
                    statusMessage = "Registered passkey ${response.deviceName}.",
                    errorMessage = null,
                )
            }
            response
        } catch (err: Throwable) {
            _uiState.update { it.copy(errorMessage = err.message ?: "Passkey registration failed") }
            throw err
        } finally {
            setBusy(false)
        }
    }

    suspend fun loginWithPasskey() {
        val endpoint = TypicaAuthApiClient.normalizeEndpoint(_uiState.value.endpointUrl)
        setBusy(true)
        try {
            val response = passkeyCoordinator.signInWithPasskey(endpoint)
            applyAuthenticatedSession(
                endpoint = endpoint,
                token = response.token,
                username = response.owner.username,
            )
            _uiState.update {
                it.copy(
                    statusMessage = "Signed in with passkey as ${response.owner.username}.",
                    errorMessage = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update { it.copy(errorMessage = err.message ?: "Passkey sign-in failed") }
            throw err
        } finally {
            setBusy(false)
        }
    }

    suspend fun logout() {
        authStateGeneration.incrementAndGet()
        setBusy(true)
        try {
            val endpoint = persistedAuthenticatedEndpoint()
            val token = secretStore.readSecret(TypicaSecretAccounts.BEARER_TOKEN)?.takeIf { it.isNotBlank() }
            if (endpoint != null && token != null) {
                runCatching { apiClient.logout(endpoint, token) }
            }
            secretStore.deleteSecret(TypicaSecretAccounts.BEARER_TOKEN)
            metadataStore.putString(KEY_ENDPOINT_URL, null)
            metadataStore.putString(KEY_USERNAME, null)
            workspaceState.clearSyncConfiguration()
            onSessionChanged?.invoke(null, null)
            synchronized(deferredRecoveryLock) {
                deferredRecoverySetupWhileLocked = null
                deferredRotationResultWhileLocked = null
                _uiState.update {
                    it.copy(
                        authenticatedEndpointUrl = null,
                        signedInUsername = null,
                        isSignedIn = false,
                        passkeys = emptyList(),
                        tokens = emptyList(),
                        lastCreatedRawToken = null,
                        lastPasswordRotation = null,
                        formResetNonce = it.formResetNonce + 1,
                        pendingRecoverySetup = null,
                        lastVaultRotationResult = null,
                        statusMessage = "Signed out.",
                        errorMessage = null,
                    )
                }
            }
        } finally {
            setBusy(false)
        }
    }

    suspend fun refreshPasskeys() {
        val endpoint = requireAuthenticatedEndpoint()
        val token = requireBearerToken()
        val generation = authStateGeneration.get()
        setBusy(true)
        try {
            val list = apiClient.listPasskeys(endpoint, token)
            if (authStateGeneration.get() != generation) {
                return
            }
            _uiState.update { it.copy(passkeys = list, errorMessage = null) }
        } catch (err: Throwable) {
            if (authStateGeneration.get() == generation && err !is CancellationException) {
                _uiState.update {
                    it.copy(
                        errorMessage = formatPasskeyOrPasswordError(err, AuthManagementAction.LIST_PASSKEYS),
                        statusMessage = null,
                    )
                }
            }
            throw err
        } finally {
            setBusy(false)
        }
    }

    suspend fun revokePasskey(id: String): RevokePasskeyResponse {
        val trimmedId = id.trim()
        if (trimmedId.isEmpty()) {
            val err = AuthFlowException.InvalidInput("Passkey credential ID must not be empty.")
            _uiState.update { it.copy(errorMessage = err.message, statusMessage = null) }
            throw err
        }
        val endpoint = requireAuthenticatedEndpoint()
        val token = requireBearerToken()
        val generation = authStateGeneration.get()
        val existingName = _uiState.value.passkeys.firstOrNull { it.credentialId == trimmedId }?.deviceName
        setBusy(true)
        return try {
            val response = apiClient.revokePasskey(endpoint, token, trimmedId)
            if (authStateGeneration.get() == generation) {
                val label = existingName?.takeIf { it.isNotBlank() } ?: trimmedId
                _uiState.update { current ->
                    current.copy(
                        passkeys = current.passkeys.filterNot { it.credentialId == trimmedId },
                        statusMessage = "Revoked passkey $label.",
                        errorMessage = null,
                    )
                }
            }
            response
        } catch (err: Throwable) {
            if (authStateGeneration.get() == generation && err !is CancellationException) {
                _uiState.update {
                    it.copy(
                        errorMessage = formatPasskeyOrPasswordError(err, AuthManagementAction.REVOKE_PASSKEY),
                        statusMessage = null,
                    )
                }
            }
            throw err
        } finally {
            setBusy(false)
        }
    }

    suspend fun changePassword(
        currentPassword: String,
        newPassword: String,
        confirmation: String? = null,
        revokeOtherSessions: Boolean = true,
    ): ChangePasswordResponse {
        if (currentPassword.isEmpty()) {
            val err = AuthFlowException.InvalidInput("Current password must not be empty.")
            _uiState.update { it.copy(errorMessage = err.message, statusMessage = null) }
            throw err
        }
        if (newPassword.length < 8) {
            val err = AuthFlowException.InvalidInput("New password must be at least 8 characters.")
            _uiState.update { it.copy(errorMessage = err.message, statusMessage = null) }
            throw err
        }
        if (newPassword.length > 1024) {
            val err = AuthFlowException.InvalidInput("New password must be at most 1024 characters.")
            _uiState.update { it.copy(errorMessage = err.message, statusMessage = null) }
            throw err
        }
        if (confirmation != null && newPassword != confirmation) {
            val err = AuthFlowException.InvalidInput("New password and confirmation do not match.")
            _uiState.update { it.copy(errorMessage = err.message, statusMessage = null) }
            throw err
        }
        val endpoint = requireAuthenticatedEndpoint()
        val token = requireBearerToken()
        val generation = authStateGeneration.get()
        setBusy(true)
        return try {
            val response = apiClient.changePassword(
                endpoint = endpoint,
                token = token,
                currentPassword = currentPassword,
                newPassword = newPassword,
                revokeOtherSessions = revokeOtherSessions,
            )
            if (authStateGeneration.get() == generation) {
                val sessionWord = if (response.revokedSessions == 1) "session" else "sessions"
                _uiState.update { current ->
                    current.copy(
                        lastPasswordRotation = response,
                        statusMessage = "Owner password updated (${response.revokedSessions} other $sessionWord revoked).",
                        errorMessage = null,
                    )
                }
            }
            response
        } catch (err: Throwable) {
            if (authStateGeneration.get() == generation && err !is CancellationException) {
                _uiState.update {
                    it.copy(
                        errorMessage = formatPasskeyOrPasswordError(err, AuthManagementAction.CHANGE_PASSWORD),
                        statusMessage = null,
                    )
                }
            }
            throw err
        } finally {
            setBusy(false)
        }
    }

    suspend fun refreshTokens() {
        val endpoint = requireAuthenticatedEndpoint()
        val token = requireBearerToken()
        setBusy(true)
        try {
            val list = apiClient.listTokens(endpoint, token)
            _uiState.update { it.copy(tokens = list, errorMessage = null) }
        } catch (err: Throwable) {
            _uiState.update { it.copy(errorMessage = err.message ?: "Failed to load tokens") }
            throw err
        } finally {
            setBusy(false)
        }
    }

    suspend fun createScopedToken(
        name: String,
        tokenType: AuthTokenType,
        scopes: List<AuthTokenScope>,
        folderScope: List<String>? = null,
        expiresInSeconds: Int? = null,
    ): CreatedTokenResponse {
        val endpoint = requireAuthenticatedEndpoint()
        val token = requireBearerToken()
        setBusy(true)
        return try {
            val created = apiClient.createToken(
                endpoint = endpoint,
                token = token,
                name = name.trim(),
                tokenType = tokenType,
                scopes = scopes,
                folderScope = folderScope,
                expiresInSeconds = expiresInSeconds,
            )
            _uiState.update {
                it.copy(
                    lastCreatedRawToken = created.token,
                    statusMessage = "Created ${created.tokenType.uppercase()} token ${created.name}.",
                    errorMessage = null,
                )
            }
            created
        } catch (err: Throwable) {
            _uiState.update { it.copy(errorMessage = err.message ?: "Failed to create token") }
            throw err
        } finally {
            setBusy(false)
        }
    }

    suspend fun revokeToken(id: String) {
        val endpoint = requireAuthenticatedEndpoint()
        val token = requireBearerToken()
        setBusy(true)
        try {
            apiClient.revokeToken(endpoint, token, id)
            _uiState.update { current ->
                current.copy(
                    tokens = current.tokens.filterNot { it.id == id },
                    statusMessage = "Revoked token $id.",
                    errorMessage = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update { it.copy(errorMessage = err.message ?: "Failed to revoke token") }
            throw err
        } finally {
            setBusy(false)
        }
    }

    fun setLocalPin(pin: String, confirmation: String) {
        if (pin != confirmation) {
            val err = AuthFlowException.InvalidInput("PIN and confirmation do not match.")
            _uiState.update { it.copy(errorMessage = err.message) }
            throw err
        }
        try {
            workspaceState.setLocalPin(pin)
            _uiState.update {
                it.copy(
                    statusMessage = "Local device PIN configured.",
                    errorMessage = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update { it.copy(errorMessage = err.message ?: "Invalid local PIN.") }
            throw err
        }
    }

    fun unlockAppWithPin(pin: String): Boolean {
        val unlocked = workspaceState.unlockAppWithPin(pin)
        if (unlocked) {
            loadPersistedSessionIfUnlocked()
            restoreDeferredRecoveryMaterialIfUnlocked()
            _uiState.update { it.copy(errorMessage = null) }
        } else {
            _uiState.update {
                it.copy(errorMessage = workspaceState.uiState.value.lastError ?: "Incorrect PIN.")
            }
        }
        return unlocked
    }

    suspend fun unlockAppWithBiometrics(): Boolean {
        if (!_uiState.value.biometricAppUnlockEnabled) {
            return false
        }
        return try {
            val unlocked = workspaceState.unlockAppWithBiometrics(biometrics)
            if (unlocked) {
                loadPersistedSessionIfUnlocked()
                restoreDeferredRecoveryMaterialIfUnlocked()
                _uiState.update { it.copy(errorMessage = null) }
            }
            unlocked
        } catch (err: Throwable) {
            _uiState.update { it.copy(errorMessage = err.message ?: "Biometric unlock failed") }
            throw err
        }
    }

    fun setBiometricAppUnlockEnabled(enabled: Boolean) {
        metadataStore.putBoolean(KEY_BIOMETRIC_APP_UNLOCK, enabled)
        _uiState.update { it.copy(biometricAppUnlockEnabled = enabled) }
    }

    fun lockApp() {
        synchronized(deferredRecoveryLock) {
            val wasLocked = workspaceState.uiState.value.isAppLocked
            authStateGeneration.incrementAndGet()
            workspaceState.lockApp()
            if (!wasLocked) {
                deferredRecoverySetupWhileLocked = null
                deferredRotationResultWhileLocked = null
            }
            clearSensitiveTransientState()
        }
    }

    suspend fun setupPrivacyVault(
        passphrase: String,
        syncToServer: Boolean = true,
    ): FfiVaultSetupResult {
        if (passphrase.length < 8) {
            val err = AuthFlowException.InvalidInput("Vault passphrase must be at least 8 characters.")
            _uiState.update { it.copy(errorMessage = err.message) }
            throw err
        }
        setBusy(true)
        return try {
            val syncCredentials: Pair<URI, String>? = if (syncToServer) {
                val endpoint = persistedAuthenticatedEndpoint()
                val token = secretStore.readSecret(TypicaSecretAccounts.BEARER_TOKEN)?.takeIf { it.isNotBlank() }
                if (endpoint != null && token != null) {
                    val existing = apiClient.fetchVaultParams(endpoint, token)
                    if (existing.configured) {
                        val conflict = AuthFlowException.VaultAlreadyConfiguredOnServer()
                        _uiState.update { it.copy(errorMessage = conflict.message) }
                        throw conflict
                    }
                    endpoint to token
                } else if (_uiState.value.isSignedIn) {
                    val authErr = AuthFlowException.NotSignedIn()
                    _uiState.update { it.copy(errorMessage = authErr.message) }
                    throw authErr
                } else {
                    null
                }
            } else {
                null
            }

            val setup = workspaceState.setupVault(passphrase)
            _uiState.update { it.copy(pendingRecoverySetup = setup) }

            if (syncCredentials != null) {
                setVaultServerSyncPending(
                    pending = true,
                    salt = setup.vaultKdfSalt,
                    check = setup.vaultKeyCheck,
                )
                apiClient.setupVaultParams(
                    endpoint = syncCredentials.first,
                    token = syncCredentials.second,
                    vaultKdfSalt = setup.vaultKdfSalt,
                    vaultKeyCheck = setup.vaultKeyCheck,
                    overwrite = false,
                )
                setVaultServerSyncPending(false)
            } else {
                setVaultServerSyncPending(false)
            }

            _uiState.update {
                it.copy(
                    statusMessage = "Privacy Vault created. Save your 24-word recovery key.",
                    errorMessage = null,
                )
            }
            setup
        } catch (err: Throwable) {
            _uiState.update { it.copy(errorMessage = err.message ?: "Privacy Vault setup failed") }
            throw err
        } finally {
            setBusy(false)
        }
    }

    suspend fun retrySyncVaultParamsToServer(
        salt: String? = null,
        check: String? = null,
    ) {
        val endpoint = requireAuthenticatedEndpoint()
        val token = requireBearerToken()
        val pendingSetup = _uiState.value.pendingRecoverySetup
        val resolvedSalt = salt ?: pendingSetup?.vaultKdfSalt ?: metadataStore.getString(KEY_PENDING_VAULT_SALT)
        val resolvedCheck = check ?: pendingSetup?.vaultKeyCheck ?: metadataStore.getString(KEY_PENDING_VAULT_KEY_CHECK)
        if (resolvedSalt.isNullOrBlank() || resolvedCheck.isNullOrBlank()) {
            throw AuthFlowException.InvalidInput("No pending Privacy Vault parameters to sync.")
        }
        setBusy(true)
        try {
            apiClient.setupVaultParams(
                endpoint = endpoint,
                token = token,
                vaultKdfSalt = resolvedSalt,
                vaultKeyCheck = resolvedCheck,
                overwrite = false,
            )
            setVaultServerSyncPending(false)
            _uiState.update {
                it.copy(
                    statusMessage = "Synced Privacy Vault parameters to server.",
                    errorMessage = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update { it.copy(errorMessage = err.message ?: "Vault sync failed") }
            throw err
        } finally {
            setBusy(false)
        }
    }

    suspend fun syncVaultParamsFromServer() {
        val endpoint = requireAuthenticatedEndpoint()
        val token = requireBearerToken()
        setBusy(true)
        try {
            val params = apiClient.fetchVaultParams(endpoint, token)
            val salt = params.vaultKdfSalt
            val check = params.vaultKeyCheck
            if (!params.configured || salt.isNullOrBlank() || check.isNullOrBlank()) {
                throw AuthFlowException.VaultNotConfigured()
            }
            workspaceState.importVaultParams(salt, check)
            val pending = _uiState.value.pendingRecoverySetup
            if (pending != null && (pending.vaultKdfSalt != salt || pending.vaultKeyCheck != check)) {
                _uiState.update { it.copy(pendingRecoverySetup = null) }
            }
            setVaultServerSyncPending(false)
            _uiState.update {
                it.copy(
                    statusMessage = "Imported Privacy Vault parameters from server.",
                    errorMessage = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update { it.copy(errorMessage = err.message ?: "Failed to import vault parameters") }
            throw err
        } finally {
            setBusy(false)
        }
    }

    fun acknowledgeRecoveryKeySaved() {
        synchronized(deferredRecoveryLock) {
            deferredRecoverySetupWhileLocked = null
            deferredRotationResultWhileLocked = null
            _uiState.update {
                it.copy(
                    pendingRecoverySetup = null,
                    lastVaultRotationResult = null,
                )
            }
        }
    }

    fun clearIncompleteRotationWarning() {
        _uiState.update { it.copy(incompleteRotationWarning = null) }
    }

    fun unlockVault(passphrase: String): Boolean {
        val ok = workspaceState.unlockVault(passphrase)
        if (!ok) {
            _uiState.update { it.copy(errorMessage = "Incorrect Privacy Vault passphrase.") }
        } else {
            _uiState.update {
                it.copy(
                    statusMessage = "Privacy Vault unlocked.",
                    errorMessage = null,
                )
            }
        }
        return ok
    }

    fun unlockVaultWithRecoveryKey(recoveryInput: String): Boolean {
        val trimmed = recoveryInput.trim()
        if (trimmed.isEmpty()) {
            val err = AuthFlowException.InvalidInput("Enter your 24-word or Base32 recovery key.")
            _uiState.update { it.copy(errorMessage = err.message) }
            throw err
        }
        return try {
            val ok = workspaceState.unlockVaultWithRecoveryKey(trimmed)
            if (!ok) {
                _uiState.update { it.copy(errorMessage = "Incorrect Privacy Vault recovery key.") }
            } else {
                _uiState.update {
                    it.copy(
                        statusMessage = "Privacy Vault unlocked with recovery key.",
                        errorMessage = null,
                    )
                }
            }
            ok
        } catch (err: Throwable) {
            _uiState.update { it.copy(errorMessage = unwrapFfiErrorMessage(err)) }
            throw err
        }
    }

    suspend fun recoverVaultWithRemoteSync(
        recoveryInput: String,
        newPassphrase: String,
        actor: String = "android",
    ): FfiVaultRotationResult {
        val trimmedRecovery = recoveryInput.trim()
        if (trimmedRecovery.isEmpty()) {
            val err = AuthFlowException.InvalidInput("Enter your 24-word or Base32 recovery key.")
            _uiState.update { it.copy(errorMessage = err.message) }
            throw err
        }
        if (newPassphrase.length < 8) {
            val err = AuthFlowException.InvalidInput("Vault passphrase must be at least 8 characters.")
            _uiState.update { it.copy(errorMessage = err.message) }
            throw err
        }
        setBusy(true)
        val deferred = storeScope.async {
            try {
                rotationMutex.withLock {
                    if (_uiState.value.isSignedIn && !workspaceState.uiState.value.syncConfigured) {
                        val endpoint = persistedAuthenticatedEndpoint()
                        val token = secretStore.readSecret(TypicaSecretAccounts.BEARER_TOKEN)?.takeIf { it.isNotBlank() }
                        if (endpoint == null || token == null) {
                            throw AuthFlowException.NotSignedIn()
                        }
                        workspaceState.configureSync(
                            baseUrl = endpoint.toString(),
                            bearerToken = token,
                            deviceId = "android-client",
                        )
                    }
                    val result = workspaceState.recoverVaultWithRemoteSync(
                        recoveryInput = trimmedRecovery,
                        newPassphrase = newPassphrase,
                        actor = actor,
                    )
                    vaultProtector.clearProtectedPassphrase()
                    metadataStore.putBoolean(KEY_BIOMETRIC_VAULT_UNLOCK, false)
                    setVaultServerSyncPending(false)
                    val setupView = FfiVaultSetupResult(
                        vaultKdfSalt = result.vaultKdfSalt,
                        vaultKeyCheck = result.vaultKeyCheck,
                        recoveryKeyMnemonic = result.recoveryKeyMnemonic,
                        recoveryKeyBase32 = result.recoveryKeyBase32,
                    )
                    val warning = if (result.incompleteRemoteRotation) {
                        buildString {
                            append("Vault credentials rotated, but ")
                            append(result.pendingOutbox)
                            append(" rekeyed item(s) remain in the outbox")
                            result.pushError?.takeIf { it.isNotBlank() }?.let { detail ->
                                append(" (")
                                append(detail)
                                append(")")
                            }
                            append(". Save your new recovery key and run Sync to finish pushing rekeyed items.")
                        }
                    } else {
                        null
                    }
                    val status = when {
                        result.incompleteRemoteRotation ->
                            "Vault passphrase rotated; ${result.pendingOutbox} outbox item(s) pending Sync push. Save your new recovery key."
                        result.syncedRemote ->
                            "Privacy Vault passphrase rotated and synced (${result.rekeyedItems} items, ${result.rekeyedRevisionsCount} revisions). Save your new 24-word recovery key."
                        else ->
                            "Privacy Vault passphrase rotated locally. Save your new 24-word recovery key."
                    }
                    synchronized(deferredRecoveryLock) {
                        val appLocked = workspaceState.uiState.value.isAppLocked
                        if (appLocked) {
                            deferredRecoverySetupWhileLocked = setupView
                            deferredRotationResultWhileLocked = result
                            _uiState.update {
                                it.copy(
                                    biometricVaultUnlockEnabled = false,
                                    pendingRecoverySetup = null,
                                    lastVaultRotationResult = null,
                                    incompleteRotationWarning = warning,
                                    statusMessage = status,
                                    errorMessage = null,
                                )
                            }
                        } else {
                            deferredRecoverySetupWhileLocked = null
                            deferredRotationResultWhileLocked = null
                            _uiState.update {
                                it.copy(
                                    biometricVaultUnlockEnabled = false,
                                    pendingRecoverySetup = setupView,
                                    lastVaultRotationResult = result,
                                    incompleteRotationWarning = warning,
                                    statusMessage = status,
                                    errorMessage = null,
                                )
                            }
                        }
                    }
                    result
                }
            } catch (err: Throwable) {
                if (err !is CancellationException) {
                    _uiState.update { it.copy(errorMessage = unwrapFfiErrorMessage(err)) }
                }
                throw err
            } finally {
                setBusy(false)
            }
        }
        return deferred.await()
    }

    suspend fun syncPendingVaultRotation(): Boolean {
        setBusy(true)
        return try {
            val report = withContext(ioDispatcher) {
                workspaceState.triggerSyncBlocking()
            }
            val after = workspaceState.uiState.value
            if (report != null && after.outboxPending == 0uL && report.pushedRejected == 0uL) {
                _uiState.update {
                    it.copy(
                        incompleteRotationWarning = null,
                        statusMessage = "Synced pending rekeyed vault items.",
                        errorMessage = null,
                    )
                }
                true
            } else {
                val errMsg = after.syncError ?: "Sync did not finish flushing pending outbox items (${after.outboxPending} remaining)."
                _uiState.update { it.copy(errorMessage = errMsg) }
                false
            }
        } finally {
            setBusy(false)
        }
    }

    suspend fun enableBiometricVaultUnlock(passphrase: String) {
        val verified = workspaceState.unlockVault(passphrase)
        if (!verified) {
            val err = AuthFlowException.InvalidInput("Passphrase could not verify Privacy Vault.")
            _uiState.update { it.copy(errorMessage = err.message) }
            throw err
        }
        setBusy(true)
        try {
            vaultProtector.protectPassphrase(passphrase)
            metadataStore.putBoolean(KEY_BIOMETRIC_VAULT_UNLOCK, true)
            _uiState.update {
                it.copy(
                    biometricVaultUnlockEnabled = true,
                    statusMessage = "Enabled Keystore biometric unlock for Privacy Vault.",
                    errorMessage = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update { it.copy(errorMessage = err.message ?: "Failed to enable biometric vault unlock") }
            throw err
        } finally {
            setBusy(false)
        }
    }

    fun disableBiometricVaultUnlock() {
        vaultProtector.clearProtectedPassphrase()
        metadataStore.putBoolean(KEY_BIOMETRIC_VAULT_UNLOCK, false)
        _uiState.update {
            it.copy(
                biometricVaultUnlockEnabled = false,
                statusMessage = "Disabled biometric unlock for Privacy Vault.",
                errorMessage = null,
            )
        }
    }

    suspend fun unlockVaultWithBiometrics(): Boolean {
        if (!_uiState.value.biometricVaultUnlockEnabled || !vaultProtector.isSupported()) {
            val err = AuthFlowException.BiometricsUnavailable()
            _uiState.update { it.copy(errorMessage = err.message) }
            throw err
        }
        setBusy(true)
        return try {
            val passphrase = vaultProtector.unprotectPassphrase() ?: return false
            if (passphrase.isEmpty()) {
                throw AuthFlowException.InvalidInput("No cached vault passphrase found in Keystore.")
            }
            unlockVault(passphrase)
        } catch (err: AuthFlowException.BiometricKeyInvalidated) {
            metadataStore.putBoolean(KEY_BIOMETRIC_VAULT_UNLOCK, false)
            _uiState.update {
                it.copy(
                    biometricVaultUnlockEnabled = false,
                    errorMessage = err.message,
                )
            }
            throw err
        } catch (err: Throwable) {
            _uiState.update { it.copy(errorMessage = err.message ?: "Biometric vault unlock failed") }
            throw err
        } finally {
            setBusy(false)
        }
    }

    fun lockVault(): Boolean {
        if (!workspaceState.lockVault()) {
            _uiState.update {
                it.copy(
                    errorMessage = workspaceState.uiState.value.lastError
                        ?: "Failed to save unsaved edits before locking Privacy Vault.",
                )
            }
            return false
        }
        synchronized(deferredRecoveryLock) {
            deferredRecoverySetupWhileLocked = null
            deferredRotationResultWhileLocked = null
        }
        clearSensitiveTransientState()
        _uiState.update {
            it.copy(
                statusMessage = "Privacy Vault locked and decrypted state redacted.",
                errorMessage = null,
            )
        }
        return true
    }

    fun clearSensitiveTransientState() {
        _uiState.update {
            it.copy(
                passkeys = emptyList(),
                lastCreatedRawToken = null,
                lastPasswordRotation = null,
                formResetNonce = it.formResetNonce + 1,
                pendingRecoverySetup = null,
                lastVaultRotationResult = null,
            )
        }
    }

    private fun restoreDeferredRecoveryMaterialIfUnlocked() {
        synchronized(deferredRecoveryLock) {
            if (workspaceState.uiState.value.isAppLocked) {
                return
            }
            val deferredSetup = deferredRecoverySetupWhileLocked
            val deferredResult = deferredRotationResultWhileLocked
            if (deferredSetup == null && deferredResult == null) {
                return
            }
            deferredRecoverySetupWhileLocked = null
            deferredRotationResultWhileLocked = null
            _uiState.update { current ->
                current.copy(
                    pendingRecoverySetup = current.pendingRecoverySetup ?: deferredSetup,
                    lastVaultRotationResult = current.lastVaultRotationResult ?: deferredResult,
                )
            }
        }
    }

    private fun applyAuthenticatedSession(
        endpoint: URI,
        token: String,
        username: String,
    ) {
        val endpointStr = endpoint.toString()
        val previousEndpoint = persistedAuthenticatedEndpoint()?.toString()
        authStateGeneration.incrementAndGet()
        secretStore.saveSecret(TypicaSecretAccounts.BEARER_TOKEN, token)
        metadataStore.putString(KEY_ENDPOINT_URL, endpointStr)
        metadataStore.putString(KEY_USERNAME, username)
        workspaceState.configureSync(
            baseUrl = endpointStr,
            bearerToken = token,
            deviceId = "android-client",
        )
        onSessionChanged?.invoke(endpointStr, token)
        _uiState.update {
            it.copy(
                endpointUrl = endpointStr,
                authenticatedEndpointUrl = endpointStr,
                signedInUsername = username,
                isSignedIn = true,
                passkeys = emptyList(),
                tokens = if (previousEndpoint != endpointStr) emptyList() else it.tokens,
                lastCreatedRawToken = null,
                lastPasswordRotation = null,
                formResetNonce = it.formResetNonce + 1,
            )
        }
    }

    private enum class AuthManagementAction {
        LIST_PASSKEYS,
        REVOKE_PASSKEY,
        CHANGE_PASSWORD,
    }

    private fun formatPasskeyOrPasswordError(err: Throwable, action: AuthManagementAction): String {
        if (err !is AuthFlowException.HttpError) {
            return err.message ?: "Request failed."
        }
        val detail = err.detailMessage
        return when (err.status) {
            401 -> when (action) {
                AuthManagementAction.CHANGE_PASSWORD -> "Authentication failed: $detail"
                AuthManagementAction.LIST_PASSKEYS, AuthManagementAction.REVOKE_PASSKEY ->
                    "Session unauthorized or expired: $detail"
            }
            403 -> if (detail == "Forbidden") {
                when (action) {
                    AuthManagementAction.LIST_PASSKEYS ->
                        "Listing passkeys requires an owner token or session."
                    AuthManagementAction.REVOKE_PASSKEY ->
                        "Revoking passkeys requires an owner session."
                    AuthManagementAction.CHANGE_PASSWORD ->
                        "Changing the owner password requires an owner session."
                }
            } else {
                detail
            }
            429 -> "Rate limited: $detail"
            else -> err.message ?: detail
        }
    }

    private fun persistedAuthenticatedEndpoint(): URI? {
        val raw = _uiState.value.authenticatedEndpointUrl ?: metadataStore.getString(KEY_ENDPOINT_URL)
        return raw?.let { runCatching { TypicaAuthApiClient.normalizeEndpoint(it) }.getOrNull() }
    }

    fun authenticatedEndpointAndToken(): Pair<URI, String> {
        return requireAuthenticatedEndpoint() to requireBearerToken()
    }

    private fun requireAuthenticatedEndpoint(): URI {
        return persistedAuthenticatedEndpoint() ?: throw AuthFlowException.NotSignedIn()
    }

    private fun setVaultServerSyncPending(
        pending: Boolean,
        salt: String? = null,
        check: String? = null,
    ) {
        metadataStore.putBoolean(KEY_VAULT_SERVER_SYNC_PENDING, pending)
        if (pending) {
            if (!salt.isNullOrBlank()) {
                metadataStore.putString(KEY_PENDING_VAULT_SALT, salt)
            }
            if (!check.isNullOrBlank()) {
                metadataStore.putString(KEY_PENDING_VAULT_KEY_CHECK, check)
            }
        } else {
            metadataStore.putString(KEY_PENDING_VAULT_SALT, null)
            metadataStore.putString(KEY_PENDING_VAULT_KEY_CHECK, null)
        }
        _uiState.update { it.copy(vaultServerSyncPending = pending) }
    }

    private fun requireBearerToken(): String {
        return secretStore.readSecret(TypicaSecretAccounts.BEARER_TOKEN)?.takeIf { it.isNotBlank() }
            ?: throw AuthFlowException.NotSignedIn()
    }

    private fun setBusy(busy: Boolean) {
        val remaining = if (busy) {
            activeBusyCount.incrementAndGet()
        } else {
            activeBusyCount.updateAndGet { current -> (current - 1).coerceAtLeast(0) }
        }
        _uiState.update { it.copy(isBusy = remaining > 0) }
    }

    companion object {
        private const val KEY_ENDPOINT_URL = "typica.auth.endpoint_url"
        private const val KEY_USERNAME = "typica.auth.username"
        internal const val KEY_BIOMETRIC_APP_UNLOCK = "typica.auth.biometric_app_unlock"

        fun isBiometricAppUnlockEnabled(metadataStore: AuthMetadataStore): Boolean {
            return metadataStore.getBoolean(KEY_BIOMETRIC_APP_UNLOCK, true)
        }
        private const val KEY_BIOMETRIC_VAULT_UNLOCK = "typica.auth.biometric_vault_unlock"
        private const val KEY_VAULT_SERVER_SYNC_PENDING = "typica.auth.vault_server_sync_pending"
        private const val KEY_PENDING_VAULT_SALT = "typica.auth.pending_vault_salt"
        private const val KEY_PENDING_VAULT_KEY_CHECK = "typica.auth.pending_vault_key_check"
    }
}

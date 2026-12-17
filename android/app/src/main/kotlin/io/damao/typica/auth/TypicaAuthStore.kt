package io.damao.typica.auth

import io.damao.typica.state.TypicaWorkspaceState
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import uniffi.typica_ffi.FfiVaultSetupResult
import java.net.URI

data class AuthUiState(
    val endpointUrl: String = "",
    val authenticatedEndpointUrl: String? = null,
    val signedInUsername: String? = null,
    val isSignedIn: Boolean = false,
    val tokens: List<AuthTokenRecord> = emptyList(),
    val lastCreatedRawToken: String? = null,
    val biometricAppUnlockEnabled: Boolean = true,
    val biometricVaultUnlockEnabled: Boolean = false,
    val canUseBiometrics: Boolean = false,
    val pendingRecoverySetup: FfiVaultSetupResult? = null,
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
) {
    private val passkeyCoordinator = PasskeyCoordinator(apiClient = apiClient, authorizer = passkeyAuthorizer)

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
        val endpoint = persistedAuthenticatedEndpoint()
        val token = secretStore.readSecret(TypicaSecretAccounts.BEARER_TOKEN)?.takeIf { it.isNotBlank() }
        if (endpoint == null || token == null) {
            _uiState.update { it.copy(isSignedIn = false, authenticatedEndpointUrl = null) }
            onSessionChanged?.invoke(null, null)
            return
        }
        val endpointStr = endpoint.toString()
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
            _uiState.update {
                it.copy(
                    authenticatedEndpointUrl = null,
                    signedInUsername = null,
                    isSignedIn = false,
                    tokens = emptyList(),
                    lastCreatedRawToken = null,
                    statusMessage = "Signed out.",
                    errorMessage = null,
                )
            }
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
        clearSensitiveTransientState()
        workspaceState.lockApp()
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
        _uiState.update { it.copy(pendingRecoverySetup = null) }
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
                lastCreatedRawToken = null,
                pendingRecoverySetup = null,
            )
        }
    }

    private fun applyAuthenticatedSession(
        endpoint: URI,
        token: String,
        username: String,
    ) {
        val endpointStr = endpoint.toString()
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
            )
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
        _uiState.update { it.copy(isBusy = busy) }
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

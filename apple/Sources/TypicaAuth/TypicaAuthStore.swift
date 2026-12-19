import Foundation
import Observation
import TypicaCore

@MainActor
@Observable
public final class TypicaAuthStore {
    private enum DefaultsKeys {
        static let endpointURL = "typica.auth.endpoint_url"
        static let username = "typica.auth.username"
        static let biometricAppUnlock = "typica.auth.biometric_app_unlock"
        static let biometricVaultUnlock = "typica.auth.biometric_vault_unlock"
        static let vaultServerSyncPending = "typica.auth.vault_server_sync_pending"
        static let pendingVaultSalt = "typica.auth.pending_vault_salt"
        static let pendingVaultKeyCheck = "typica.auth.pending_vault_key_check"
    }

    public let workspaceStore: TypicaWorkspaceStore
    public let keychain: any KeychainStoring
    public let biometrics: any TypicaBiometricEvaluating
    public let transport: any AuthHTTPTransport
    private let apiClient: TypicaAuthAPIClient
    private let passkeyCoordinator: PasskeyCoordinator
    private let defaults: UserDefaults
    private var authStateGeneration: Int = 0
    private var busyOperationCount: Int = 0

    public var endpointURL: String = "" {
        didSet {
            if Self.comparableEndpointKey(oldValue) != Self.comparableEndpointKey(endpointURL) {
                clearCachedEndpointState()
            }
        }
    }
    public private(set) var signedInUsername: String?
    public private(set) var isSignedIn: Bool = false
    public private(set) var passkeys: [PasskeyRecord] = []
    public private(set) var tokens: [AuthTokenRecord] = []
    public private(set) var lastCreatedRawToken: String?
    public private(set) var lastPasswordRotation: ChangePasswordResponse?
    public private(set) var biometricAppUnlockEnabled: Bool = true
    public private(set) var biometricVaultUnlockEnabled: Bool = false
    public private(set) var pendingRecoverySetup: WorkspaceVaultSetup?
    public private(set) var lastVaultRotationResult: WorkspaceVaultRotationResult?
    public private(set) var vaultServerSyncPending: Bool = false
    public private(set) var isBusy: Bool = false
    public var statusMessage: String?
    public var errorMessage: String?

    public var hasIncompleteRemoteRotationOutbox: Bool {
        (lastVaultRotationResult?.incompleteRemoteRotation == true) && workspaceStore.syncStatus.outboxPending > 0
    }

    public var normalizedEndpointURL: String {
        (try? TypicaAuthAPIClient.normalizeEndpoint(endpointURL).absoluteString) ?? endpointURL
    }

    public var canUseBiometrics: Bool {
        biometrics.canEvaluateBiometrics()
    }

    public init(
        workspaceStore: TypicaWorkspaceStore,
        keychain: any KeychainStoring = SystemKeychainStore(),
        biometrics: any TypicaBiometricEvaluating = SystemBiometricAuthenticator(),
        passkeyAuthorizer: any PasskeyAuthorizing = SystemPasskeyAuthorizer(),
        transport: any AuthHTTPTransport = URLSessionAuthTransport(),
        settingsDefaults: UserDefaults = .standard
    ) {
        self.workspaceStore = workspaceStore
        self.keychain = keychain
        self.biometrics = biometrics
        self.transport = transport
        let client = TypicaAuthAPIClient(transport: transport)
        self.apiClient = client
        self.passkeyCoordinator = PasskeyCoordinator(apiClient: client, authorizer: passkeyAuthorizer)
        self.defaults = settingsDefaults

        self.endpointURL = settingsDefaults.string(forKey: DefaultsKeys.endpointURL) ?? ""
        self.signedInUsername = settingsDefaults.string(forKey: DefaultsKeys.username)
        if settingsDefaults.object(forKey: DefaultsKeys.biometricAppUnlock) != nil {
            self.biometricAppUnlockEnabled = settingsDefaults.bool(forKey: DefaultsKeys.biometricAppUnlock)
        }
        self.biometricVaultUnlockEnabled = settingsDefaults.bool(forKey: DefaultsKeys.biometricVaultUnlock)
        self.vaultServerSyncPending = settingsDefaults.bool(forKey: DefaultsKeys.vaultServerSyncPending)
    }

    public func loadPersistedSessionIfUnlocked() {
        guard !workspaceStore.isAppLocked else {
            return
        }
        guard let url = try? TypicaAuthAPIClient.normalizeEndpoint(endpointURL),
              let token = try? keychain.readString(account: TypicaKeychainAccounts.bearerToken),
              !token.isEmpty else {
            isSignedIn = false
            return
        }
        isSignedIn = true
        try? workspaceStore.configureSync(
            WorkspaceSyncConfig(
                baseUrl: url.absoluteString,
                bearerToken: token,
                deviceId: "apple-client"
            )
        )
    }

    public func configureManualPAT(endpoint: String, token: String) throws {
        let normalized = try TypicaAuthAPIClient.normalizeEndpoint(endpoint)
        let trimmedToken = token.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedToken.isEmpty else {
            throw AuthFlowError.invalidInput("Bearer token must not be empty.")
        }
        try applyAuthenticatedSession(
            endpoint: normalized,
            token: trimmedToken,
            username: signedInUsername ?? "PAT Owner"
        )
        statusMessage = "Sync endpoint and PAT configured."
        errorMessage = nil
    }

    public func loginWithPassword(
        username: String,
        password: String,
        deviceName: String? = "Typica Apple"
    ) async throws {
        let endpoint = try TypicaAuthAPIClient.normalizeEndpoint(endpointURL)
        beginBusy()
        defer { endBusy() }
        let response = try await apiClient.loginWithPassword(
            endpoint: endpoint,
            username: username.trimmingCharacters(in: .whitespacesAndNewlines),
            password: password,
            deviceName: deviceName
        )
        try applyAuthenticatedSession(
            endpoint: endpoint,
            token: response.token,
            username: response.owner.username
        )
        statusMessage = "Signed in as \(response.owner.username)."
        errorMessage = nil
    }

    public func setupOwner(
        username: String,
        password: String,
        bootstrapSecret: String?,
        deviceName: String? = "Typica Apple"
    ) async throws {
        let endpoint = try TypicaAuthAPIClient.normalizeEndpoint(endpointURL)
        beginBusy()
        defer { endBusy() }
        let response = try await apiClient.setupOwner(
            endpoint: endpoint,
            username: username.trimmingCharacters(in: .whitespacesAndNewlines),
            password: password,
            bootstrapSecret: bootstrapSecret,
            deviceName: deviceName
        )
        try applyAuthenticatedSession(
            endpoint: endpoint,
            token: response.token,
            username: response.owner.username
        )
        statusMessage = "Initialized owner \(response.owner.username)."
        errorMessage = nil
    }

    @discardableResult
    public func registerPasskey(deviceName: String) async throws -> PasskeyRegisterVerifyResponse {
        let endpoint = try TypicaAuthAPIClient.normalizeEndpoint(endpointURL)
        let token = try requireBearerToken()
        beginBusy()
        defer { endBusy() }
        let response = try await passkeyCoordinator.registerPasskey(
            endpoint: endpoint,
            token: token,
            deviceName: deviceName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                ? "Apple Passkey"
                : deviceName
        )
        statusMessage = "Registered passkey \(response.deviceName)."
        errorMessage = nil
        return response
    }

    public func loginWithPasskey() async throws {
        let endpoint = try TypicaAuthAPIClient.normalizeEndpoint(endpointURL)
        beginBusy()
        defer { endBusy() }
        let response = try await passkeyCoordinator.signInWithPasskey(endpoint: endpoint)
        try applyAuthenticatedSession(
            endpoint: endpoint,
            token: response.token,
            username: response.owner.username
        )
        statusMessage = "Signed in with passkey as \(response.owner.username)."
        errorMessage = nil
    }

    public func logout() async throws {
        beginBusy()
        defer { endBusy() }
        authStateGeneration &+= 1
        if let endpoint = try? TypicaAuthAPIClient.normalizeEndpoint(endpointURL),
           let token = try? keychain.readString(account: TypicaKeychainAccounts.bearerToken),
           !token.isEmpty {
            try? await apiClient.logout(endpoint: endpoint, token: token)
        }
        try keychain.deleteSecret(account: TypicaKeychainAccounts.bearerToken)
        workspaceStore.clearSyncConfiguration()
        signedInUsername = nil
        isSignedIn = false
        clearCachedEndpointState()
        lastVaultRotationResult = nil
        defaults.removeObject(forKey: DefaultsKeys.username)
        statusMessage = "Signed out."
        errorMessage = nil
    }

    public func refreshPasskeys() async throws {
        let endpoint = try TypicaAuthAPIClient.normalizeEndpoint(endpointURL)
        let token = try requireBearerToken()
        let generation = authStateGeneration
        beginBusy()
        defer { endBusy() }
        do {
            let fetched = try await apiClient.listPasskeys(endpoint: endpoint, token: token)
            guard generation == authStateGeneration else {
                return
            }
            passkeys = fetched
            errorMessage = nil
        } catch {
            if generation == authStateGeneration {
                errorMessage = Self.formattedAuthError(error, action: .listPasskeys)
                statusMessage = nil
            }
            throw error
        }
    }

    @discardableResult
    public func revokePasskey(id: String) async throws -> RevokePasskeyResponse {
        let trimmedId = id.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedId.isEmpty else {
            let err = AuthFlowError.invalidInput("Passkey credential ID must not be empty.")
            errorMessage = err.localizedDescription
            statusMessage = nil
            throw err
        }
        let endpoint = try TypicaAuthAPIClient.normalizeEndpoint(endpointURL)
        let token = try requireBearerToken()
        let generation = authStateGeneration
        beginBusy()
        defer { endBusy() }
        do {
            let existingName = passkeys.first(where: { $0.credentialId == trimmedId })?.deviceName
            let response = try await apiClient.revokePasskey(endpoint: endpoint, token: token, id: trimmedId)
            if generation == authStateGeneration {
                passkeys.removeAll { $0.credentialId == trimmedId }
                let label = existingName ?? trimmedId
                statusMessage = "Revoked passkey \(label)."
                errorMessage = nil
            }
            return response
        } catch {
            if generation == authStateGeneration {
                errorMessage = Self.formattedAuthError(error, action: .revokePasskey)
                statusMessage = nil
            }
            throw error
        }
    }

    @discardableResult
    public func changePassword(
        currentPassword: String,
        newPassword: String,
        confirmation: String? = nil,
        revokeOtherSessions: Bool = true
    ) async throws -> ChangePasswordResponse {
        guard !currentPassword.isEmpty else {
            let err = AuthFlowError.invalidInput("Current password must not be empty.")
            errorMessage = err.localizedDescription
            statusMessage = nil
            throw err
        }
        guard newPassword.count >= 8 else {
            let err = AuthFlowError.invalidInput("New password must be at least 8 characters.")
            errorMessage = err.localizedDescription
            statusMessage = nil
            throw err
        }
        guard newPassword.count <= 1024 else {
            let err = AuthFlowError.invalidInput("New password must be at most 1024 characters.")
            errorMessage = err.localizedDescription
            statusMessage = nil
            throw err
        }
        if let confirmation, newPassword != confirmation {
            let err = AuthFlowError.invalidInput("New password and confirmation do not match.")
            errorMessage = err.localizedDescription
            statusMessage = nil
            throw err
        }
        let endpoint = try TypicaAuthAPIClient.normalizeEndpoint(endpointURL)
        let token = try requireBearerToken()
        let generation = authStateGeneration
        beginBusy()
        defer { endBusy() }
        do {
            let response = try await apiClient.changePassword(
                endpoint: endpoint,
                token: token,
                request: ChangePasswordRequest(
                    currentPassword: currentPassword,
                    newPassword: newPassword,
                    revokeOtherSessions: revokeOtherSessions
                )
            )
            if generation == authStateGeneration {
                lastPasswordRotation = response
                let sessionWord = response.revokedSessions == 1 ? "session" : "sessions"
                statusMessage = "Owner password updated (\(response.revokedSessions) other \(sessionWord) revoked)."
                errorMessage = nil
            }
            return response
        } catch {
            if generation == authStateGeneration {
                errorMessage = Self.formattedAuthError(error, action: .changePassword)
                statusMessage = nil
            }
            throw error
        }
    }

    public func refreshTokens() async throws {
        let endpoint = try TypicaAuthAPIClient.normalizeEndpoint(endpointURL)
        let token = try requireBearerToken()
        tokens = try await apiClient.listTokens(endpoint: endpoint, token: token)
        errorMessage = nil
    }

    @discardableResult
    public func createScopedToken(
        name: String,
        tokenType: AuthTokenType,
        scopes: [AuthTokenScope],
        folderScope: [String]? = nil,
        expiresInSeconds: Int? = nil
    ) async throws -> CreatedTokenResponse {
        let endpoint = try TypicaAuthAPIClient.normalizeEndpoint(endpointURL)
        let token = try requireBearerToken()
        let created = try await apiClient.createToken(
            endpoint: endpoint,
            token: token,
            name: name,
            tokenType: tokenType,
            scopes: scopes,
            folderScope: folderScope,
            expiresInSeconds: expiresInSeconds
        )
        lastCreatedRawToken = created.token
        statusMessage = "Created \(created.tokenType.uppercased()) token \(created.name)."
        errorMessage = nil
        return created
    }

    public func revokeToken(id: String) async throws {
        let endpoint = try TypicaAuthAPIClient.normalizeEndpoint(endpointURL)
        let token = try requireBearerToken()
        try await apiClient.revokeToken(endpoint: endpoint, token: token, id: id)
        tokens.removeAll { $0.id == id }
        statusMessage = "Revoked token \(id)."
        errorMessage = nil
    }

    public func setLocalPin(pin: String, confirmation: String) throws {
        guard pin == confirmation else {
            throw AuthFlowError.invalidInput("PIN and confirmation do not match.")
        }
        try workspaceStore.setLocalPin(pin)
        statusMessage = "Local device PIN configured."
        errorMessage = nil
    }

    public func unlockAppWithPin(_ pin: String) throws -> Bool {
        let ok = try workspaceStore.unlockAppWithPin(pin)
        if ok {
            loadPersistedSessionIfUnlocked()
            errorMessage = nil
        }
        return ok
    }

    public func unlockAppWithBiometrics() async throws -> Bool {
        guard biometricAppUnlockEnabled else {
            return false
        }
        let ok = try await workspaceStore.unlockAppWithBiometrics(
            using: biometrics,
            reason: "Unlock Typica Workspace"
        )
        if ok {
            loadPersistedSessionIfUnlocked()
            errorMessage = nil
        }
        return ok
    }

    public func setBiometricAppUnlockEnabled(_ enabled: Bool) {
        biometricAppUnlockEnabled = enabled
        defaults.set(enabled, forKey: DefaultsKeys.biometricAppUnlock)
    }

    public func lockApp() throws {
        try workspaceStore.lockApp()
    }

    @discardableResult
    public func setupPrivacyVault(
        passphrase: String,
        syncToServer: Bool = true
    ) async throws -> WorkspaceVaultSetup {
        guard passphrase.count >= 8 else {
            throw AuthFlowError.invalidInput("Vault passphrase must be at least 8 characters.")
        }
        beginBusy()
        defer { endBusy() }

        let syncCredentials: (endpoint: URL, token: String)?
        if syncToServer {
            if let endpoint = try? TypicaAuthAPIClient.normalizeEndpoint(endpointURL),
               let token = try? keychain.readString(account: TypicaKeychainAccounts.bearerToken),
               !token.isEmpty {
                do {
                    let existingParams = try await apiClient.fetchVaultParams(
                        endpoint: endpoint,
                        token: token
                    )
                    if existingParams.configured {
                        let conflictError = AuthFlowError.vaultAlreadyConfiguredOnServer
                        errorMessage = conflictError.localizedDescription
                        throw conflictError
                    }
                    syncCredentials = (endpoint, token)
                } catch {
                    errorMessage = error.localizedDescription
                    throw error
                }
            } else if isSignedIn {
                let authError = AuthFlowError.notSignedIn
                errorMessage = authError.localizedDescription
                throw authError
            } else {
                syncCredentials = nil
            }
        } else {
            syncCredentials = nil
        }

        let setup = try workspaceStore.setupVault(passphrase: passphrase)
        pendingRecoverySetup = setup

        if let syncCredentials {
            setVaultServerSyncPending(
                true,
                salt: setup.vaultKdfSalt,
                check: setup.vaultKeyCheck
            )
            do {
                _ = try await apiClient.setupVaultParams(
                    endpoint: syncCredentials.endpoint,
                    token: syncCredentials.token,
                    vaultKdfSalt: setup.vaultKdfSalt,
                    vaultKeyCheck: setup.vaultKeyCheck,
                    overwrite: false
                )
                setVaultServerSyncPending(false)
            } catch {
                errorMessage = error.localizedDescription
                throw error
            }
        } else {
            setVaultServerSyncPending(false)
        }

        statusMessage = "Privacy Vault created. Save your 24-word recovery key."
        errorMessage = nil
        return setup
    }

    public func retrySyncVaultParamsToServer(
        salt: String? = nil,
        check: String? = nil
    ) async throws {
        let endpoint = try TypicaAuthAPIClient.normalizeEndpoint(endpointURL)
        let token = try requireBearerToken()
        let resolvedSalt = salt
            ?? pendingRecoverySetup?.vaultKdfSalt
            ?? defaults.string(forKey: DefaultsKeys.pendingVaultSalt)
        let resolvedCheck = check
            ?? pendingRecoverySetup?.vaultKeyCheck
            ?? defaults.string(forKey: DefaultsKeys.pendingVaultKeyCheck)
        guard let resolvedSalt, !resolvedSalt.isEmpty,
              let resolvedCheck, !resolvedCheck.isEmpty else {
            throw AuthFlowError.invalidInput("No pending Privacy Vault parameters to sync.")
        }
        beginBusy()
        defer { endBusy() }
        do {
            _ = try await apiClient.setupVaultParams(
                endpoint: endpoint,
                token: token,
                vaultKdfSalt: resolvedSalt,
                vaultKeyCheck: resolvedCheck,
                overwrite: false
            )
            setVaultServerSyncPending(false)
            statusMessage = "Synced Privacy Vault parameters to server."
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
            throw error
        }
    }

    public func syncVaultParamsFromServer() async throws {
        let endpoint = try TypicaAuthAPIClient.normalizeEndpoint(endpointURL)
        let token = try requireBearerToken()
        beginBusy()
        defer { endBusy() }
        do {
            let params = try await apiClient.fetchVaultParams(endpoint: endpoint, token: token)
            guard params.configured,
                  let salt = params.vaultKdfSalt,
                  let check = params.vaultKeyCheck else {
                throw AuthFlowError.vaultNotConfigured
            }
            try workspaceStore.importVaultParams(vaultKdfSalt: salt, vaultKeyCheck: check)
            if let pending = pendingRecoverySetup,
               pending.vaultKdfSalt != salt || pending.vaultKeyCheck != check {
                pendingRecoverySetup = nil
            }
            setVaultServerSyncPending(false)
            statusMessage = "Imported Privacy Vault parameters from server."
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
            throw error
        }
    }

    public func acknowledgeRecoveryKeySaved() {
        pendingRecoverySetup = nil
    }

    public func unlockVault(passphrase: String) throws -> Bool {
        let ok = try workspaceStore.unlockVault(passphrase: passphrase)
        if !ok {
            errorMessage = "Incorrect Privacy Vault passphrase."
        } else {
            statusMessage = "Privacy Vault unlocked."
            errorMessage = nil
        }
        return ok
    }

    public func unlockVaultWithRecoveryKey(recoveryInput: String) throws -> Bool {
        let trimmed = recoveryInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            let error = AuthFlowError.invalidInput("Recovery key must not be empty.")
            errorMessage = error.localizedDescription
            throw error
        }
        do {
            let ok = try workspaceStore.unlockVaultWithRecoveryKey(recoveryInput: trimmed)
            if !ok {
                errorMessage = "Incorrect Privacy Vault recovery key."
            } else {
                statusMessage = "Privacy Vault unlocked with recovery key."
                errorMessage = nil
            }
            return ok
        } catch {
            errorMessage = error.localizedDescription
            throw error
        }
    }

    @discardableResult
    public func recoverVaultWithRecoveryKey(
        recoveryInput: String,
        newPassphrase: String,
        syncToServer: Bool = true
    ) async throws -> WorkspaceVaultRotationResult {
        let trimmedRecovery = recoveryInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedRecovery.isEmpty else {
            let error = AuthFlowError.invalidInput("Recovery key must not be empty.")
            errorMessage = error.localizedDescription
            throw error
        }
        guard newPassphrase.count >= 8 else {
            let error = AuthFlowError.invalidInput("Vault passphrase must be at least 8 characters.")
            errorMessage = error.localizedDescription
            throw error
        }
        beginBusy()
        defer { endBusy() }

        let actor: String
        if let username = signedInUsername?.trimmingCharacters(in: .whitespacesAndNewlines),
           !username.isEmpty {
            actor = username
        } else {
            actor = "owner"
        }

        let useRemoteSync: Bool
        if syncToServer {
            if let endpoint = try? TypicaAuthAPIClient.normalizeEndpoint(endpointURL),
               let token = try? keychain.readString(account: TypicaKeychainAccounts.bearerToken),
               !token.isEmpty {
                do {
                    try workspaceStore.configureSync(
                        WorkspaceSyncConfig(
                            baseUrl: endpoint.absoluteString,
                            bearerToken: token,
                            deviceId: "apple-client"
                        )
                    )
                } catch {
                    errorMessage = error.localizedDescription
                    throw error
                }
                useRemoteSync = true
            } else if isSignedIn {
                let authError = AuthFlowError.notSignedIn
                errorMessage = authError.localizedDescription
                throw authError
            } else {
                useRemoteSync = workspaceStore.syncStatus.isConfigured
            }
        } else {
            useRemoteSync = false
        }

        let result: WorkspaceVaultRotationResult
        do {
            if useRemoteSync {
                result = try await workspaceStore.recoverVaultWithRemoteSync(
                    recoveryInput: trimmedRecovery,
                    newPassphrase: newPassphrase,
                    actor: actor
                )
            } else {
                let setup = try workspaceStore.recoverVaultWithRecoveryKey(
                    recoveryInput: trimmedRecovery,
                    newPassphrase: newPassphrase
                )
                result = WorkspaceVaultRotationResult(setup: setup)
            }
        } catch {
            errorMessage = error.localizedDescription
            throw error
        }

        pendingRecoverySetup = result.vaultSetup
        lastVaultRotationResult = result
        setVaultServerSyncPending(false)

        if biometricVaultUnlockEnabled {
            if biometrics.canEvaluateBiometrics() {
                do {
                    try keychain.saveString(
                        newPassphrase,
                        account: TypicaKeychainAccounts.vaultPassphrase,
                        requireBiometry: true
                    )
                } catch {
                    try? keychain.deleteSecret(account: TypicaKeychainAccounts.vaultPassphrase)
                    biometricVaultUnlockEnabled = false
                    defaults.set(false, forKey: DefaultsKeys.biometricVaultUnlock)
                }
            } else {
                try? keychain.deleteSecret(account: TypicaKeychainAccounts.vaultPassphrase)
                biometricVaultUnlockEnabled = false
                defaults.set(false, forKey: DefaultsKeys.biometricVaultUnlock)
            }
        }

        if result.incompleteRemoteRotation {
            let pendingCount = result.pendingOutbox
            let itemNoun = pendingCount == 1 ? "item remains" : "items remain"
            statusMessage = "Privacy Vault passphrase rotated and remote credentials updated. Save your new 24-word recovery key."
            errorMessage = "Remote vault credentials rotated, but \(pendingCount) rekeyed \(itemNoun) in the outbox. Run Sync Now to finish uploading."
        } else {
            statusMessage = "Privacy Vault passphrase rotated. Save your new 24-word recovery key."
            errorMessage = nil
        }
        return result
    }

    public func syncIncompleteVaultRotationOutbox() async {
        beginBusy()
        defer { endBusy() }
        await workspaceStore.triggerSync()
        if let syncError = workspaceStore.syncStatus.lastError, !syncError.isEmpty {
            errorMessage = syncError
        } else if workspaceStore.syncStatus.outboxPending == 0 {
            errorMessage = nil
            statusMessage = "Synced rekeyed Privacy Vault items to server."
        }
    }

    public func enableBiometricVaultUnlock(passphrase: String) throws {
        let verified = try workspaceStore.unlockVault(passphrase: passphrase)
        guard verified else {
            throw AuthFlowError.invalidInput("Passphrase could not verify Privacy Vault.")
        }
        try keychain.saveString(
            passphrase,
            account: TypicaKeychainAccounts.vaultPassphrase,
            requireBiometry: true
        )
        biometricVaultUnlockEnabled = true
        defaults.set(true, forKey: DefaultsKeys.biometricVaultUnlock)
        statusMessage = "Enabled biometric unlock for Privacy Vault."
        errorMessage = nil
    }

    public func disableBiometricVaultUnlock() throws {
        try keychain.deleteSecret(account: TypicaKeychainAccounts.vaultPassphrase)
        biometricVaultUnlockEnabled = false
        defaults.set(false, forKey: DefaultsKeys.biometricVaultUnlock)
    }

    public func unlockVaultWithBiometrics() async throws -> Bool {
        guard biometricVaultUnlockEnabled else {
            throw AuthFlowError.biometricsUnavailable
        }
        guard biometrics.canEvaluateBiometrics() else {
            throw AuthFlowError.biometricsUnavailable
        }
        let passed = try await biometrics.evaluateBiometrics(reason: "Unlock Typica Privacy Vault")
        guard passed else {
            return false
        }
        guard let passphrase = try keychain.readString(account: TypicaKeychainAccounts.vaultPassphrase),
              !passphrase.isEmpty else {
            throw AuthFlowError.invalidInput("No cached vault passphrase found in Keychain.")
        }
        return try unlockVault(passphrase: passphrase)
    }

    public func lockVault() {
        workspaceStore.lockVault()
        statusMessage = "Privacy Vault locked."
    }

    private func applyAuthenticatedSession(endpoint: URL, token: String, username: String) throws {
        let previousEndpoint = Self.comparableEndpointKey(endpointURL)
        try keychain.saveString(token, account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)
        authStateGeneration &+= 1
        endpointURL = endpoint.absoluteString
        if previousEndpoint != endpoint.absoluteString {
            clearCachedEndpointState()
        } else {
            lastCreatedRawToken = nil
            lastPasswordRotation = nil
        }
        signedInUsername = username
        isSignedIn = true
        defaults.set(endpoint.absoluteString, forKey: DefaultsKeys.endpointURL)
        defaults.set(username, forKey: DefaultsKeys.username)
        try workspaceStore.configureSync(
            WorkspaceSyncConfig(
                baseUrl: endpoint.absoluteString,
                bearerToken: token,
                deviceId: "apple-client"
            )
        )
    }

    private enum AuthActionKind {
        case listPasskeys
        case revokePasskey
        case changePassword
    }

    private static func comparableEndpointKey(_ raw: String) -> String {
        (try? TypicaAuthAPIClient.normalizeEndpoint(raw).absoluteString)
            ?? raw.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private func beginBusy() {
        busyOperationCount += 1
        isBusy = true
    }

    private func endBusy() {
        busyOperationCount = max(0, busyOperationCount - 1)
        isBusy = busyOperationCount > 0
    }

    private func clearCachedEndpointState() {
        authStateGeneration &+= 1
        passkeys = []
        tokens = []
        lastCreatedRawToken = nil
        lastPasswordRotation = nil
    }

    private static func formattedAuthError(_ error: Error, action: AuthActionKind) -> String {
        guard case AuthFlowError.httpError(let status, let message) = error else {
            return error.localizedDescription
        }
        switch status {
        case 401:
            switch action {
            case .changePassword:
                return "Authentication failed: \(message)"
            case .listPasskeys, .revokePasskey:
                return "Session unauthorized or expired: \(message)"
            }
        case 403:
            if message == "Forbidden" {
                switch action {
                case .listPasskeys:
                    return "Listing passkeys requires an owner token or session."
                case .revokePasskey:
                    return "Revoking passkeys requires an owner session."
                case .changePassword:
                    return "Changing the owner password requires an owner session."
                }
            }
            return message
        case 429:
            return "Rate limited: \(message)"
        default:
            return error.localizedDescription
        }
    }

    private func setVaultServerSyncPending(
        _ pending: Bool,
        salt: String? = nil,
        check: String? = nil
    ) {
        vaultServerSyncPending = pending
        defaults.set(pending, forKey: DefaultsKeys.vaultServerSyncPending)
        if pending {
            if let salt, !salt.isEmpty {
                defaults.set(salt, forKey: DefaultsKeys.pendingVaultSalt)
            }
            if let check, !check.isEmpty {
                defaults.set(check, forKey: DefaultsKeys.pendingVaultKeyCheck)
            }
        } else {
            defaults.removeObject(forKey: DefaultsKeys.pendingVaultSalt)
            defaults.removeObject(forKey: DefaultsKeys.pendingVaultKeyCheck)
        }
    }

    public func makeShareAPIClient() -> TypicaShareAPIClient {
        TypicaShareAPIClient(transport: transport)
    }

    public func authenticatedEndpointAndToken() throws -> (endpoint: URL, token: String) {
        let token = try requireBearerToken()
        let endpoint = try TypicaAuthAPIClient.normalizeEndpoint(endpointURL)
        return (endpoint, token)
    }

    private func requireBearerToken() throws -> String {
        guard let token = try keychain.readString(account: TypicaKeychainAccounts.bearerToken),
              !token.isEmpty else {
            throw AuthFlowError.notSignedIn
        }
        return token
    }
}

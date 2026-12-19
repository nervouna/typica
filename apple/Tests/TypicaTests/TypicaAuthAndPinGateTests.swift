import Foundation
import SwiftUI
import XCTest
@testable import TypicaAuth
@testable import TypicaCore
@testable import TypicaUI

private final class MockBiometricEvaluator: TypicaBiometricEvaluating, @unchecked Sendable {
    var available: Bool
    var result: Bool
    private(set) var calls: Int = 0

    init(available: Bool = true, result: Bool) {
        self.available = available
        self.result = result
    }

    func canEvaluateBiometrics() -> Bool {
        available
    }

    func evaluateBiometrics(reason: String) async throws -> Bool {
        calls += 1
        return result
    }
}

private final class MockAuthHTTPTransport: AuthHTTPTransport, @unchecked Sendable {
    struct RecordedRequest: Sendable {
        let method: String
        let url: URL
        let authorization: String?
        let body: Data?
    }

    private let lock = NSLock()
    private var handler: @Sendable (URLRequest) throws -> (HTTPURLResponse, Data)
    private var recorded: [RecordedRequest] = []

    init(handler: @escaping @Sendable (URLRequest) throws -> (HTTPURLResponse, Data)) {
        self.handler = handler
    }

    func setHandler(_ handler: @escaping @Sendable (URLRequest) throws -> (HTTPURLResponse, Data)) {
        lock.lock()
        defer { lock.unlock() }
        self.handler = handler
    }

    func requests() -> [RecordedRequest] {
        lock.lock()
        defer { lock.unlock() }
        return recorded
    }

    func send(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        let snapshotHandler: @Sendable (URLRequest) throws -> (HTTPURLResponse, Data) = lock.withLock {
            recorded.append(
                RecordedRequest(
                    method: request.httpMethod ?? "GET",
                    url: request.url!,
                    authorization: request.value(forHTTPHeaderField: "Authorization"),
                    body: request.httpBody
                )
            )
            return handler
        }
        let (response, data) = try snapshotHandler(request)
        return (data, response)
    }
}

private final class MockPasskeyAuthorizer: PasskeyAuthorizing, @unchecked Sendable {
    var registrationResult: Result<PasskeyRegistrationCredential, Error>?
    var assertionResult: Result<PasskeyAssertionCredential, Error>?
    private(set) var lastRegistrationChallenge: PasskeyRegistrationChallenge?
    private(set) var lastAssertionChallenge: PasskeyAssertionChallenge?

    func registerPasskey(challenge: PasskeyRegistrationChallenge) async throws -> PasskeyRegistrationCredential {
        lastRegistrationChallenge = challenge
        guard let registrationResult else {
            throw AuthFlowError.passkeyCancelled
        }
        return try registrationResult.get()
    }

    func signInWithPasskey(challenge: PasskeyAssertionChallenge) async throws -> PasskeyAssertionCredential {
        lastAssertionChallenge = challenge
        guard let assertionResult else {
            throw AuthFlowError.passkeyCancelled
        }
        return try assertionResult.get()
    }
}

final class TypicaAuthAndPinGateTests: XCTestCase {
    private var tempRoot: URL!
    private var dbURL: URL!
    private var blobsURL: URL!

    override func setUpWithError() throws {
        tempRoot = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-auth-tests-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempRoot, withIntermediateDirectories: true)
        dbURL = tempRoot.appendingPathComponent("workspace.db", isDirectory: false)
        blobsURL = tempRoot.appendingPathComponent("blobs", isDirectory: true)
    }

    override func tearDownWithError() throws {
        if let tempRoot {
            try? FileManager.default.removeItem(at: tempRoot)
        }
    }

    @MainActor
    func testColdStartPinGateWithholdsItemsAndDraftsUntilPinOrBiometricsVerified() async throws {
        let seededPublicId: String
        let seededVaultId: String
        do {
            let seeder = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
            _ = try seeder.setupVault(passphrase: "vault-secret-passphrase")
            let vaultFolder = try seeder.createFolder(name: "Private", isVault: true)
            let vaultItem = try seeder.createItem(
                WorkspaceItemCreate(
                    kind: .markdown,
                    title: "Sensitive Vault Note",
                    contentInline: "Top secret body",
                    folderId: vaultFolder.id,
                    encrypt: true
                )
            )
            seededVaultId = vaultItem.item.id
            let publicItem = try seeder.createItem(
                WorkspaceItemCreate(
                    kind: .markdown,
                    title: "Recent Public Note",
                    contentInline: "Sensitive recent draft content"
                )
            )
            seededPublicId = publicItem.item.id
            try seeder.setLastOpenItemId(seededPublicId)
            try seeder.setLocalPin("246810")
        }

        let reopenedBridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: reopenedBridge)
        try store.bootstrapColdStart()

        XCTAssertTrue(store.pinConfigured)
        XCTAssertTrue(store.isAppLocked)
        XCTAssertTrue(store.items.isEmpty)
        XCTAssertTrue(store.folders.isEmpty)
        XCTAssertTrue(store.tags.isEmpty)
        XCTAssertNil(store.selectedItemId)
        XCTAssertNil(store.selectedItemDetail)
        XCTAssertTrue(TypicaWorkspaceView.shouldShowLockGate(for: store))

        let layout = WorkspaceLayoutState(initialWidth: 1200)
        layout.bind(to: store)
        XCTAssertNil(layout.selectedItemId)
        XCTAssertEqual(layout.editorTitleDraft, "")
        XCTAssertEqual(layout.editorContentDraft, "")

        let dispatcher = WorkspaceCommandDispatcher(store: store, layout: layout)
        dispatcher.execute(commandId: "item.new")
        dispatcher.execute(commandId: "nav.command_palette")
        XCTAssertFalse(layout.isCommandPalettePresented)
        XCTAssertTrue(store.items.isEmpty)

        await store.refreshFromStorage()
        XCTAssertTrue(store.isAppLocked)
        XCTAssertTrue(store.items.isEmpty)
        XCTAssertNil(store.selectedItemDetail)

        XCTAssertFalse(try store.unlockAppWithPin("000000"))
        XCTAssertTrue(store.isAppLocked)
        XCTAssertTrue(store.items.isEmpty)
        XCTAssertTrue(TypicaWorkspaceView.shouldShowLockGate(for: store))

        XCTAssertTrue(try store.unlockAppWithPin("246810"))
        XCTAssertFalse(store.isAppLocked)
        XCTAssertFalse(TypicaWorkspaceView.shouldShowLockGate(for: store))
        XCTAssertTrue(store.items.contains(where: { $0.id == seededPublicId }))
        XCTAssertTrue(store.items.contains(where: { $0.id == seededVaultId }))
        XCTAssertEqual(store.selectedItemDetail?.item.id, seededPublicId)
        XCTAssertEqual(store.selectedItemDetail?.item.contentInline, "Sensitive recent draft content")

        layout.bind(to: store)
        XCTAssertEqual(layout.editorTitleDraft, "Recent Public Note")
        XCTAssertEqual(layout.editorContentDraft, "Sensitive recent draft content")

        try store.lockApp()
        XCTAssertTrue(store.isAppLocked)
        XCTAssertTrue(store.items.isEmpty)
        XCTAssertNil(store.selectedItemDetail)
        XCTAssertEqual(layout.editorTitleDraft, "")
        XCTAssertEqual(layout.editorContentDraft, "")
        XCTAssertTrue(TypicaWorkspaceView.shouldShowLockGate(for: store))

        let failingBio = MockBiometricEvaluator(available: true, result: false)
        let bioFailedResult = try await store.unlockAppWithBiometrics(using: failingBio)
        XCTAssertFalse(bioFailedResult)
        XCTAssertTrue(store.isAppLocked)
        XCTAssertEqual(failingBio.calls, 1)

        let passingBio = MockBiometricEvaluator(available: true, result: true)
        let bioPassedResult = try await store.unlockAppWithBiometrics(using: passingBio)
        XCTAssertTrue(bioPassedResult)
        XCTAssertFalse(store.isAppLocked)
        XCTAssertEqual(passingBio.calls, 1)
        XCTAssertEqual(store.selectedItemDetail?.item.id, seededPublicId)

        let workspaceView = TypicaWorkspaceView(store: store, layout: layout)
        _ = workspaceView.body

        dispatcher.execute(commandId: "app.settings")
        XCTAssertTrue(layout.isSettingsPresented)
        dispatcher.execute(commandId: "app.auth")
        XCTAssertTrue(layout.isAuthPresented)
        dispatcher.execute(commandId: "app.lock_app")
        XCTAssertTrue(store.isAppLocked)
        XCTAssertFalse(layout.isSettingsPresented)
        XCTAssertFalse(layout.isAuthPresented)
    }

    @MainActor
    func testPasswordLoginEndpointSetupPatTokensAndKeychainStorage() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let keychain = InMemoryKeychainStore()
        let transport = MockAuthHTTPTransport { request in
            let url = request.url!
            let path = url.path
            if path == "/v1/auth/login/password" {
                let payload = "{\"owner\":{\"username\":\"nervouna\"},\"token\":\"tok_session_123\",\"token_id\":\"tid_1\",\"token_type\":\"session\",\"scopes\":[\"owner\"],\"expires_at\":null}"
                return (
                    HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                    Data(payload.utf8)
                )
            }
            if path == "/v1/auth/tokens" && request.httpMethod == "POST" {
                let payload = "{\"id\":\"pat_1\",\"name\":\"CLI\",\"token\":\"pat_secret_abc\",\"token_type\":\"pat\",\"scopes\":[\"items:read\",\"search\"],\"folder_scope\":null,\"expires_at\":null,\"created_at\":1000}"
                return (
                    HTTPURLResponse(url: url, statusCode: 201, httpVersion: nil, headerFields: nil)!,
                    Data(payload.utf8)
                )
            }
            if path == "/v1/auth/tokens" && request.httpMethod == "GET" {
                let payload = "{\"tokens\":[{\"id\":\"pat_1\",\"name\":\"CLI\",\"token_type\":\"pat\",\"scopes\":[\"items:read\",\"search\"],\"folder_scope\":null,\"expires_at\":null,\"last_used_at\":null,\"revoked_at\":null,\"created_at\":1000}]}"
                return (
                    HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                    Data(payload.utf8)
                )
            }
            if path == "/v1/auth/tokens/pat_1" && request.httpMethod == "DELETE" {
                let payload = "{\"ok\":true,\"id\":\"pat_1\",\"revoked_at\":2000}"
                return (
                    HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                    Data(payload.utf8)
                )
            }
            if path == "/v1/auth/logout" && request.httpMethod == "POST" {
                let payload = "{\"ok\":true,\"revoked\":true,\"token_id\":\"tid_1\",\"revoked_at\":3000}"
                return (
                    HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                    Data(payload.utf8)
                )
            }
            return (
                HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!,
                Data("{\"error\":\"not found\"}".utf8)
            )
        }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            biometrics: MockBiometricEvaluator(result: true),
            passkeyAuthorizer: MockPasskeyAuthorizer(),
            transport: transport,
            settingsDefaults: UserDefaults(suiteName: "typica-auth-test-\(UUID().uuidString)")!
        )

        authStore.endpointURL = "https://notes.example.com/"
        try await authStore.loginWithPassword(username: "nervouna", password: "strong-password-123")

        XCTAssertTrue(authStore.isSignedIn)
        XCTAssertEqual(authStore.signedInUsername, "nervouna")
        XCTAssertEqual(authStore.normalizedEndpointURL, "https://notes.example.com")
        XCTAssertTrue(store.syncStatus.isConfigured)
        XCTAssertEqual(try keychain.readString(account: TypicaKeychainAccounts.bearerToken), "tok_session_123")
        XCTAssertNil(try bridge.getConfig(key: "auth.token"))

        let created = try await authStore.createScopedToken(
            name: "CLI",
            tokenType: .pat,
            scopes: [.itemsRead, .search]
        )
        XCTAssertEqual(created.token, "pat_secret_abc")
        XCTAssertEqual(authStore.lastCreatedRawToken, "pat_secret_abc")

        try await authStore.refreshTokens()
        XCTAssertEqual(authStore.tokens.count, 1)
        XCTAssertEqual(authStore.tokens.first?.id, "pat_1")

        try await authStore.revokeToken(id: "pat_1")
        XCTAssertTrue(authStore.tokens.first?.revokedAt != nil || authStore.tokens.isEmpty)

        try await authStore.logout()
        XCTAssertFalse(authStore.isSignedIn)
        XCTAssertFalse(store.syncStatus.isConfigured)
        XCTAssertNil(try keychain.readString(account: TypicaKeychainAccounts.bearerToken))

        try authStore.configureManualPAT(endpoint: "https://sync.example.com", token: "manual_pat_999")
        XCTAssertTrue(authStore.isSignedIn)
        XCTAssertTrue(store.syncStatus.isConfigured)
        XCTAssertEqual(try keychain.readString(account: TypicaKeychainAccounts.bearerToken), "manual_pat_999")
    }

    @MainActor
    func testPasskeyRegistrationAndAssertionCoordinatorRoundTrip() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let keychain = InMemoryKeychainStore()
        try keychain.saveString("owner_tok_initial", account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)

        let challengeBytes = Data([1, 2, 3, 4, 5, 6, 7, 8])
        let challengeB64 = Base64URLCodec.encode(challengeBytes)
        let userBytes = Data("owner-1".utf8)
        let userB64 = Base64URLCodec.encode(userBytes)
        let credIdBytes = Data([10, 20, 30, 40])
        let credIdB64 = Base64URLCodec.encode(credIdBytes)

        let passkeyAuthorizer = MockPasskeyAuthorizer()
        passkeyAuthorizer.registrationResult = .success(
            PasskeyRegistrationCredential(
                credentialID: credIdBytes,
                rawClientDataJSON: Data("{\"challenge\":\"\(challengeB64)\"}".utf8),
                rawAttestationObject: Data([9, 9, 9])
            )
        )
        passkeyAuthorizer.assertionResult = .success(
            PasskeyAssertionCredential(
                credentialID: credIdBytes,
                rawClientDataJSON: Data("{\"challenge\":\"\(challengeB64)\"}".utf8),
                rawAuthenticatorData: Data([7, 7, 7]),
                signature: Data([8, 8, 8]),
                userID: userBytes
            )
        )

        let transport = MockAuthHTTPTransport { request in
            let url = request.url!
            switch url.path {
            case "/v1/auth/passkey/register/options":
                let json = "{\"challenge_id\":\"chg_reg_1\",\"expires_at\":9999999999,\"options\":{\"challenge\":\"\(challengeB64)\",\"rp\":{\"name\":\"Typica\",\"id\":\"notes.example.com\"},\"user\":{\"id\":\"\(userB64)\",\"name\":\"nervouna\",\"displayName\":\"nervouna\"}}}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(json.utf8))
            case "/v1/auth/passkey/register/verify":
                let json = "{\"verified\":true,\"credential_id\":\"\(credIdB64)\",\"device_name\":\"MacBook Touch ID\",\"credential_device_type\":\"multiDevice\",\"credential_backed_up\":true,\"created_at\":1234}"
                return (HTTPURLResponse(url: url, statusCode: 201, httpVersion: nil, headerFields: nil)!, Data(json.utf8))
            case "/v1/auth/passkey/login/options":
                let json = "{\"challenge_id\":\"chg_login_1\",\"expires_at\":9999999999,\"options\":{\"challenge\":\"\(challengeB64)\",\"rpId\":\"notes.example.com\",\"allowCredentials\":[{\"id\":\"\(credIdB64)\"}]}}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(json.utf8))
            case "/v1/auth/passkey/login/verify":
                let json = "{\"verified\":true,\"owner\":{\"username\":\"nervouna\"},\"credential_id\":\"\(credIdB64)\",\"token\":\"tok_passkey_777\",\"token_id\":\"tid_pk\",\"token_type\":\"session\",\"scopes\":[\"owner\"],\"expires_at\":null}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(json.utf8))
            default:
                return (HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!, Data("{}".utf8))
            }
        }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            biometrics: MockBiometricEvaluator(result: true),
            passkeyAuthorizer: passkeyAuthorizer,
            transport: transport,
            settingsDefaults: UserDefaults(suiteName: "typica-passkey-test-\(UUID().uuidString)")!
        )
        authStore.endpointURL = "https://notes.example.com"
        authStore.loadPersistedSessionIfUnlocked()

        let enrolled = try await authStore.registerPasskey(deviceName: "MacBook Touch ID")
        XCTAssertTrue(enrolled.verified)
        XCTAssertEqual(enrolled.credentialId, credIdB64)
        XCTAssertEqual(passkeyAuthorizer.lastRegistrationChallenge?.rpId, "notes.example.com")
        XCTAssertEqual(passkeyAuthorizer.lastRegistrationChallenge?.challenge, challengeBytes)
        XCTAssertEqual(passkeyAuthorizer.lastRegistrationChallenge?.userName, "nervouna")

        try keychain.deleteSecret(account: TypicaKeychainAccounts.bearerToken)
        try await authStore.loginWithPasskey()
        XCTAssertTrue(authStore.isSignedIn)
        XCTAssertEqual(authStore.signedInUsername, "nervouna")
        XCTAssertEqual(passkeyAuthorizer.lastAssertionChallenge?.rpId, "notes.example.com")
        XCTAssertEqual(passkeyAuthorizer.lastAssertionChallenge?.allowCredentialIDs, [credIdBytes])
        XCTAssertEqual(try keychain.readString(account: TypicaKeychainAccounts.bearerToken), "tok_passkey_777")
        XCTAssertTrue(store.syncStatus.isConfigured)
    }

    @MainActor
    func testPrivacyVaultSetup24WordRecoveryUnlockLockAndBiometricVaultCache() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let keychain = InMemoryKeychainStore()
        let biometrics = MockBiometricEvaluator(available: true, result: true)
        let transport = MockAuthHTTPTransport { request in
            (HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data("{}".utf8))
        }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            biometrics: biometrics,
            passkeyAuthorizer: MockPasskeyAuthorizer(),
            transport: transport,
            settingsDefaults: UserDefaults(suiteName: "typica-vault-test-\(UUID().uuidString)")!
        )

        let setup = try await authStore.setupPrivacyVault(
            passphrase: "correct-horse-battery-staple",
            syncToServer: false
        )
        XCTAssertTrue(store.vaultConfigured)
        XCTAssertTrue(store.vaultUnlocked)
        XCTAssertEqual(setup.recoveryKeyMnemonic.split(whereSeparator: { $0.isWhitespace }).count, 24)
        XCTAssertFalse(setup.recoveryKeyBase32.isEmpty)
        XCTAssertNotNil(authStore.pendingRecoverySetup)

        authStore.acknowledgeRecoveryKeySaved()
        XCTAssertNil(authStore.pendingRecoverySetup)

        let vaultFolder = try store.createFolder(name: "Vault", isVault: true)
        let secret = try store.createItem(
            title: "Vault Key",
            content: "Secret payload",
            folderId: vaultFolder.id,
            encrypt: true
        )
        XCTAssertFalse(secret.item.decryptionLocked)

        try authStore.enableBiometricVaultUnlock(passphrase: "correct-horse-battery-staple")
        XCTAssertTrue(authStore.biometricVaultUnlockEnabled)

        authStore.lockVault()
        XCTAssertFalse(store.vaultUnlocked)
        XCTAssertEqual(try bridge.getItem(id: secret.item.id)?.item.decryptionLocked, true)

        let bioVaultUnlocked = try await authStore.unlockVaultWithBiometrics()
        XCTAssertTrue(bioVaultUnlocked)
        XCTAssertTrue(store.vaultUnlocked)
        XCTAssertEqual(try bridge.getItem(id: secret.item.id)?.item.contentInline, "Secret payload")

        authStore.lockVault()
        XCTAssertFalse(store.vaultUnlocked)
        XCTAssertFalse(try authStore.unlockVault(passphrase: "wrong-pass"))
        XCTAssertFalse(store.vaultUnlocked)
        XCTAssertTrue(try authStore.unlockVault(passphrase: "correct-horse-battery-staple"))
        XCTAssertTrue(store.vaultUnlocked)

        let authView = TypicaAuthView(workspaceStore: store, authStore: authStore)
        _ = authView.body
        let lockView = DeviceLockGateView(workspaceStore: store, authStore: authStore)
        _ = lockView.body
    }

    @MainActor
    func testSetupPrivacyVaultPreventsOverwriteWhenServerAlreadyConfigured() async throws {
        let serverBridge = try TypicaWorkspaceBridge(
            inMemoryBlobsDirectoryURL: tempRoot.appendingPathComponent("server-blobs-a", isDirectory: true)
        )
        let serverVault = try serverBridge.setupVault(passphrase: "server-master-pass-1")

        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let keychain = InMemoryKeychainStore()
        try keychain.saveString("tok_vault_a", account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)
        let suite = "typica-vault-precheck-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let transport = MockAuthHTTPTransport { request in
            let url = request.url!
            if url.path == "/v1/auth/vault/params" && request.httpMethod == "GET" {
                let payload = "{\"configured\":true,\"vault_kdf_salt\":\"\(serverVault.vaultKdfSalt)\",\"vault_key_check\":\"\(serverVault.vaultKeyCheck)\",\"updated_at\":1000}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            return (HTTPURLResponse(url: url, statusCode: 500, httpVersion: nil, headerFields: nil)!, Data("{}".utf8))
        }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            biometrics: MockBiometricEvaluator(result: true),
            passkeyAuthorizer: MockPasskeyAuthorizer(),
            transport: transport,
            settingsDefaults: defaults
        )
        authStore.endpointURL = "https://notes.example.com"
        authStore.loadPersistedSessionIfUnlocked()

        do {
            _ = try await authStore.setupPrivacyVault(passphrase: "conflicting-local-pass", syncToServer: true)
            XCTFail("Expected vaultAlreadyConfiguredOnServer error")
        } catch let error as AuthFlowError {
            XCTAssertEqual(error, .vaultAlreadyConfiguredOnServer)
        }

        XCTAssertFalse(store.vaultConfigured)
        XCTAssertFalse(store.vaultUnlocked)
        XCTAssertNil(authStore.pendingRecoverySetup)
        XCTAssertFalse(authStore.vaultServerSyncPending)
        XCTAssertFalse(transport.requests().contains(where: { $0.url.path == "/v1/auth/vault/setup" }))

        try await authStore.syncVaultParamsFromServer()
        XCTAssertTrue(store.vaultConfigured)
        XCTAssertFalse(store.vaultUnlocked)
        XCTAssertFalse(try authStore.unlockVault(passphrase: "conflicting-local-pass"))
        XCTAssertTrue(try authStore.unlockVault(passphrase: "server-master-pass-1"))
    }

    @MainActor
    func testSetupPrivacyVaultPersistsPendingSyncOnTransientFailureAndRecoversViaRetry() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let keychain = InMemoryKeychainStore()
        try keychain.saveString("tok_vault_b", account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)
        let suite = "typica-vault-retry-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let transport = MockAuthHTTPTransport { request in
            let url = request.url!
            if url.path == "/v1/auth/vault/params" && request.httpMethod == "GET" {
                let payload = "{\"configured\":false,\"vault_kdf_salt\":null,\"vault_key_check\":null,\"updated_at\":1000}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            if url.path == "/v1/auth/vault/setup" && request.httpMethod == "PUT" {
                return (HTTPURLResponse(url: url, statusCode: 503, httpVersion: nil, headerFields: nil)!, Data("{\"error\":\"service unavailable\"}".utf8))
            }
            return (HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!, Data("{}".utf8))
        }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            biometrics: MockBiometricEvaluator(result: true),
            passkeyAuthorizer: MockPasskeyAuthorizer(),
            transport: transport,
            settingsDefaults: defaults
        )
        authStore.endpointURL = "https://notes.example.com"
        authStore.loadPersistedSessionIfUnlocked()

        do {
            _ = try await authStore.setupPrivacyVault(passphrase: "local-transient-pass", syncToServer: true)
            XCTFail("Expected HTTP 503 error")
        } catch let error as AuthFlowError {
            XCTAssertEqual(error, .httpError(status: 503, message: "service unavailable"))
        }

        XCTAssertTrue(store.vaultConfigured)
        XCTAssertTrue(authStore.vaultServerSyncPending)
        XCTAssertTrue(defaults.bool(forKey: "typica.auth.vault_server_sync_pending"))
        let recoverySetup = try XCTUnwrap(authStore.pendingRecoverySetup)

        let authView = TypicaAuthView(workspaceStore: store, authStore: authStore)
        _ = authView.body

        transport.setHandler { request in
            let url = request.url!
            if url.path == "/v1/auth/vault/setup" && request.httpMethod == "PUT" {
                let obj = try JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: Any]
                let salt = (obj?["vault_kdf_salt"] as? String) ?? ""
                let check = (obj?["vault_key_check"] as? String) ?? ""
                let payload = "{\"configured\":true,\"vault_kdf_salt\":\"\(salt)\",\"vault_key_check\":\"\(check)\",\"updated_at\":2000}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            return (HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!, Data("{}".utf8))
        }

        let restartedAuthStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            biometrics: MockBiometricEvaluator(result: true),
            passkeyAuthorizer: MockPasskeyAuthorizer(),
            transport: transport,
            settingsDefaults: defaults
        )
        restartedAuthStore.endpointURL = "https://notes.example.com"
        restartedAuthStore.loadPersistedSessionIfUnlocked()
        XCTAssertTrue(restartedAuthStore.vaultServerSyncPending)
        XCTAssertNil(restartedAuthStore.pendingRecoverySetup)

        try await restartedAuthStore.retrySyncVaultParamsToServer()
        XCTAssertFalse(restartedAuthStore.vaultServerSyncPending)
        XCTAssertFalse(defaults.bool(forKey: "typica.auth.vault_server_sync_pending"))

        let setupPut = try XCTUnwrap(transport.requests().last(where: { $0.url.path == "/v1/auth/vault/setup" }))
        let putBody = try JSONSerialization.jsonObject(with: setupPut.body ?? Data()) as? [String: Any]
        XCTAssertEqual(putBody?["vault_kdf_salt"] as? String, recoverySetup.vaultKdfSalt)
        XCTAssertEqual(putBody?["vault_key_check"] as? String, recoverySetup.vaultKeyCheck)
    }

    @MainActor
    func testSetupPrivacyVault409ConflictPreservesRecoveryPathToImportServerParams() async throws {
        let serverBridge = try TypicaWorkspaceBridge(
            inMemoryBlobsDirectoryURL: tempRoot.appendingPathComponent("server-blobs-c", isDirectory: true)
        )
        let serverVault = try serverBridge.setupVault(passphrase: "server-winning-pass")

        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let keychain = InMemoryKeychainStore()
        try keychain.saveString("tok_vault_c", account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)
        let suite = "typica-vault-409-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let transport = MockAuthHTTPTransport { request in
            let url = request.url!
            if url.path == "/v1/auth/vault/params" && request.httpMethod == "GET" {
                let payload = "{\"configured\":false,\"vault_kdf_salt\":null,\"vault_key_check\":null,\"updated_at\":1000}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            if url.path == "/v1/auth/vault/setup" && request.httpMethod == "PUT" {
                return (HTTPURLResponse(url: url, statusCode: 409, httpVersion: nil, headerFields: nil)!, Data("{\"error\":\"Vault is already configured\"}".utf8))
            }
            return (HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!, Data("{}".utf8))
        }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            biometrics: MockBiometricEvaluator(result: true),
            passkeyAuthorizer: MockPasskeyAuthorizer(),
            transport: transport,
            settingsDefaults: defaults
        )
        authStore.endpointURL = "https://notes.example.com"
        authStore.loadPersistedSessionIfUnlocked()

        do {
            _ = try await authStore.setupPrivacyVault(passphrase: "local-losing-pass", syncToServer: true)
            XCTFail("Expected HTTP 409 conflict")
        } catch let error as AuthFlowError {
            XCTAssertEqual(error, .httpError(status: 409, message: "Vault is already configured"))
        }

        XCTAssertTrue(store.vaultConfigured)
        XCTAssertTrue(authStore.vaultServerSyncPending)
        XCTAssertNotNil(authStore.pendingRecoverySetup)

        transport.setHandler { request in
            let url = request.url!
            if url.path == "/v1/auth/vault/params" && request.httpMethod == "GET" {
                let payload = "{\"configured\":true,\"vault_kdf_salt\":\"\(serverVault.vaultKdfSalt)\",\"vault_key_check\":\"\(serverVault.vaultKeyCheck)\",\"updated_at\":2000}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            return (HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!, Data("{}".utf8))
        }

        let authView = TypicaAuthView(workspaceStore: store, authStore: authStore)
        _ = authView.body

        try await authStore.syncVaultParamsFromServer()
        XCTAssertFalse(authStore.vaultServerSyncPending)
        XCTAssertNil(authStore.pendingRecoverySetup)
        XCTAssertFalse(store.vaultUnlocked)
        XCTAssertFalse(try authStore.unlockVault(passphrase: "local-losing-pass"))
        XCTAssertTrue(try authStore.unlockVault(passphrase: "server-winning-pass"))
        XCTAssertTrue(store.vaultUnlocked)
    }

    func testNormalizeEndpointRejectsRemoteCleartextHTTPAndAllowsLoopbackAndHTTPS() throws {
        XCTAssertEqual(
            try TypicaAuthAPIClient.normalizeEndpoint("https://notes.example.com/").absoluteString,
            "https://notes.example.com"
        )
        XCTAssertEqual(
            try TypicaAuthAPIClient.normalizeEndpoint("http://localhost:8787/").absoluteString,
            "http://localhost:8787"
        )
        XCTAssertEqual(
            try TypicaAuthAPIClient.normalizeEndpoint("http://127.0.0.1:8787").absoluteString,
            "http://127.0.0.1:8787"
        )
        XCTAssertEqual(
            try TypicaAuthAPIClient.normalizeEndpoint("http://[::1]:8787").absoluteString,
            "http://[::1]:8787"
        )

        XCTAssertThrowsError(try TypicaAuthAPIClient.normalizeEndpoint("http://notes.example.com")) { error in
            XCTAssertEqual(error as? AuthFlowError, .invalidEndpoint)
        }
        XCTAssertThrowsError(try TypicaAuthAPIClient.normalizeEndpoint("http://192.168.1.50:8787")) { error in
            XCTAssertEqual(error as? AuthFlowError, .invalidEndpoint)
        }
    }

    @MainActor
    func testPinUnlockRateLimitingPersistsCooldownEscalatesAndResetsOnSuccess() async throws {
        let seeder = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        try seeder.setLocalPin("246810")

        let suiteName = "typica-pin-ratelimit-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suiteName)!
        defer { defaults.removePersistentDomain(forName: suiteName) }

        var currentNow = Date(timeIntervalSince1970: 1_700_000_000)
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge, defaults: defaults, now: { currentNow })
        try store.bootstrapColdStart()
        XCTAssertTrue(store.isAppLocked)

        for attempt in 1...4 {
            XCTAssertFalse(try store.unlockAppWithPin("000000"))
            XCTAssertEqual(store.pinFailedAttempts, attempt)
            XCTAssertEqual(store.pinLockoutRemainingSeconds, 0)
        }

        XCTAssertFalse(try store.unlockAppWithPin("000000"))
        XCTAssertEqual(store.pinFailedAttempts, 5)
        XCTAssertEqual(store.pinLockoutRemainingSeconds, 5)

        XCTAssertThrowsError(try store.unlockAppWithPin("246810")) { error in
            guard case WorkspaceError.invalidInput(let message) = error else {
                XCTFail("Expected invalidInput lockout error, got \(error)")
                return
            }
            XCTAssertTrue(message.contains("5 seconds"))
        }
        XCTAssertTrue(store.isAppLocked)
        XCTAssertEqual(store.pinFailedAttempts, 5)

        let reopenedBridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let restartedStore = TypicaWorkspaceStore(bridge: reopenedBridge, defaults: defaults, now: { currentNow })
        try restartedStore.bootstrapColdStart()
        XCTAssertEqual(restartedStore.pinFailedAttempts, 5)
        XCTAssertEqual(restartedStore.pinLockoutRemainingSeconds, 5)
        XCTAssertThrowsError(try restartedStore.unlockAppWithPin("246810"))

        let expectedCooldowns = [15, 30, 60, 120, 300, 300]
        var previousCooldown = 5
        for expected in expectedCooldowns {
            currentNow = currentNow.addingTimeInterval(TimeInterval(previousCooldown))
            XCTAssertEqual(restartedStore.pinLockoutRemainingSeconds, 0)
            XCTAssertFalse(try restartedStore.unlockAppWithPin("111111"))
            XCTAssertEqual(restartedStore.pinLockoutRemainingSeconds, expected)
            previousCooldown = expected
        }

        currentNow = currentNow.addingTimeInterval(300)
        XCTAssertTrue(try restartedStore.unlockAppWithPin("246810"))
        XCTAssertFalse(restartedStore.isAppLocked)
        XCTAssertEqual(restartedStore.pinFailedAttempts, 0)
        XCTAssertEqual(restartedStore.pinLockoutRemainingSeconds, 0)

        let verifiedResetStore = TypicaWorkspaceStore(
            bridge: try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL),
            defaults: defaults,
            now: { currentNow }
        )
        try verifiedResetStore.bootstrapColdStart()
        XCTAssertEqual(verifiedResetStore.pinFailedAttempts, 0)
        XCTAssertEqual(verifiedResetStore.pinLockoutRemainingSeconds, 0)

        for _ in 1...5 {
            XCTAssertFalse(try verifiedResetStore.unlockAppWithPin("000000"))
        }
        XCTAssertEqual(verifiedResetStore.pinLockoutRemainingSeconds, 5)
        let bioResult = try await verifiedResetStore.unlockAppWithBiometrics(
            using: MockBiometricEvaluator(available: true, result: true)
        )
        XCTAssertTrue(bioResult)
        XCTAssertEqual(verifiedResetStore.pinFailedAttempts, 0)
        XCTAssertEqual(verifiedResetStore.pinLockoutRemainingSeconds, 0)

        try verifiedResetStore.lockApp()
        for _ in 1...5 {
            XCTAssertFalse(try verifiedResetStore.unlockAppWithPin("000000"))
        }
        XCTAssertEqual(verifiedResetStore.pinLockoutRemainingSeconds, 5)
        try verifiedResetStore.setLocalPin("654321")
        XCTAssertEqual(verifiedResetStore.pinFailedAttempts, 0)
        XCTAssertEqual(verifiedResetStore.pinLockoutRemainingSeconds, 0)
    }

    @MainActor
    func testPasskeyListAndRevokeStateUpdatesEndpointSwitchAndLogoutReset() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let keychain = InMemoryKeychainStore()
        try keychain.saveString("owner_session_tok", account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)
        let suite = "typica-passkey-mgmt-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let transport = MockAuthHTTPTransport { request in
            let url = request.url!
            if url.host == "notes.example.com" && url.path == "/v1/auth/passkeys" && request.httpMethod == "GET" {
                let payload = """
                {"passkeys":[
                  {"credential_id":"cred/alpha+1","device_name":"MacBook Touch ID","transports":["internal"],"created_at":1700000000000,"last_used_at":1700000500000},
                  {"credential_id":"cred-beta","device_name":"iPhone Face ID","transports":["internal","hybrid"],"created_at":1699999000000,"last_used_at":null}
                ]}
                """
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            if url.absoluteString == "https://notes.example.com/v1/auth/passkeys/cred%2Falpha%2B1" && request.httpMethod == "DELETE" {
                let payload = "{\"ok\":true,\"credential_id\":\"cred/alpha+1\",\"deleted\":true}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            if url.host == "other.example.com" && url.path == "/v1/auth/passkeys" && request.httpMethod == "GET" {
                let payload = "{\"passkeys\":[{\"credential_id\":\"cred-gamma\",\"device_name\":\"iPad Passkey\",\"transports\":[\"internal\"],\"created_at\":1700001000000,\"last_used_at\":null}]}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            return (HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!, Data("{\"error\":\"not found\"}".utf8))
        }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            biometrics: MockBiometricEvaluator(result: true),
            passkeyAuthorizer: MockPasskeyAuthorizer(),
            transport: transport,
            settingsDefaults: defaults
        )
        authStore.endpointURL = "https://notes.example.com"
        authStore.loadPersistedSessionIfUnlocked()

        let client = TypicaAuthAPIClient(transport: transport)
        let listed = try await client.listPasskeys(
            endpoint: URL(string: "https://notes.example.com")!,
            token: "owner_session_tok"
        )
        XCTAssertEqual(listed.count, 2)
        XCTAssertEqual(listed[0].credentialId, "cred/alpha+1")
        XCTAssertEqual(listed[0].deviceName, "MacBook Touch ID")
        XCTAssertEqual(listed[0].lastUsedAt, 1_700_000_500_000)
        XCTAssertNil(listed[1].lastUsedAt)

        try await authStore.refreshPasskeys()
        XCTAssertEqual(authStore.passkeys.map(\.credentialId), ["cred/alpha+1", "cred-beta"])
        XCTAssertNil(authStore.errorMessage)

        let authView = TypicaAuthView(workspaceStore: store, authStore: authStore)
        _ = authView.body

        let revokeResponse = try await authStore.revokePasskey(id: "cred/alpha+1")
        XCTAssertTrue(revokeResponse.ok)
        XCTAssertTrue(revokeResponse.deleted)
        XCTAssertEqual(revokeResponse.credentialId, "cred/alpha+1")
        XCTAssertEqual(authStore.passkeys.map(\.credentialId), ["cred-beta"])
        XCTAssertNotNil(authStore.statusMessage)

        let deleteRequest = try XCTUnwrap(transport.requests().last(where: { $0.method == "DELETE" }))
        XCTAssertEqual(deleteRequest.url.absoluteString, "https://notes.example.com/v1/auth/passkeys/cred%2Falpha%2B1")
        XCTAssertEqual(deleteRequest.authorization, "Bearer owner_session_tok")

        authStore.endpointURL = "https://other.example.com"
        XCTAssertTrue(authStore.passkeys.isEmpty)

        try await authStore.refreshPasskeys()
        XCTAssertEqual(authStore.passkeys.map(\.credentialId), ["cred-gamma"])

        try await authStore.logout()
        XCTAssertTrue(authStore.passkeys.isEmpty)
        XCTAssertFalse(authStore.isSignedIn)
    }

    @MainActor
    func testOwnerPasswordRotationUpdatesStateRevokedSessionsAndValidatesInput() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let keychain = InMemoryKeychainStore()
        try keychain.saveString("owner_session_tok", account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)
        let suite = "typica-password-rotate-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let transport = MockAuthHTTPTransport { request in
            let url = request.url!
            if url.path == "/v1/auth/password" && request.httpMethod == "PUT" {
                let obj = (try? JSONSerialization.jsonObject(with: request.httpBody ?? Data())) as? [String: Any]
                let revoke = (obj?["revoke_other_sessions"] as? Bool) ?? true
                let revokedCount = revoke ? 2 : 0
                let payload = "{\"ok\":true,\"updated_at\":1700002000000,\"revoked_sessions\":\(revokedCount)}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            if url.path == "/v1/auth/logout" && request.httpMethod == "POST" {
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data("{\"ok\":true}".utf8))
            }
            return (HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!, Data("{}".utf8))
        }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            biometrics: MockBiometricEvaluator(result: true),
            passkeyAuthorizer: MockPasskeyAuthorizer(),
            transport: transport,
            settingsDefaults: defaults
        )
        authStore.endpointURL = "https://notes.example.com"
        authStore.loadPersistedSessionIfUnlocked()

        do {
            _ = try await authStore.changePassword(
                currentPassword: "",
                newPassword: "new-strong-password-1",
                confirmation: "new-strong-password-1",
                revokeOtherSessions: true
            )
            XCTFail("Expected invalidInput for empty currentPassword")
        } catch let error as AuthFlowError {
            XCTAssertEqual(error, .invalidInput("Current password must not be empty."))
        }

        do {
            _ = try await authStore.changePassword(
                currentPassword: "old-password",
                newPassword: "short",
                confirmation: "short",
                revokeOtherSessions: true
            )
            XCTFail("Expected invalidInput for short newPassword")
        } catch let error as AuthFlowError {
            XCTAssertEqual(error, .invalidInput("New password must be at least 8 characters."))
        }

        do {
            _ = try await authStore.changePassword(
                currentPassword: "old-password",
                newPassword: "valid-password-1",
                confirmation: "different-password-2",
                revokeOtherSessions: true
            )
            XCTFail("Expected invalidInput for confirmation mismatch")
        } catch let error as AuthFlowError {
            XCTAssertEqual(error, .invalidInput("New password and confirmation do not match."))
        }
        XCTAssertTrue(transport.requests().isEmpty)

        let revokeRes = try await authStore.changePassword(
            currentPassword: "old-password",
            newPassword: "new-strong-password-1",
            confirmation: "new-strong-password-1",
            revokeOtherSessions: true
        )
        XCTAssertTrue(revokeRes.ok)
        XCTAssertEqual(revokeRes.revokedSessions, 2)
        XCTAssertEqual(authStore.lastPasswordRotation?.revokedSessions, 2)
        XCTAssertTrue(authStore.statusMessage?.contains("2") == true)
        XCTAssertNil(authStore.errorMessage)

        let keepRes = try await authStore.changePassword(
            currentPassword: "new-strong-password-1",
            newPassword: "new-strong-password-2",
            confirmation: "new-strong-password-2",
            revokeOtherSessions: false
        )
        XCTAssertEqual(keepRes.revokedSessions, 0)
        XCTAssertEqual(authStore.lastPasswordRotation?.revokedSessions, 0)

        let putRequests = transport.requests().filter { $0.method == "PUT" && $0.url.path == "/v1/auth/password" }
        XCTAssertEqual(putRequests.count, 2)
        let lastBody = try JSONSerialization.jsonObject(with: putRequests[1].body ?? Data()) as? [String: Any]
        XCTAssertEqual(lastBody?["current_password"] as? String, "new-strong-password-1")
        XCTAssertEqual(lastBody?["new_password"] as? String, "new-strong-password-2")
        XCTAssertEqual(lastBody?["revoke_other_sessions"] as? Bool, false)

        try await authStore.logout()
        XCTAssertNil(authStore.lastPasswordRotation)
    }

    @MainActor
    func testPasskeyAndPasswordErrorHandling401_403_429() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let keychain = InMemoryKeychainStore()
        try keychain.saveString("pat_non_owner", account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)
        let suite = "typica-auth-errors-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        enum Scenario: Sendable {
            case forbidden
            case unauthorized
            case rateLimited
        }
        let scenarioBox = NSLock()
        nonisolated(unsafe) var currentScenario: Scenario = .forbidden

        let transport = MockAuthHTTPTransport { request in
            let url = request.url!
            let scenario = scenarioBox.withLock { currentScenario }
            switch scenario {
            case .forbidden:
                if url.path == "/v1/auth/passkeys" && request.httpMethod == "GET" {
                    return (
                        HTTPURLResponse(url: url, statusCode: 403, httpVersion: nil, headerFields: nil)!,
                        Data("{\"error\":\"Forbidden\",\"message\":\"Owner scope required\"}".utf8)
                    )
                }
                if url.path.hasPrefix("/v1/auth/passkeys/") && request.httpMethod == "DELETE" {
                    return (
                        HTTPURLResponse(url: url, statusCode: 403, httpVersion: nil, headerFields: nil)!,
                        Data("{\"error\":\"Forbidden\",\"message\":\"Revoking passkeys requires an owner session\"}".utf8)
                    )
                }
                if url.path == "/v1/auth/password" && request.httpMethod == "PUT" {
                    return (
                        HTTPURLResponse(url: url, statusCode: 403, httpVersion: nil, headerFields: nil)!,
                        Data("{\"error\":\"Forbidden\",\"message\":\"Changing password requires an owner session\"}".utf8)
                    )
                }
            case .unauthorized:
                return (
                    HTTPURLResponse(url: url, statusCode: 401, httpVersion: nil, headerFields: nil)!,
                    Data("{\"error\":\"Invalid current password\"}".utf8)
                )
            case .rateLimited:
                return (
                    HTTPURLResponse(
                        url: url,
                        statusCode: 429,
                        httpVersion: nil,
                        headerFields: ["Retry-After": "120"]
                    )!,
                    Data("{\"error\":\"Too many password attempts\",\"retry_after_seconds\":120}".utf8)
                )
            }
            return (HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!, Data("{}".utf8))
        }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            biometrics: MockBiometricEvaluator(result: true),
            passkeyAuthorizer: MockPasskeyAuthorizer(),
            transport: transport,
            settingsDefaults: defaults
        )
        authStore.endpointURL = "https://notes.example.com"
        authStore.loadPersistedSessionIfUnlocked()

        do {
            try await authStore.refreshPasskeys()
            XCTFail("Expected 403 on listPasskeys")
        } catch let error as AuthFlowError {
            guard case .httpError(let status, _) = error else {
                return XCTFail("Expected httpError, got \(error)")
            }
            XCTAssertEqual(status, 403)
            XCTAssertTrue(authStore.errorMessage?.contains("Owner scope required") == true)
        }

        do {
            _ = try await authStore.revokePasskey(id: "cred-1")
            XCTFail("Expected 403 on revokePasskey")
        } catch let error as AuthFlowError {
            guard case .httpError(let status, _) = error else {
                return XCTFail("Expected httpError, got \(error)")
            }
            XCTAssertEqual(status, 403)
            XCTAssertTrue(authStore.errorMessage?.contains("owner session") == true)
        }

        do {
            _ = try await authStore.changePassword(
                currentPassword: "old-password",
                newPassword: "new-password-123"
            )
            XCTFail("Expected 403 on changePassword")
        } catch let error as AuthFlowError {
            guard case .httpError(let status, _) = error else {
                return XCTFail("Expected httpError, got \(error)")
            }
            XCTAssertEqual(status, 403)
            XCTAssertTrue(authStore.errorMessage?.contains("owner session") == true)
        }

        scenarioBox.withLock { currentScenario = .unauthorized }
        do {
            _ = try await authStore.changePassword(
                currentPassword: "wrong-password",
                newPassword: "new-password-123"
            )
            XCTFail("Expected 401 on changePassword")
        } catch let error as AuthFlowError {
            guard case .httpError(let status, _) = error else {
                return XCTFail("Expected httpError, got \(error)")
            }
            XCTAssertEqual(status, 401)
            XCTAssertTrue(authStore.isSignedIn)
            XCTAssertTrue(authStore.errorMessage?.contains("Invalid current password") == true)
        }

        scenarioBox.withLock { currentScenario = .rateLimited }
        do {
            _ = try await authStore.changePassword(
                currentPassword: "old-password",
                newPassword: "new-password-123"
            )
            XCTFail("Expected 429 on changePassword")
        } catch let error as AuthFlowError {
            guard case .httpError(let status, let msg) = error else {
                return XCTFail("Expected httpError, got \(error)")
            }
            XCTAssertEqual(status, 429)
            XCTAssertTrue(msg.contains("120"))
            XCTAssertTrue(authStore.errorMessage?.contains("120") == true)
        }
    }

    @MainActor
    func testPasskeyListRevokeAndPasswordRotationOverMockSyncServer() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "owner_sess_real")
        defer { server.stop() }
        server.setPasskeys([
            [
                "credential_id": "cred_local_1",
                "device_name": "Mac Studio Touch ID",
                "transports": ["internal"],
                "created_at": 1_700_000_000_000,
                "last_used_at": 1_700_000_100_000,
            ],
            [
                "credential_id": "cred_local_2",
                "device_name": "YubiKey 5C",
                "transports": ["usb", "nfc"],
                "created_at": 1_699_999_000_000,
                "last_used_at": NSNull(),
            ],
        ])
        server.setOwnerPassword("initial-strong-password")
        server.setActiveOtherSessions(3)

        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let keychain = InMemoryKeychainStore()
        try keychain.saveString("owner_sess_real", account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)
        let suite = "typica-mock-server-auth-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            biometrics: MockBiometricEvaluator(result: true),
            passkeyAuthorizer: MockPasskeyAuthorizer(),
            transport: URLSessionAuthTransport(),
            settingsDefaults: defaults
        )
        authStore.endpointURL = server.baseURL
        authStore.loadPersistedSessionIfUnlocked()

        try await authStore.refreshPasskeys()
        XCTAssertEqual(authStore.passkeys.map(\.credentialId), ["cred_local_1", "cred_local_2"])

        let revoked = try await authStore.revokePasskey(id: "cred_local_1")
        XCTAssertTrue(revoked.deleted)
        XCTAssertEqual(authStore.passkeys.map(\.credentialId), ["cred_local_2"])
        XCTAssertEqual(server.currentPasskeys().count, 1)

        let rotated = try await authStore.changePassword(
            currentPassword: "initial-strong-password",
            newPassword: "rotated-strong-password",
            confirmation: "rotated-strong-password",
            revokeOtherSessions: true
        )
        XCTAssertTrue(rotated.ok)
        XCTAssertEqual(rotated.revokedSessions, 3)
        XCTAssertEqual(server.currentOwnerPassword(), "rotated-strong-password")
        XCTAssertEqual(server.currentActiveOtherSessions(), 0)

        server.setPasswordRateLimit(retryAfterSeconds: 45)
        do {
            _ = try await authStore.changePassword(
                currentPassword: "rotated-strong-password",
                newPassword: "another-strong-password"
            )
            XCTFail("Expected 429 rate limit")
        } catch let error as AuthFlowError {
            guard case .httpError(let status, _) = error else {
                return XCTFail("Expected httpError, got \(error)")
            }
            XCTAssertEqual(status, 429)
            XCTAssertTrue(authStore.errorMessage?.contains("45") == true)
        }
    }

    @MainActor
    func testStalePasskeyAndPasswordResponsesAreDiscardedOnEndpointSwitchLogoutAndResignIn() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let keychain = InMemoryKeychainStore()
        try keychain.saveString("owner_session_a", account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)
        let suite = "typica-stale-gen-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        final class Gate: @unchecked Sendable {
            private let lock = NSLock()
            private var entered = false
            private var enteredContinuation: CheckedContinuation<Void, Never>?
            private var releaseContinuation: CheckedContinuation<Void, Never>?

            func waitUntilEntered() async {
                await withCheckedContinuation { continuation in
                    lock.lock()
                    if entered {
                        lock.unlock()
                        continuation.resume()
                    } else {
                        enteredContinuation = continuation
                        lock.unlock()
                    }
                }
            }

            func enterAndSuspend() async {
                await withCheckedContinuation { continuation in
                    lock.lock()
                    entered = true
                    let waiter = enteredContinuation
                    enteredContinuation = nil
                    releaseContinuation = continuation
                    lock.unlock()
                    waiter?.resume()
                }
            }

            func release() {
                lock.lock()
                let waiter = releaseContinuation
                releaseContinuation = nil
                lock.unlock()
                waiter?.resume()
            }
        }

        let refreshSwitchGate = Gate()
        let refreshOverlapAGate = Gate()
        let refreshOverlapBGate = Gate()
        let refreshLogoutGate = Gate()
        let revokeGate = Gate()
        let passwordGate = Gate()

        enum Mode: Sendable {
            case refreshSwitch
            case refreshOverlap
            case refreshLogout
            case revokeOnSessionChange
            case passwordOnLogout
        }
        let modeLock = NSLock()
        nonisolated(unsafe) var mode: Mode = .refreshSwitch

        final class AsyncSuspendingTransport: AuthHTTPTransport, @unchecked Sendable {
            private let fn: @Sendable (URLRequest) async throws -> (Data, HTTPURLResponse)

            init(_ fn: @escaping @Sendable (URLRequest) async throws -> (Data, HTTPURLResponse)) {
                self.fn = fn
            }

            func send(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
                try await fn(request)
            }
        }

        let asyncTransport = AsyncSuspendingTransport { request in
            let url = request.url!
            let currentMode = modeLock.withLock { mode }
            if url.path == "/v1/auth/logout" && request.httpMethod == "POST" {
                return (
                    Data("{\"ok\":true,\"revoked\":true}".utf8),
                    HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!
                )
            }

            switch currentMode {
            case .refreshSwitch:
                if url.host == "a.example.com" && url.path == "/v1/auth/passkeys" {
                    await refreshSwitchGate.enterAndSuspend()
                    let json = "{\"passkeys\":[{\"credential_id\":\"cred-stale-a\",\"device_name\":\"Stale A\",\"transports\":[\"internal\"],\"created_at\":1700000000000,\"last_used_at\":null}]}"
                    return (Data(json.utf8), HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!)
                }
            case .refreshOverlap:
                if url.host == "a.example.com" && url.path == "/v1/auth/passkeys" {
                    await refreshOverlapAGate.enterAndSuspend()
                    let json = "{\"passkeys\":[{\"credential_id\":\"cred-stale-overlap\",\"device_name\":\"Stale Overlap\",\"transports\":[\"internal\"],\"created_at\":1700000000000,\"last_used_at\":null}]}"
                    return (Data(json.utf8), HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!)
                }
                if url.host == "b.example.com" && url.path == "/v1/auth/passkeys" {
                    await refreshOverlapBGate.enterAndSuspend()
                    let json = "{\"passkeys\":[{\"credential_id\":\"cred-fresh-b\",\"device_name\":\"Fresh B\",\"transports\":[\"internal\"],\"created_at\":1700000001000,\"last_used_at\":null}]}"
                    return (Data(json.utf8), HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!)
                }
            case .refreshLogout:
                if url.path == "/v1/auth/passkeys" {
                    await refreshLogoutGate.enterAndSuspend()
                    let json = "{\"passkeys\":[{\"credential_id\":\"cred-after-logout\",\"device_name\":\"After Logout\",\"transports\":[\"internal\"],\"created_at\":1700000000000,\"last_used_at\":null}]}"
                    return (Data(json.utf8), HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!)
                }
            case .revokeOnSessionChange:
                if url.path == "/v1/auth/passkeys/cred-keep" && request.httpMethod == "DELETE" {
                    await revokeGate.enterAndSuspend()
                    return (
                        Data("{\"error\":\"Unauthorized\"}".utf8),
                        HTTPURLResponse(url: url, statusCode: 401, httpVersion: nil, headerFields: nil)!
                    )
                }
            case .passwordOnLogout:
                if url.path == "/v1/auth/password" && request.httpMethod == "PUT" {
                    await passwordGate.enterAndSuspend()
                    let json = "{\"ok\":true,\"updated_at\":1700003000000,\"revoked_sessions\":1}"
                    return (Data(json.utf8), HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!)
                }
            }
            return (Data("{}".utf8), HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!)
        }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            biometrics: MockBiometricEvaluator(result: true),
            passkeyAuthorizer: MockPasskeyAuthorizer(),
            transport: asyncTransport,
            settingsDefaults: defaults
        )
        authStore.endpointURL = "https://a.example.com"
        authStore.loadPersistedSessionIfUnlocked()

        let switchTask = Task { @MainActor in
            try await authStore.refreshPasskeys()
        }
        await refreshSwitchGate.waitUntilEntered()
        XCTAssertTrue(authStore.isBusy)
        authStore.endpointURL = "https://b.example.com"
        authStore.statusMessage = "Switched endpoint."
        authStore.errorMessage = nil
        refreshSwitchGate.release()
        try await switchTask.value
        XCTAssertTrue(authStore.passkeys.isEmpty)
        XCTAssertEqual(authStore.statusMessage, "Switched endpoint.")
        XCTAssertNil(authStore.errorMessage)
        XCTAssertFalse(authStore.isBusy)

        modeLock.withLock { mode = .refreshOverlap }
        authStore.endpointURL = "https://a.example.com"
        let overlapTaskA = Task { @MainActor in
            try await authStore.refreshPasskeys()
        }
        await refreshOverlapAGate.waitUntilEntered()
        authStore.endpointURL = "https://b.example.com"
        let overlapTaskB = Task { @MainActor in
            try await authStore.refreshPasskeys()
        }
        await refreshOverlapBGate.waitUntilEntered()
        refreshOverlapAGate.release()
        try await overlapTaskA.value
        XCTAssertTrue(authStore.passkeys.isEmpty)
        XCTAssertTrue(authStore.isBusy)
        refreshOverlapBGate.release()
        try await overlapTaskB.value
        XCTAssertEqual(authStore.passkeys.map(\.credentialId), ["cred-fresh-b"])
        XCTAssertFalse(authStore.isBusy)

        modeLock.withLock { mode = .refreshLogout }
        let logoutRefreshTask = Task { @MainActor in
            try await authStore.refreshPasskeys()
        }
        await refreshLogoutGate.waitUntilEntered()
        try await authStore.logout()
        XCTAssertEqual(authStore.statusMessage, "Signed out.")
        XCTAssertTrue(authStore.passkeys.isEmpty)
        refreshLogoutGate.release()
        try await logoutRefreshTask.value
        XCTAssertTrue(authStore.passkeys.isEmpty)
        XCTAssertEqual(authStore.statusMessage, "Signed out.")
        XCTAssertNil(authStore.errorMessage)

        modeLock.withLock { mode = .revokeOnSessionChange }
        try authStore.configureManualPAT(endpoint: "https://b.example.com", token: "tok_session_1")
        let revokeTask = Task { @MainActor in
            do {
                _ = try await authStore.revokePasskey(id: "cred-keep")
                XCTFail("Expected 401 from stale revokePasskey")
            } catch let error as AuthFlowError {
                guard case .httpError(let status, _) = error else {
                    XCTFail("Expected httpError, got \(error)")
                    return
                }
                XCTAssertEqual(status, 401)
            } catch {
                XCTFail("Unexpected error \(error)")
            }
        }
        await revokeGate.waitUntilEntered()
        try authStore.configureManualPAT(endpoint: "https://b.example.com", token: "tok_session_2")
        revokeGate.release()
        await revokeTask.value
        XCTAssertEqual(authStore.statusMessage, "Sync endpoint and PAT configured.")
        XCTAssertNil(authStore.errorMessage)

        modeLock.withLock { mode = .passwordOnLogout }
        let passwordTask = Task { @MainActor in
            try await authStore.changePassword(
                currentPassword: "old-password-1",
                newPassword: "new-password-2"
            )
        }
        await passwordGate.waitUntilEntered()
        try await authStore.logout()
        passwordGate.release()
        _ = try await passwordTask.value
        XCTAssertNil(authStore.lastPasswordRotation)
        XCTAssertEqual(authStore.statusMessage, "Signed out.")
        XCTAssertNil(authStore.errorMessage)
    }
}

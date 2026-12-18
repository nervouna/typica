import Foundation
import SwiftUI
import XCTest
@testable import TypicaAuth
@testable import TypicaCore
@testable import TypicaUI

private final class MockRecoveryBiometrics: TypicaBiometricEvaluating, @unchecked Sendable {
    var available: Bool
    var result: Bool

    init(available: Bool = true, result: Bool = true) {
        self.available = available
        self.result = result
    }

    func canEvaluateBiometrics() -> Bool {
        available
    }

    func evaluateBiometrics(reason: String) async throws -> Bool {
        result
    }
}

private final class MockRecoveryPasskeys: PasskeyAuthorizing, @unchecked Sendable {
    func registerPasskey(challenge: PasskeyRegistrationChallenge) async throws -> PasskeyRegistrationCredential {
        throw AuthFlowError.passkeyCancelled
    }

    func signInWithPasskey(challenge: PasskeyAssertionChallenge) async throws -> PasskeyAssertionCredential {
        throw AuthFlowError.passkeyCancelled
    }
}

private final class MockRecoveryTransport: AuthHTTPTransport, @unchecked Sendable {
    struct RecordedRequest: Sendable {
        let method: String
        let path: String
        let body: Data?
    }

    private let lock = NSLock()
    private var handler: @Sendable (URLRequest) throws -> (HTTPURLResponse, Data)
    private var recorded: [RecordedRequest] = []

    init(handler: @escaping @Sendable (URLRequest) throws -> (HTTPURLResponse, Data)) {
        self.handler = handler
    }

    func setHandler(_ handler: @escaping @Sendable (URLRequest) throws -> (HTTPURLResponse, Data)) {
        lock.withLock {
            self.handler = handler
        }
    }

    func requests() -> [RecordedRequest] {
        lock.withLock { recorded }
    }

    func send(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        let currentHandler: @Sendable (URLRequest) throws -> (HTTPURLResponse, Data) = lock.withLock {
            recorded.append(
                RecordedRequest(
                    method: request.httpMethod ?? "GET",
                    path: request.url?.path ?? "",
                    body: request.httpBody
                )
            )
            return handler
        }
        let (response, data) = try currentHandler(request)
        return (data, response)
    }
}

private final class RevisionExecutorGate: @unchecked Sendable {
    private let lock = NSLock()
    private var continuationA: CheckedContinuation<[WorkspaceItemRevision], Error>?
    private var shouldFailNext = false

    func setFailNext(_ fail: Bool) {
        lock.withLock {
            shouldFailNext = fail
        }
    }

    func popFailNext() -> Bool {
        lock.withLock {
            shouldFailNext
        }
    }

    func storeContinuationA(_ cont: CheckedContinuation<[WorkspaceItemRevision], Error>) {
        lock.withLock {
            continuationA = cont
        }
    }

    func hasContinuationA() -> Bool {
        lock.withLock {
            continuationA != nil
        }
    }

    func resumeContinuationA(returning revisions: [WorkspaceItemRevision]) {
        let cont = lock.withLock {
            let current = continuationA
            continuationA = nil
            return current
        }
        cont?.resume(returning: revisions)
    }
}

final class RevisionHistoryAndVaultRecoveryTests: XCTestCase {
    private var tempRoot: URL!
    private var dbURL: URL!
    private var blobsURL: URL!

    override func setUpWithError() throws {
        tempRoot = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-rev-recovery-\(UUID().uuidString)", isDirectory: true)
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
    func testBridgeAndStoreListAndRestoreRevisionsWithDirtyDraftReconciliation() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()
        let layout = WorkspaceLayoutState(initialWidth: 1200)
        layout.bind(to: store)
        let dispatcher = WorkspaceCommandDispatcher(store: store, layout: layout)

        let created = try store.createItem(
            title: "Spec V1",
            content: "Original body v1",
            kind: .markdown
        )
        _ = try store.updateSelectedItem(
            title: "Spec V2",
            content: "Updated body v2",
            baseRevision: created.item.revision
        )
        XCTAssertTrue(dispatcher.selectItem(created.item.id))

        await store.refreshSelectedItemRevisions()
        XCTAssertEqual(store.selectedItemRevisions.map(\.revision), [2, 1])
        XCTAssertFalse(store.isLoadingItemRevisions)
        XCTAssertNil(store.itemRevisionsError)

        layout.editorTitleDraft = "Unsaved Dirty V3"
        layout.editorContentDraft = "Pending draft preserved before restore"
        XCTAssertTrue(layout.isEditorDraftDirty)

        let restored = try store.restoreItemRevision(itemId: created.item.id, revision: 1)
        XCTAssertEqual(restored.item.revision, 4)
        XCTAssertEqual(restored.item.title, "Spec V1")
        XCTAssertEqual(restored.item.contentInline, "Original body v1")

        XCTAssertEqual(store.selectedItemDetail?.item.revision, 4)
        XCTAssertEqual(store.selectedItemRevisions.map(\.revision), [4, 3, 2, 1])
        XCTAssertEqual(store.selectedItemRevisions.first(where: { $0.revision == 3 })?.title, "Unsaved Dirty V3")
        XCTAssertEqual(layout.editorTitleDraft, "Spec V1")
        XCTAssertEqual(layout.editorContentDraft, "Original body v1")
        XCTAssertEqual(layout.editorDraftBaseRevision, 4)
        XCTAssertFalse(layout.isEditorDraftDirty)
        XCTAssertEqual(store.items.first(where: { $0.id == created.item.id })?.title, "Spec V1")
        XCTAssertGreaterThan(store.syncStatus.outboxPending, 0)
    }

    @MainActor
    func testRestoreItemRevisionPreservesDirtyDraftOnBaseRevisionConflict() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()
        let layout = WorkspaceLayoutState(initialWidth: 1200)
        layout.bind(to: store)
        let dispatcher = WorkspaceCommandDispatcher(store: store, layout: layout)

        let created = try store.createItem(title: "Alpha V1", content: "Body 1")
        XCTAssertTrue(dispatcher.selectItem(created.item.id))
        XCTAssertEqual(layout.editorDraftBaseRevision, 1)

        layout.editorTitleDraft = "Local Unsaved Edit"
        layout.editorContentDraft = "Must not be lost"
        XCTAssertTrue(layout.isEditorDraftDirty)

        _ = try bridge.patchItem(
            id: created.item.id,
            patch: WorkspaceItemPatch(
                title: "Remote V2",
                contentInline: "Synced V2",
                baseRevision: 1
            )
        )
        await store.refreshFromStorage()

        XCTAssertThrowsError(try store.restoreItemRevision(itemId: created.item.id, revision: 1)) { error in
            guard case WorkspaceError.conflict = error else {
                return XCTFail("Expected WorkspaceError.conflict, got \(error)")
            }
        }
        XCTAssertNotNil(store.lastError)
        XCTAssertEqual(layout.editorTitleDraft, "Local Unsaved Edit")
        XCTAssertEqual(layout.editorContentDraft, "Must not be lost")
        XCTAssertEqual(layout.editorDraftBaseRevision, 1)
        XCTAssertTrue(layout.isEditorDraftDirty)
        XCTAssertEqual(try bridge.getItem(id: created.item.id)?.item.revision, 2)
    }

    @MainActor
    func testSelectedItemRevisionsStaleSelectionCancellationAndErrorHandling() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let itemA = try bridge.createItem(WorkspaceItemCreate(title: "Item A", contentInline: "Body A"))
        let itemB = try bridge.createItem(WorkspaceItemCreate(title: "Item B", contentInline: "Body B"))

        let gate = RevisionExecutorGate()

        let store = TypicaWorkspaceStore(
            bridge: bridge,
            itemRevisionsExecutor: { itemId in
                if gate.popFailNext() {
                    throw WorkspaceError.storage("Simulated revision load failure")
                }
                if itemId == itemA.item.id {
                    return try await withCheckedThrowingContinuation { cont in
                        gate.storeContinuationA(cont)
                    }
                }
                return try bridge.listItemRevisions(itemId: itemId)
            }
        )
        try store.bootstrapColdStart()

        store.selectItem(itemA.item.id)
        for _ in 0..<20 {
            if gate.hasContinuationA() {
                break
            }
            await Task.yield()
        }
        XCTAssertTrue(store.isLoadingItemRevisions)

        store.selectItem(itemB.item.id)
        for _ in 0..<40 {
            if !store.isLoadingItemRevisions && store.selectedItemRevisions.first?.itemId == itemB.item.id {
                break
            }
            await Task.yield()
        }
        XCTAssertEqual(store.selectedItemRevisions.map(\.itemId), [itemB.item.id])

        let staleA = [
            WorkspaceItemRevision(
                itemId: itemA.item.id,
                revision: 99,
                actor: "stale",
                title: "Stale A",
                contentInline: "Stale",
                createdAt: 1000
            )
        ]
        gate.resumeContinuationA(returning: staleA)
        await Task.yield()
        await Task.yield()

        XCTAssertEqual(store.selectedItemDetail?.item.id, itemB.item.id)
        XCTAssertEqual(store.selectedItemRevisions.map(\.itemId), [itemB.item.id])
        XCTAssertFalse(store.isLoadingItemRevisions)

        gate.setFailNext(true)
        await store.refreshSelectedItemRevisions()
        XCTAssertEqual(store.itemRevisionsError, "Simulated revision load failure")
        XCTAssertFalse(store.isLoadingItemRevisions)

        gate.setFailNext(false)
        try store.setLocalPin("1357")
        try store.lockApp()
        XCTAssertTrue(store.selectedItemRevisions.isEmpty)
        XCTAssertNil(store.itemRevisionsError)
        XCTAssertFalse(store.isLoadingItemRevisions)
    }

    @MainActor
    func testRestoreItemRevisionRejectsLockedVaultAndLockedAppWithTypedErrors() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        _ = try store.setupVault(passphrase: "vault-pass-1234")
        let vaultFolder = try store.createFolder(name: "Vault", isVault: true)
        let secret = try store.createItem(
            title: "Vault Secret V1",
            content: "Secret v1 body",
            folderId: vaultFolder.id,
            encrypt: true
        )
        _ = try store.updateSelectedItem(
            title: "Vault Secret V2",
            content: "Secret v2 body",
            baseRevision: secret.item.revision
        )
        await store.refreshSelectedItemRevisions()
        XCTAssertEqual(store.selectedItemRevisions.map(\.revision), [2, 1])

        store.lockVault()
        XCTAssertFalse(store.isVaultUnlocked)
        XCTAssertTrue(store.selectedItemRevisions.isEmpty)

        XCTAssertThrowsError(try store.restoreItemRevision(itemId: secret.item.id, revision: 1)) { error in
            guard case WorkspaceError.vaultLocked = error else {
                return XCTFail("Expected WorkspaceError.vaultLocked, got \(error)")
            }
        }

        XCTAssertTrue(try store.unlockVault(passphrase: "vault-pass-1234"))
        let restored = try store.restoreItemRevision(itemId: secret.item.id, revision: 1)
        XCTAssertEqual(restored.item.revision, 3)
        XCTAssertEqual(restored.item.title, "Vault Secret V1")
        XCTAssertEqual(restored.item.contentInline, "Secret v1 body")

        try store.setLocalPin("2468")
        try store.lockApp()
        XCTAssertThrowsError(try store.restoreItemRevision(itemId: secret.item.id, revision: 2)) { error in
            guard case WorkspaceError.auth = error else {
                return XCTFail("Expected WorkspaceError.auth, got \(error)")
            }
        }
    }

    @MainActor
    func testUnlockVaultWithRecoveryKeyBridgeAndStoreRefreshesDecryptedItemsAndSearch() throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let setup = try store.setupVault(passphrase: "vault-pass-initial")
        let vaultFolder = try store.createFolder(name: "Vault", isVault: true)
        let secret = try store.createItem(
            title: "Vault Recovery Note",
            content: "obsidian recovery token",
            folderId: vaultFolder.id,
            encrypt: true
        )

        store.lockVault()
        XCTAssertFalse(store.isVaultUnlocked)
        XCTAssertFalse(store.vaultUnlocked)
        XCTAssertEqual(store.selectedItemDetail?.item.decryptionLocked, true)

        XCTAssertThrowsError(try store.unlockVaultWithRecoveryKey(recoveryInput: "   ")) { error in
            guard case WorkspaceError.invalidInput = error else {
                return XCTFail("Expected invalidInput for empty recovery key, got \(error)")
            }
        }

        let otherBridge = try TypicaWorkspaceBridge(
            inMemoryBlobsDirectoryURL: tempRoot.appendingPathComponent("other-blobs", isDirectory: true)
        )
        let otherSetup = try otherBridge.setupVault(passphrase: "other-passphrase")
        XCTAssertFalse(try store.unlockVaultWithRecoveryKey(recoveryInput: otherSetup.recoveryKeyMnemonic))
        XCTAssertFalse(store.isVaultUnlocked)

        XCTAssertTrue(try store.unlockVaultWithRecoveryKey(recoveryInput: setup.recoveryKeyMnemonic))
        XCTAssertTrue(store.isVaultUnlocked)
        XCTAssertTrue(store.vaultUnlocked)
        XCTAssertEqual(store.selectedItemDetail?.item.decryptionLocked, false)
        XCTAssertEqual(store.selectedItemDetail?.item.contentInline, "obsidian recovery token")

        store.performSearch("obsidian")
        XCTAssertTrue(store.searchHits.contains(where: { $0.itemId == secret.item.id && $0.fromVault }))

        store.lockVault()
        XCTAssertFalse(store.isVaultUnlocked)
        XCTAssertTrue(try store.unlockVaultWithRecoveryKey(recoveryInput: setup.recoveryKeyBase32))
        XCTAssertTrue(store.isVaultUnlocked)
        XCTAssertEqual(store.selectedItemDetail?.item.contentInline, "obsidian recovery token")
    }

    @MainActor
    func testRecoverVaultWithRecoveryKeyRotatesPassphraseSyncsOverwriteTrueAndRespectsKeychainSetting() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "tok_rotate_1")
        defer { server.stop() }

        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let keychain = InMemoryKeychainStore()
        try keychain.saveString("tok_rotate_1", account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)
        let suite = "typica-vault-rotate-test-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            biometrics: MockRecoveryBiometrics(available: true, result: true),
            passkeyAuthorizer: MockRecoveryPasskeys(),
            transport: URLSessionAuthTransport(),
            settingsDefaults: defaults
        )
        authStore.endpointURL = server.baseURL
        authStore.loadPersistedSessionIfUnlocked()

        let initialSetup = try await authStore.setupPrivacyVault(passphrase: "initial-pass-123", syncToServer: true)
        authStore.acknowledgeRecoveryKeySaved()

        let vaultFolder = try store.createFolder(name: "Vault", isVault: true)
        let secret = try store.createItem(
            title: "Secret V1",
            content: "Body V1",
            folderId: vaultFolder.id,
            encrypt: true
        )
        await store.triggerSync()
        XCTAssertEqual(store.syncStatus.outboxPending, 0)

        _ = try store.updateSelectedItem(
            title: "Secret V2",
            content: "Body V2",
            baseRevision: secret.item.revision
        )
        await store.triggerSync()
        XCTAssertEqual(store.syncStatus.outboxPending, 0)
        XCTAssertEqual(server.itemRevisions(itemId: secret.item.id).count, 2)

        authStore.lockVault()
        XCTAssertFalse(store.vaultUnlocked)

        do {
            _ = try await authStore.recoverVaultWithRecoveryKey(
                recoveryInput: initialSetup.recoveryKeyBase32,
                newPassphrase: "short"
            )
            XCTFail("Expected invalidInput for short passphrase")
        } catch let error as AuthFlowError {
            guard case .invalidInput = error else {
                return XCTFail("Expected invalidInput, got \(error)")
            }
        }

        let otherBridge = try TypicaWorkspaceBridge(
            inMemoryBlobsDirectoryURL: tempRoot.appendingPathComponent("wrong-rk-blobs", isDirectory: true)
        )
        let otherSetup = try otherBridge.setupVault(passphrase: "other-vault-pass")
        do {
            _ = try await authStore.recoverVaultWithRecoveryKey(
                recoveryInput: otherSetup.recoveryKeyMnemonic,
                newPassphrase: "rotated-strong-pass-456"
            )
            XCTFail("Expected error for wrong recovery key")
        } catch {
            XCTAssertNotNil(authStore.errorMessage)
        }
        XCTAssertFalse(store.vaultUnlocked)

        let reqStartIndex = server.recordedRequests().count
        let rotated = try await authStore.recoverVaultWithRecoveryKey(
            recoveryInput: initialSetup.recoveryKeyBase32,
            newPassphrase: "rotated-strong-pass-456"
        )
        XCTAssertNotEqual(rotated.recoveryKeyBase32, initialSetup.recoveryKeyBase32)
        XCTAssertEqual(rotated.recoveryKeyMnemonic.split(whereSeparator: { $0.isWhitespace }).count, 24)
        XCTAssertEqual(rotated.rekeyedItems, 1)
        XCTAssertEqual(rotated.rekeyedRevisionsCount, 2)
        XCTAssertTrue(rotated.syncedRemote)
        XCTAssertEqual(rotated.pushedAcked, 1)
        XCTAssertEqual(rotated.pendingOutbox, 0)
        XCTAssertFalse(rotated.incompleteRemoteRotation)
        XCTAssertNil(rotated.pushError)
        XCTAssertEqual(authStore.pendingRecoverySetup, rotated.vaultSetup)
        XCTAssertTrue(store.vaultUnlocked)
        XCTAssertEqual(store.syncStatus.outboxPending, 0)
        XCTAssertFalse(authStore.vaultServerSyncPending)
        XCTAssertFalse(authStore.hasIncompleteRemoteRotationOutbox)
        XCTAssertNil(authStore.errorMessage)
        XCTAssertNil(try keychain.readString(account: TypicaKeychainAccounts.vaultPassphrase))

        let rotationRequests = Array(server.recordedRequests().dropFirst(reqStartIndex))
        XCTAssertTrue(rotationRequests.contains(where: { $0.method == "GET" && $0.path == "/v1/auth/vault/params" }))
        XCTAssertTrue(rotationRequests.contains(where: { $0.method == "GET" && $0.path == "/v1/sync/delta" }))
        XCTAssertTrue(rotationRequests.contains(where: { $0.method == "GET" && $0.path == "/v1/items/\(secret.item.id)/revisions" }))
        XCTAssertTrue(rotationRequests.contains(where: { $0.method == "PUT" && $0.path == "/v1/auth/vault/setup" }))
        XCTAssertTrue(rotationRequests.contains(where: { $0.method == "POST" && $0.path == "/v1/sync/push" }))

        let setupBody = try XCTUnwrap(server.lastVaultSetupBody())
        XCTAssertEqual(setupBody["overwrite"] as? Bool, true)
        XCTAssertEqual(setupBody["vault_kdf_salt"] as? String, rotated.vaultKdfSalt)
        XCTAssertEqual(setupBody["vault_key_check"] as? String, rotated.vaultKeyCheck)
        let rekeyedRevs = try XCTUnwrap(setupBody["rekeyed_revisions"] as? [[String: Any]])
        XCTAssertEqual(rekeyedRevs.count, 2)
        XCTAssertTrue(rekeyedRevs.allSatisfy { ($0["item_id"] as? String) == secret.item.id })
        XCTAssertEqual(server.currentVaultParams()?["vault_kdf_salt"] as? String, rotated.vaultKdfSalt)

        authStore.acknowledgeRecoveryKeySaved()
        XCTAssertNil(authStore.pendingRecoverySetup)

        authStore.lockVault()
        XCTAssertFalse(try authStore.unlockVault(passphrase: "initial-pass-123"))
        XCTAssertFalse(try authStore.unlockVaultWithRecoveryKey(recoveryInput: initialSetup.recoveryKeyMnemonic))
        XCTAssertTrue(try authStore.unlockVault(passphrase: "rotated-strong-pass-456"))

        let restored = try store.restoreItemRevision(itemId: secret.item.id, revision: 1)
        XCTAssertEqual(restored.item.title, "Secret V1")
        XCTAssertEqual(restored.item.contentInline, "Body V1")
        await store.triggerSync()
        XCTAssertEqual(store.syncStatus.outboxPending, 0)

        try authStore.enableBiometricVaultUnlock(passphrase: "rotated-strong-pass-456")
        XCTAssertTrue(authStore.biometricVaultUnlockEnabled)

        let rotatedTwice = try await authStore.recoverVaultWithRecoveryKey(
            recoveryInput: rotated.recoveryKeyMnemonic,
            newPassphrase: "third-strong-pass-789"
        )
        XCTAssertFalse(rotatedTwice.incompleteRemoteRotation)
        XCTAssertEqual(
            try keychain.readString(account: TypicaKeychainAccounts.vaultPassphrase),
            "third-strong-pass-789"
        )
        authStore.lockVault()
        let unlockedWithBio = try await authStore.unlockVaultWithBiometrics()
        XCTAssertTrue(unlockedWithBio)
        authStore.acknowledgeRecoveryKeySaved()

        let authView = TypicaAuthView(workspaceStore: store, authStore: authStore)
        _ = authView.body
        let layout = WorkspaceLayoutState(initialWidth: 1200)
        layout.isInspectorPresented = true
        let workspaceView = TypicaWorkspaceView(store: store, layout: layout, authStore: authStore)
        _ = workspaceView.body
    }

    @MainActor
    func testRecoverVaultWithRemoteSyncIncompletePushPreservesRecoveryKeyAndFinishesOnSyncNow() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "tok_incomplete_1")
        defer { server.stop() }

        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let keychain = InMemoryKeychainStore()
        try keychain.saveString("tok_incomplete_1", account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)
        let suite = "typica-vault-incomplete-test-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            biometrics: MockRecoveryBiometrics(available: true, result: true),
            passkeyAuthorizer: MockRecoveryPasskeys(),
            transport: URLSessionAuthTransport(),
            settingsDefaults: defaults
        )
        authStore.endpointURL = server.baseURL
        authStore.loadPersistedSessionIfUnlocked()

        let initialSetup = try await authStore.setupPrivacyVault(passphrase: "incomplete-pass-1", syncToServer: true)
        authStore.acknowledgeRecoveryKeySaved()
        try authStore.enableBiometricVaultUnlock(passphrase: "incomplete-pass-1")

        let secret = try store.createItem(
            title: "Incomplete Secret",
            content: "Secret body",
            encrypt: true
        )
        await store.triggerSync()
        XCTAssertEqual(store.syncStatus.outboxPending, 0)

        let preWrapped = (server.itemRecord(id: secret.item.id)?["encryption_meta"] as? [String: Any])?["wrapped_dek"] as? String
        XCTAssertNotNil(preWrapped)

        server.enqueuePushResponse(status: 503, body: ["error": "Service Unavailable"])
        authStore.lockVault()

        let result = try await authStore.recoverVaultWithRecoveryKey(
            recoveryInput: initialSetup.recoveryKeyBase32,
            newPassphrase: "incomplete-pass-2"
        )
        XCTAssertTrue(result.incompleteRemoteRotation)
        XCTAssertFalse(result.syncedRemote)
        XCTAssertEqual(result.pendingOutbox, 1)
        XCTAssertEqual(result.rekeyedItems, 1)
        XCTAssertNotNil(result.pushError)
        XCTAssertNotEqual(result.recoveryKeyBase32, initialSetup.recoveryKeyBase32)
        XCTAssertNotEqual(result.recoveryKeyMnemonic, initialSetup.recoveryKeyMnemonic)
        XCTAssertEqual(result.recoveryKeyMnemonic.split(whereSeparator: { $0.isWhitespace }).count, 24)

        XCTAssertEqual(authStore.pendingRecoverySetup, result.vaultSetup)
        XCTAssertTrue(authStore.hasIncompleteRemoteRotationOutbox)
        XCTAssertFalse(authStore.vaultServerSyncPending)
        XCTAssertNotNil(authStore.errorMessage)
        XCTAssertNotNil(authStore.statusMessage)
        XCTAssertEqual(
            try keychain.readString(account: TypicaKeychainAccounts.vaultPassphrase),
            "incomplete-pass-2"
        )
        XCTAssertTrue(store.isVaultUnlocked)
        XCTAssertEqual(store.syncStatus.outboxPending, 1)
        XCTAssertEqual(server.currentVaultParams()?["vault_kdf_salt"] as? String, result.vaultKdfSalt)

        let authView = TypicaAuthView(workspaceStore: store, authStore: authStore)
        _ = authView.body

        authStore.acknowledgeRecoveryKeySaved()
        XCTAssertNil(authStore.pendingRecoverySetup)
        XCTAssertTrue(authStore.hasIncompleteRemoteRotationOutbox)

        try await Task.sleep(nanoseconds: 650_000_000)
        await authStore.syncIncompleteVaultRotationOutbox()

        XCTAssertEqual(store.syncStatus.outboxPending, 0)
        XCTAssertNil(store.syncStatus.lastError)
        XCTAssertFalse(authStore.hasIncompleteRemoteRotationOutbox)
        XCTAssertNil(authStore.errorMessage)
        let postWrapped = (server.itemRecord(id: secret.item.id)?["encryption_meta"] as? [String: Any])?["wrapped_dek"] as? String
        XCTAssertNotNil(postWrapped)
        XCTAssertNotEqual(postWrapped, preWrapped)
    }

    @MainActor
    func testRecoverVaultWithRemoteSyncRejectsMismatchAndDirtyPreRotationConflict() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "tok_conflict_1")
        defer { server.stop() }

        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let keychain = InMemoryKeychainStore()
        try keychain.saveString("tok_conflict_1", account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)
        let suite = "typica-vault-conflict-test-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            biometrics: MockRecoveryBiometrics(),
            passkeyAuthorizer: MockRecoveryPasskeys(),
            transport: URLSessionAuthTransport(),
            settingsDefaults: defaults
        )
        authStore.endpointURL = server.baseURL
        authStore.loadPersistedSessionIfUnlocked()

        let initialSetup = try await authStore.setupPrivacyVault(passphrase: "conflict-pass-1", syncToServer: true)
        authStore.acknowledgeRecoveryKeySaved()

        let otherBridge = try TypicaWorkspaceBridge(
            inMemoryBlobsDirectoryURL: tempRoot.appendingPathComponent("other-server-blobs", isDirectory: true)
        )
        let otherSetup = try otherBridge.setupVault(passphrase: "other-server-pass")
        server.setVaultParams(
            configured: true,
            vaultKdfSalt: otherSetup.vaultKdfSalt,
            vaultKeyCheck: otherSetup.vaultKeyCheck
        )

        do {
            _ = try await authStore.recoverVaultWithRecoveryKey(
                recoveryInput: initialSetup.recoveryKeyMnemonic,
                newPassphrase: "conflict-pass-2"
            )
            XCTFail("Expected conflict error for remote vault params mismatch")
        } catch let error as WorkspaceError {
            guard case .conflict = error else {
                return XCTFail("Expected WorkspaceError.conflict, got \(error)")
            }
        }
        XCTAssertEqual(server.requestCount(method: "PUT", path: "/v1/auth/vault/setup"), 1)

        server.setVaultParams(
            configured: true,
            vaultKdfSalt: initialSetup.vaultKdfSalt,
            vaultKeyCheck: initialSetup.vaultKeyCheck
        )
        _ = server.seedItem(
            id: "dirty-item-1",
            title: "Server Version",
            contentInline: "server-body",
            revision: 5
        )
        _ = try store.bridge.createItem(
            WorkspaceItemCreate(
                id: "dirty-item-1",
                kind: .markdown,
                title: "Local Dirty Version",
                contentInline: "local-body"
            )
        )

        do {
            _ = try await authStore.recoverVaultWithRecoveryKey(
                recoveryInput: initialSetup.recoveryKeyMnemonic,
                newPassphrase: "conflict-pass-2"
            )
            XCTFail("Expected conflict error for dirty pre-rotation sync")
        } catch let error as WorkspaceError {
            guard case .conflict = error else {
                return XCTFail("Expected WorkspaceError.conflict, got \(error)")
            }
        }
        XCTAssertEqual(server.requestCount(method: "PUT", path: "/v1/auth/vault/setup"), 1)
        XCTAssertNil(authStore.pendingRecoverySetup)
        XCTAssertTrue(try authStore.unlockVault(passphrase: "conflict-pass-1"))
    }

    @MainActor
    func testDispatcherRestoreAndUnselectedRestoreAndOfflineRotation() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()
        let layout = WorkspaceLayoutState(initialWidth: 1200)
        layout.bind(to: store)
        let dispatcher = WorkspaceCommandDispatcher(store: store, layout: layout)

        let itemA = try store.createItem(title: "Note A1", content: "Body A1")
        _ = try store.updateSelectedItem(title: "Note A2", content: "Body A2", baseRevision: itemA.item.revision)

        let itemB = try store.createItem(title: "Note B1", content: "Body B1")
        _ = try store.updateSelectedItem(title: "Note B2", content: "Body B2", baseRevision: itemB.item.revision)

        XCTAssertTrue(dispatcher.selectItem(itemB.item.id))
        layout.editorTitleDraft = "Note B Dirty"
        layout.editorContentDraft = "Keep dirty B"
        XCTAssertTrue(layout.isEditorDraftDirty)

        let restoredA = try store.restoreItemRevision(itemId: itemA.item.id, revision: 1)
        XCTAssertEqual(restoredA.item.title, "Note A1")
        XCTAssertEqual(store.selectedItemId, itemB.item.id)
        XCTAssertEqual(layout.editorTitleDraft, "Note B Dirty")
        XCTAssertEqual(layout.editorContentDraft, "Keep dirty B")
        XCTAssertTrue(layout.isEditorDraftDirty)

        let restoredB = dispatcher.restoreItemRevision(itemId: itemB.item.id, revision: 1)
        XCTAssertEqual(restoredB?.item.title, "Note B1")
        XCTAssertEqual(restoredB?.item.revision, 4)
        XCTAssertFalse(layout.isEditorDraftDirty)
        XCTAssertEqual(layout.editorTitleDraft, "Note B1")

        let keychain = InMemoryKeychainStore()
        let transport = MockRecoveryTransport { request in
            (HTTPURLResponse(url: request.url!, statusCode: 500, httpVersion: nil, headerFields: nil)!, Data("{}".utf8))
        }
        let suite = "typica-offline-rotate-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            biometrics: MockRecoveryBiometrics(),
            passkeyAuthorizer: MockRecoveryPasskeys(),
            transport: transport,
            settingsDefaults: defaults
        )
        let setup = try await authStore.setupPrivacyVault(passphrase: "offline-pass-1", syncToServer: false)
        authStore.acknowledgeRecoveryKeySaved()
        authStore.lockVault()

        let rotated = try await authStore.recoverVaultWithRecoveryKey(
            recoveryInput: setup.recoveryKeyMnemonic,
            newPassphrase: "offline-pass-2"
        )
        XCTAssertNotEqual(rotated.recoveryKeyBase32, setup.recoveryKeyBase32)
        XCTAssertFalse(rotated.syncedRemote)
        XCTAssertFalse(rotated.incompleteRemoteRotation)
        XCTAssertEqual(authStore.pendingRecoverySetup, rotated.vaultSetup)
        XCTAssertFalse(authStore.hasIncompleteRemoteRotationOutbox)
        XCTAssertTrue(transport.requests().isEmpty)
        XCTAssertFalse(authStore.vaultServerSyncPending)
        XCTAssertTrue(store.isVaultUnlocked)
    }

    @MainActor
    func testRecoverVaultWithRemoteSyncPreservesConcurrentLockVaultAndLockApp() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "tok_concurrent_lock_1")
        defer { server.stop() }

        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()
        try store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "tok_concurrent_lock_1",
                deviceId: "apple-concurrent-test"
            )
        )

        let setup = try store.setupVault(passphrase: "initial-concurrent-pass-1")
        server.setVaultParams(
            configured: true,
            vaultKdfSalt: setup.vaultKdfSalt,
            vaultKeyCheck: setup.vaultKeyCheck
        )

        let vaultFolder = try store.createFolder(name: "Vault", isVault: true)
        let secret = try store.createItem(
            title: "Concurrent Vault Note",
            content: "Top secret concurrent body",
            folderId: vaultFolder.id,
            encrypt: true
        )
        store.selectItem(secret.item.id)
        XCTAssertEqual(store.selectedItemDetail?.item.contentInline, "Top secret concurrent body")
        await store.triggerSync()
        XCTAssertEqual(store.syncStatus.outboxPending, 0)

        server.setRequestGate(method: "PUT", path: "/v1/auth/vault/setup")
        let rotationTask = Task { @MainActor in
            try await store.recoverVaultWithRemoteSync(
                recoveryInput: setup.recoveryKeyMnemonic,
                newPassphrase: "rotated-concurrent-pass-2"
            )
        }

        try await server.waitForRequestGate()
        store.lockVault()
        XCTAssertFalse(store.vaultUnlocked)
        XCTAssertFalse(bridge.isVaultUnlocked())
        server.releaseRequestGate()

        let rotationResult = try await rotationTask.value
        XCTAssertTrue(rotationResult.syncedRemote)
        XCTAssertFalse(rotationResult.incompleteRemoteRotation)
        XCTAssertFalse(store.vaultUnlocked)
        XCTAssertFalse(store.isVaultUnlocked)
        XCTAssertFalse(bridge.isVaultUnlocked())
        XCTAssertEqual(store.selectedItemDetail?.item.id, secret.item.id)
        XCTAssertEqual(store.selectedItemDetail?.item.decryptionLocked, true)
        XCTAssertNil(store.selectedItemDetail?.item.contentInline)
        XCTAssertEqual(store.items.first(where: { $0.id == secret.item.id })?.decryptionLocked, true)

        XCTAssertFalse(try store.unlockVault(passphrase: "initial-concurrent-pass-1"))
        XCTAssertTrue(try store.unlockVault(passphrase: "rotated-concurrent-pass-2"))
        XCTAssertTrue(store.vaultUnlocked)
        XCTAssertEqual(store.selectedItemDetail?.item.contentInline, "Top secret concurrent body")

        try store.setLocalPin("246810")
        server.setRequestGate(method: "PUT", path: "/v1/auth/vault/setup")
        let secondRotationTask = Task { @MainActor in
            try await store.recoverVaultWithRemoteSync(
                recoveryInput: rotationResult.recoveryKeyBase32,
                newPassphrase: "rotated-concurrent-pass-3"
            )
        }

        try await server.waitForRequestGate()
        try store.lockApp()
        XCTAssertTrue(store.isAppLocked)
        server.releaseRequestGate()

        let secondResult = try await secondRotationTask.value
        XCTAssertTrue(secondResult.syncedRemote)
        XCTAssertTrue(store.isAppLocked)
        XCTAssertFalse(store.vaultUnlocked)
        XCTAssertFalse(bridge.isVaultUnlocked())

        XCTAssertTrue(try store.unlockAppWithPin("246810"))
        XCTAssertFalse(store.isAppLocked)
        XCTAssertFalse(store.vaultUnlocked)
        XCTAssertFalse(bridge.isVaultUnlocked())
        XCTAssertEqual(store.selectedItemDetail?.item.decryptionLocked, true)
        XCTAssertTrue(try store.unlockVault(passphrase: "rotated-concurrent-pass-3"))
        XCTAssertEqual(store.selectedItemDetail?.item.contentInline, "Top secret concurrent body")
    }
}

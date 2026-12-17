import Foundation
import SwiftUI
import XCTest
@testable import TypicaAuth
@testable import TypicaCore
@testable import TypicaShareExtension
@testable import TypicaUI

private final class LockedBox<Value>: @unchecked Sendable {
    private let lock = NSLock()
    private var storage: Value

    init(_ initial: Value) {
        self.storage = initial
    }

    func withValue<T>(_ body: (inout Value) -> T) -> T {
        lock.lock()
        defer { lock.unlock() }
        return body(&storage)
    }

    func get() -> Value {
        lock.lock()
        defer { lock.unlock() }
        return storage
    }

    func set(_ value: Value) {
        lock.lock()
        defer { lock.unlock() }
        storage = value
    }
}

private actor AsyncTestGate {
    private var arrived = false
    private var arrivalWaiters: [CheckedContinuation<Void, Never>] = []
    private var released = false
    private var releaseWaiters: [CheckedContinuation<Void, Never>] = []

    func signalArrivalAndWaitForRelease() async {
        arrived = true
        for waiter in arrivalWaiters {
            waiter.resume()
        }
        arrivalWaiters.removeAll()
        if released {
            return
        }
        await withCheckedContinuation { continuation in
            releaseWaiters.append(continuation)
        }
    }

    func waitForArrival() async {
        if arrived {
            return
        }
        await withCheckedContinuation { continuation in
            arrivalWaiters.append(continuation)
        }
    }

    func release() {
        released = true
        for waiter in releaseWaiters {
            waiter.resume()
        }
        releaseWaiters.removeAll()
    }
}

private final class NoopShareBlobUploadTransport: ShareBlobUploadTransport, @unchecked Sendable {
    func send(_ request: URLRequest, body: Data?) async throws -> (Data, HTTPURLResponse) {
        (
            Data(),
            HTTPURLResponse(url: request.url!, statusCode: 200, httpVersion: nil, headerFields: nil)!
        )
    }
}

private final class MockShareHTTPTransport: AuthHTTPTransport, @unchecked Sendable {
    struct RecordedRequest: Sendable {
        let method: String
        let url: URL
        let authorization: String?
        let contentType: String?
        let body: Data?
    }

    private let lock = NSLock()
    private var handler: @Sendable (URLRequest) async throws -> (HTTPURLResponse, Data)
    private var recorded: [RecordedRequest] = []

    init(handler: @escaping @Sendable (URLRequest) async throws -> (HTTPURLResponse, Data)) {
        self.handler = handler
    }

    func setHandler(_ handler: @escaping @Sendable (URLRequest) async throws -> (HTTPURLResponse, Data)) {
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
        let snapshotHandler: @Sendable (URLRequest) async throws -> (HTTPURLResponse, Data) = lock.withLock {
            recorded.append(
                RecordedRequest(
                    method: request.httpMethod ?? "GET",
                    url: request.url!,
                    authorization: request.value(forHTTPHeaderField: "Authorization"),
                    contentType: request.value(forHTTPHeaderField: "Content-Type"),
                    body: request.httpBody
                )
            )
            return handler
        }
        let (response, data) = try await snapshotHandler(request)
        return (data, response)
    }
}

private final class MockSharePasteboard: SharePasteboardWriting, @unchecked Sendable {
    private let lock = NSLock()
    private var values: [String] = []

    func copyString(_ value: String) {
        lock.withLock {
            values.append(value)
        }
    }

    func copiedValues() -> [String] {
        lock.withLock {
            values
        }
    }
}

final class TypicaShareTests: XCTestCase {
    private var tempRoot: URL!
    private var dbURL: URL!
    private var blobsURL: URL!
    private let endpoint = URL(string: "https://notes.example.com")!
    private let token = "tok_share_owner_123"

    override func setUpWithError() throws {
        tempRoot = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-share-tests-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempRoot, withIntermediateDirectories: true)
        dbURL = tempRoot.appendingPathComponent("workspace.db", isDirectory: false)
        blobsURL = tempRoot.appendingPathComponent("blobs", isDirectory: true)
    }

    override func tearDownWithError() throws {
        if let tempRoot {
            try? FileManager.default.removeItem(at: tempRoot)
        }
    }

    func testCreateShareEncodesRequestDecodesRecordAndResolvesURL() async throws {
        let expectedToken = token
        let transport = MockShareHTTPTransport { request in
            let url = request.url!
            XCTAssertEqual(request.httpMethod, "POST")
            XCTAssertEqual(url.path, "/v1/shares")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer \(expectedToken)")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Content-Type"), "application/json")

            let body = try JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: Any]
            XCTAssertEqual(body?["item_id"] as? String, "01ITEMABC")
            XCTAssertEqual(body?["slug"] as? String, "custom-slug-1")
            XCTAssertEqual(body?["password"] as? String, "s3cr3t")
            XCTAssertEqual(body?["expires_in_seconds"] as? Int, 3600)
            XCTAssertEqual(body?["allow_download"] as? Bool, false)

            let responseJSON = """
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
            """
            return (
                HTTPURLResponse(url: url, statusCode: 201, httpVersion: nil, headerFields: nil)!,
                Data(responseJSON.utf8)
            )
        }

        let client = TypicaShareAPIClient(transport: transport)
        let request = CreatePublicShareRequest(
            itemId: "01ITEMABC",
            slug: "custom-slug-1",
            password: "s3cr3t",
            expiresInSeconds: 3600,
            allowDownload: false
        )
        let created = try await client.createShare(
            endpoint: endpoint,
            token: token,
            request: request,
            encryptionMode: .none
        )

        XCTAssertEqual(created.slug, "custom-slug-1")
        XCTAssertEqual(created.itemId, "01ITEMABC")
        XCTAssertTrue(created.hasPassword)
        XCTAssertEqual(created.expiresAt, 1735689600000)
        XCTAssertFalse(created.allowDownload)
        XCTAssertEqual(created.createdAt, 1735603200000)
        XCTAssertNil(created.revokedAt)
        XCTAssertEqual(created.shareUrl, "/s/custom-slug-1")
        XCTAssertEqual(
            created.resolvedURL(endpoint: endpoint).absoluteString,
            "https://notes.example.com/s/custom-slug-1"
        )
    }

    func testCreateShareOmitsEmptyOptionalFieldsAndValidatesInvalidSlugClientSide() async throws {
        let transport = MockShareHTTPTransport { request in
            let body = try JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: Any]
            XCTAssertEqual(body?["item_id"] as? String, "01ITEMDEFAULT")
            XCTAssertNil(body?["slug"])
            XCTAssertNil(body?["password"])
            XCTAssertNil(body?["expires_in_seconds"])
            XCTAssertNil(body?["expires_at"])
            XCTAssertEqual(body?["allow_download"] as? Bool, true)

            let responseJSON = """
            {
              "slug": "autoSlug99",
              "item_id": "01ITEMDEFAULT",
              "has_password": false,
              "expires_at": null,
              "allow_download": true,
              "created_at": 1735603200000,
              "revoked_at": null,
              "share_url": "/s/autoSlug99"
            }
            """
            return (
                HTTPURLResponse(url: request.url!, statusCode: 201, httpVersion: nil, headerFields: nil)!,
                Data(responseJSON.utf8)
            )
        }

        let client = TypicaShareAPIClient(transport: transport)
        let created = try await client.createShare(
            endpoint: endpoint,
            token: token,
            request: CreatePublicShareRequest(itemId: "01ITEMDEFAULT", slug: "   ", password: "")
        )
        XCTAssertEqual(created.slug, "autoSlug99")

        do {
            _ = try await client.createShare(
                endpoint: endpoint,
                token: token,
                request: CreatePublicShareRequest(itemId: "01ITEMDEFAULT", slug: "bad slug!")
            )
            XCTFail("Expected invalidInput error for malformed slug")
        } catch let error as ShareFlowError {
            guard case .invalidInput = error else {
                XCTFail("Unexpected error: \(error)")
                return
            }
        }
        XCTAssertEqual(transport.requests().count, 1)
    }

    func testListSharesPassesItemIdQueryAndDecodesActiveAndRevokedRecords() async throws {
        let transport = MockShareHTTPTransport { request in
            let url = request.url!
            XCTAssertEqual(request.httpMethod, "GET")
            XCTAssertEqual(url.path, "/v1/shares")
            let components = URLComponents(url: url, resolvingAgainstBaseURL: false)
            XCTAssertEqual(
                components?.queryItems?.first(where: { $0.name == "item_id" })?.value,
                "01ITEMXYZ"
            )

            let futureMs = Int64((Date().timeIntervalSince1970 + 86_400) * 1000)
            let pastMs = Int64((Date().timeIntervalSince1970 - 3_600) * 1000)
            let responseJSON = """
            {
              "shares": [
                {
                  "slug": "active-1",
                  "item_id": "01ITEMXYZ",
                  "has_password": false,
                  "expires_at": \(futureMs),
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
                  "expires_at": \(pastMs),
                  "allow_download": true,
                  "created_at": 1735603000000,
                  "revoked_at": null,
                  "share_url": "/s/expired-1"
                }
              ]
            }
            """
            return (
                HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                Data(responseJSON.utf8)
            )
        }

        let client = TypicaShareAPIClient(transport: transport)
        let shares = try await client.listShares(endpoint: endpoint, token: token, itemId: "01ITEMXYZ")

        XCTAssertEqual(shares.count, 3)
        XCTAssertTrue(shares[0].isActive())
        XCTAssertFalse(shares[1].isActive())
        XCTAssertTrue(shares[1].isRevoked)
        XCTAssertFalse(shares[2].isActive())
        XCTAssertTrue(shares[2].isExpired())
    }

    func testRevokeShareCallsDeleteWithEncodedSlugAndDecodesResponse() async throws {
        let expectedToken = token
        let transport = MockShareHTTPTransport { request in
            let url = request.url!
            XCTAssertEqual(request.httpMethod, "DELETE")
            XCTAssertEqual(url.path, "/v1/shares/slug_123")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer \(expectedToken)")

            let responseJSON = """
            {
              "ok": true,
              "slug": "slug_123",
              "revoked_at": 1735609999000
            }
            """
            return (
                HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!,
                Data(responseJSON.utf8)
            )
        }

        let client = TypicaShareAPIClient(transport: transport)
        let revoked = try await client.revokeShare(endpoint: endpoint, token: token, slug: "slug_123")
        XCTAssertTrue(revoked.ok)
        XCTAssertEqual(revoked.slug, "slug_123")
        XCTAssertEqual(revoked.revokedAt, 1735609999000)
    }

    func testCreateShareRejectsE2eeV1VaultItemClientSideBeforeCallingTransport() async throws {
        let transport = MockShareHTTPTransport { request in
            XCTFail("Transport should not be called for e2ee_v1 vault items")
            return (
                HTTPURLResponse(url: request.url!, statusCode: 500, httpVersion: nil, headerFields: nil)!,
                Data()
            )
        }

        let client = TypicaShareAPIClient(transport: transport)
        let vaultItem = WorkspaceItem(
            id: "01VAULTITEM",
            kind: .markdown,
            mimeType: "text/markdown",
            title: "Secret Note",
            contentInline: "Encrypted",
            encryptionMode: .e2eeV1
        )

        do {
            _ = try await client.createShare(
                endpoint: endpoint,
                token: token,
                item: vaultItem,
                allowDownload: true
            )
            XCTFail("Expected vaultItemNotShareable error")
        } catch let error as ShareFlowError {
            XCTAssertEqual(error, .vaultItemNotShareable)
            XCTAssertTrue(error.localizedDescription.contains("e2ee_v1"))
        }

        XCTAssertTrue(transport.requests().isEmpty)
    }

    func testShareAPIClientMapsOfflineURLErrorAndHTTPError() async throws {
        let offlineTransport = MockShareHTTPTransport { _ in
            throw URLError(.notConnectedToInternet)
        }
        let offlineClient = TypicaShareAPIClient(transport: offlineTransport)

        do {
            _ = try await offlineClient.listShares(endpoint: endpoint, token: token, itemId: "01ITEM")
            XCTFail("Expected offlineOrUnreachable error")
        } catch let error as ShareFlowError {
            guard case .offlineOrUnreachable = error else {
                XCTFail("Unexpected error: \(error)")
                return
            }
        }

        let conflictTransport = MockShareHTTPTransport { request in
            (
                HTTPURLResponse(url: request.url!, statusCode: 409, httpVersion: nil, headerFields: nil)!,
                Data("{\"error\":\"Share slug already exists\"}".utf8)
            )
        }
        let conflictClient = TypicaShareAPIClient(transport: conflictTransport)

        do {
            _ = try await conflictClient.createShare(
                endpoint: endpoint,
                token: token,
                request: CreatePublicShareRequest(itemId: "01ITEM", slug: "taken-slug")
            )
            XCTFail("Expected HTTP 409 error")
        } catch let error as ShareFlowError {
            XCTAssertEqual(error, .httpError(status: 409, message: "Share slug already exists"))
        }
    }

    @MainActor
    func testPublicShareSheetModelManageLifecycleUnauthenticatedOfflineAndVaultBlock() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let syncCallCount = LockedBox(0)
        let store = TypicaWorkspaceStore(
            bridge: bridge,
            syncExecutor: {
                syncCallCount.withValue { $0 += 1 }
                return WorkspaceSyncReport(
                    pulledChanges: 0,
                    pushedAcked: 1,
                    pushedRejected: 0,
                    lastSyncedSeq: 1,
                    outboxPending: 0
                )
            }
        )
        try store.bootstrapColdStart()

        let publicNote = try store.createItem(title: "Public Note", content: "Hello world")
        _ = try store.setupVault(passphrase: "vault-secret-passphrase")
        let vaultFolder = try store.createFolder(name: "Vault", isVault: true)
        let vaultNote = try store.createItem(
            title: "Vault Note",
            content: "Secret",
            folderId: vaultFolder.id,
            encrypt: true
        )

        let keychain = InMemoryKeychainStore()
        let suite = "typica-share-model-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let transport = MockShareHTTPTransport { request in
            let url = request.url!
            if url.path == "/v1/shares" && request.httpMethod == "GET" {
                let payload = """
                {
                  "shares": [
                    {
                      "slug": "existing-1",
                      "item_id": "\(publicNote.item.id)",
                      "has_password": false,
                      "expires_at": null,
                      "allow_download": true,
                      "created_at": 1735603200000,
                      "revoked_at": null,
                      "share_url": "/s/existing-1"
                    },
                    {
                      "slug": "revoked-old",
                      "item_id": "\(publicNote.item.id)",
                      "has_password": false,
                      "expires_at": null,
                      "allow_download": true,
                      "created_at": 1735603100000,
                      "revoked_at": 1735603150000,
                      "share_url": "/s/revoked-old"
                    }
                  ]
                }
                """
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            if url.path == "/v1/shares" && request.httpMethod == "POST" {
                let payload = """
                {
                  "slug": "new-slug-7",
                  "item_id": "\(publicNote.item.id)",
                  "has_password": true,
                  "expires_at": 1735689600000,
                  "allow_download": false,
                  "created_at": 1735603300000,
                  "revoked_at": null,
                  "share_url": "/s/new-slug-7"
                }
                """
                return (HTTPURLResponse(url: url, statusCode: 201, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            if url.path == "/v1/shares/new-slug-7" && request.httpMethod == "DELETE" {
                let payload = "{\"ok\":true,\"slug\":\"new-slug-7\",\"revoked_at\":1735603400000}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            return (HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!, Data("{}".utf8))
        }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            transport: transport,
            settingsDefaults: defaults
        )
        let pasteboard = MockSharePasteboard()
        let model = PublicShareSheetModel(pasteboard: pasteboard)

        await model.loadShares(for: publicNote.item, authStore: authStore)
        XCTAssertEqual(model.errorMessage, ShareFlowError.notSignedIn.localizedDescription)
        XCTAssertTrue(model.activeShares.isEmpty)
        XCTAssertTrue(transport.requests().isEmpty)

        try authStore.configureManualPAT(endpoint: "https://notes.example.com/", token: "pat_share_1")

        await model.loadShares(for: publicNote.item, authStore: authStore)
        XCTAssertNil(model.errorMessage)
        XCTAssertEqual(model.activeShares.map(\.slug), ["existing-1"])

        model.customSlug = "new-slug-7"
        model.password = "pw1234"
        model.expiryPreset = .twentyFourHours
        model.allowDownload = false
        let created = await model.createShare(for: publicNote.item, authStore: authStore)
        XCTAssertEqual(created?.slug, "new-slug-7")
        XCTAssertEqual(model.activeShares.map(\.slug), ["new-slug-7", "existing-1"])
        XCTAssertEqual(model.customSlug, "")
        XCTAssertEqual(model.password, "")

        if let created {
            model.copyShareLink(created, authStore: authStore)
        }
        XCTAssertEqual(pasteboard.copiedValues(), ["https://notes.example.com/s/new-slug-7"])
        XCTAssertEqual(model.lastCopiedShareURL, "https://notes.example.com/s/new-slug-7")

        let revoked = await model.revokeShare(slug: "new-slug-7", authStore: authStore)
        XCTAssertTrue(revoked)
        XCTAssertEqual(model.activeShares.map(\.slug), ["existing-1"])

        let requestCountBeforeVault = transport.requests().count
        let blockedVaultResult = await model.createShare(for: vaultNote.item, authStore: authStore)
        XCTAssertNil(blockedVaultResult)
        XCTAssertEqual(model.errorMessage, ShareFlowError.vaultItemNotShareable.localizedDescription)
        XCTAssertEqual(transport.requests().count, requestCountBeforeVault)

        transport.setHandler { _ in
            throw URLError(.notConnectedToInternet)
        }
        await model.loadShares(for: publicNote.item, authStore: authStore)
        XCTAssertNotNil(model.errorMessage)
        XCTAssertTrue(model.errorMessage?.contains("offline") == true)

        let layout = WorkspaceLayoutState(initialWidth: 1200)
        layout.bind(to: store)
        let dispatcher = WorkspaceCommandDispatcher(store: store, layout: layout, authStore: authStore)
        XCTAssertTrue(dispatcher.selectItem(publicNote.item.id))
        dispatcher.execute(commandId: "item.share")
        XCTAssertTrue(layout.isShareSheetPresented)

        let sheetView = PublicShareSheetView(
            item: publicNote.item,
            theme: store.activeTheme,
            authStore: authStore,
            model: model
        )
        _ = sheetView.body

        let workspaceView = TypicaWorkspaceView(store: store, layout: layout, authStore: authStore)
        _ = workspaceView.body
        XCTAssertEqual(syncCallCount.get(), 1)
    }

    @MainActor
    func testPublicShareSheetModelIgnoresStaleInFlightResponsesAfterResetOrItemSwitch() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(
            bridge: bridge,
            syncExecutor: {
                WorkspaceSyncReport(
                    pulledChanges: 0,
                    pushedAcked: 1,
                    pushedRejected: 0,
                    lastSyncedSeq: 1,
                    outboxPending: 0
                )
            }
        )
        try store.bootstrapColdStart()

        let itemA = try store.createItem(title: "Item A", content: "Alpha")
        let itemB = try store.createItem(title: "Item B", content: "Beta")

        let loadGateA = AsyncTestGate()
        let loadGateB = AsyncTestGate()
        let createGateA = AsyncTestGate()
        let revokeGateA = AsyncTestGate()
        let shouldFailItemALoad = LockedBox(false)

        let transport = MockShareHTTPTransport { request in
            let url = request.url!
            let components = URLComponents(url: url, resolvingAgainstBaseURL: false)
            let queryItemId = components?.queryItems?.first(where: { $0.name == "item_id" })?.value

            if url.path == "/v1/shares" && request.httpMethod == "GET" {
                if queryItemId == itemA.item.id {
                    await loadGateA.signalArrivalAndWaitForRelease()
                    if shouldFailItemALoad.get() {
                        throw URLError(.notConnectedToInternet)
                    }
                    let payload = """
                    {
                      "shares": [
                        {
                          "slug": "stale-a-slug",
                          "item_id": "\(itemA.item.id)",
                          "has_password": false,
                          "expires_at": null,
                          "allow_download": true,
                          "created_at": 1735603200000,
                          "revoked_at": null,
                          "share_url": "/s/stale-a-slug"
                        }
                      ]
                    }
                    """
                    return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
                }
                if queryItemId == itemB.item.id {
                    await loadGateB.signalArrivalAndWaitForRelease()
                    let payload = """
                    {
                      "shares": [
                        {
                          "slug": "fresh-b-slug",
                          "item_id": "\(itemB.item.id)",
                          "has_password": false,
                          "expires_at": null,
                          "allow_download": true,
                          "created_at": 1735603250000,
                          "revoked_at": null,
                          "share_url": "/s/fresh-b-slug"
                        }
                      ]
                    }
                    """
                    return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
                }
            }

            if url.path == "/v1/shares" && request.httpMethod == "POST" {
                let body = try JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: Any]
                if body?["item_id"] as? String == itemA.item.id {
                    await createGateA.signalArrivalAndWaitForRelease()
                    let payload = """
                    {
                      "slug": "created-a-late",
                      "item_id": "\(itemA.item.id)",
                      "has_password": false,
                      "expires_at": null,
                      "allow_download": true,
                      "created_at": 1735603300000,
                      "revoked_at": null,
                      "share_url": "/s/created-a-late"
                    }
                    """
                    return (HTTPURLResponse(url: url, statusCode: 201, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
                }
            }

            if url.path == "/v1/shares/fresh-b-slug" && request.httpMethod == "DELETE" {
                await revokeGateA.signalArrivalAndWaitForRelease()
                let payload = "{\"ok\":true,\"slug\":\"fresh-b-slug\",\"revoked_at\":1735603400000}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }

            return (HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!, Data("{}".utf8))
        }

        let keychain = InMemoryKeychainStore()
        let suite = "typica-share-race-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            transport: transport,
            settingsDefaults: defaults
        )
        try authStore.configureManualPAT(endpoint: "https://notes.example.com", token: "pat_race_test")

        let model = PublicShareSheetModel(pasteboard: MockSharePasteboard())

        let loadATask = Task { @MainActor in
            await model.loadShares(for: itemA.item, authStore: authStore)
        }
        await loadGateA.waitForArrival()
        XCTAssertTrue(model.isLoading)

        model.resetForItemChange()
        XCTAssertFalse(model.isLoading)

        let loadBTask = Task { @MainActor in
            await model.loadShares(for: itemB.item, authStore: authStore)
        }
        await loadGateB.waitForArrival()
        XCTAssertTrue(model.isLoading)

        await loadGateA.release()
        await loadATask.value
        XCTAssertTrue(model.isLoading)
        XCTAssertTrue(model.activeShares.isEmpty)
        XCTAssertNil(model.errorMessage)

        await loadGateB.release()
        await loadBTask.value
        XCTAssertFalse(model.isLoading)
        XCTAssertEqual(model.activeShares.map(\.slug), ["fresh-b-slug"])
        XCTAssertNil(model.errorMessage)

        let secondGateA = AsyncTestGate()
        let secondGateB = AsyncTestGate()
        shouldFailItemALoad.set(true)
        transport.setHandler { request in
            let url = request.url!
            let components = URLComponents(url: url, resolvingAgainstBaseURL: false)
            let queryItemId = components?.queryItems?.first(where: { $0.name == "item_id" })?.value
            if url.path == "/v1/shares" && request.httpMethod == "GET" && queryItemId == itemA.item.id {
                await secondGateA.signalArrivalAndWaitForRelease()
                throw URLError(.notConnectedToInternet)
            }
            if url.path == "/v1/shares" && request.httpMethod == "GET" && queryItemId == itemB.item.id {
                await secondGateB.signalArrivalAndWaitForRelease()
                let payload = """
                {
                  "shares": [
                    {
                      "slug": "fresh-b-slug",
                      "item_id": "\(itemB.item.id)",
                      "has_password": false,
                      "expires_at": null,
                      "allow_download": true,
                      "created_at": 1735603250000,
                      "revoked_at": null,
                      "share_url": "/s/fresh-b-slug"
                    }
                  ]
                }
                """
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            if url.path == "/v1/shares" && request.httpMethod == "POST" {
                await createGateA.signalArrivalAndWaitForRelease()
                let payload = """
                {
                  "slug": "created-a-late",
                  "item_id": "\(itemA.item.id)",
                  "has_password": false,
                  "expires_at": null,
                  "allow_download": true,
                  "created_at": 1735603300000,
                  "revoked_at": null,
                  "share_url": "/s/created-a-late"
                }
                """
                return (HTTPURLResponse(url: url, statusCode: 201, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            if url.path == "/v1/shares/fresh-b-slug" && request.httpMethod == "DELETE" {
                await revokeGateA.signalArrivalAndWaitForRelease()
                let payload = "{\"ok\":true,\"slug\":\"fresh-b-slug\",\"revoked_at\":1735603400000}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            return (HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!, Data("{}".utf8))
        }

        let failingLoadATask = Task { @MainActor in
            await model.loadShares(for: itemA.item, authStore: authStore)
        }
        await secondGateA.waitForArrival()

        model.resetForItemChange()
        let loadB2Task = Task { @MainActor in
            await model.loadShares(for: itemB.item, authStore: authStore)
        }
        await secondGateB.release()
        await loadB2Task.value
        XCTAssertEqual(model.activeShares.map(\.slug), ["fresh-b-slug"])
        XCTAssertNil(model.errorMessage)

        await secondGateA.release()
        await failingLoadATask.value
        XCTAssertEqual(model.activeShares.map(\.slug), ["fresh-b-slug"])
        XCTAssertNil(model.errorMessage)

        let createATask = Task { @MainActor in
            await model.createShare(for: itemA.item, authStore: authStore)
        }
        await createGateA.waitForArrival()
        XCTAssertTrue(model.isSubmitting)

        model.resetForItemChange()
        XCTAssertFalse(model.isSubmitting)

        await createGateA.release()
        let staleCreated = await createATask.value
        XCTAssertNil(staleCreated)
        XCTAssertTrue(model.activeShares.isEmpty)
        XCTAssertNil(model.statusMessage)
        XCTAssertNil(model.errorMessage)
        XCTAssertFalse(model.isSubmitting)

        let revokeTask = Task { @MainActor in
            await model.revokeShare(slug: "fresh-b-slug", authStore: authStore)
        }
        await revokeGateA.waitForArrival()
        XCTAssertEqual(model.isRevokingSlug, "fresh-b-slug")

        model.resetForItemChange()
        XCTAssertNil(model.isRevokingSlug)

        await revokeGateA.release()
        let staleRevokeResult = await revokeTask.value
        XCTAssertFalse(staleRevokeResult)
        XCTAssertNil(model.statusMessage)
        XCTAssertNil(model.errorMessage)
        XCTAssertNil(model.isRevokingSlug)
    }

    @MainActor
    func testPublicShareSheetModelCommitsDirtyDraftAndSyncsBeforeCreatingShare() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let events = LockedBox<[String]>([])
        let observedTitleAtSync = LockedBox<String?>(nil)
        let observedBodyAtSync = LockedBox<String?>(nil)

        let store = TypicaWorkspaceStore(
            bridge: bridge,
            syncExecutor: {
                events.withValue { $0.append("sync") }
                let persisted = try bridge.listItems(WorkspaceItemFilter(limit: 10, offset: 0)).first
                if let persisted, let detail = try bridge.getItem(id: persisted.id) {
                    observedTitleAtSync.set(detail.item.title)
                    observedBodyAtSync.set(detail.item.contentInline)
                }
                return WorkspaceSyncReport(
                    pulledChanges: 0,
                    pushedAcked: 1,
                    pushedRejected: 0,
                    lastSyncedSeq: 2,
                    outboxPending: 0
                )
            }
        )
        try store.bootstrapColdStart()

        let note = try store.createItem(title: "Initial Title", content: "Initial Body")
        let layout = WorkspaceLayoutState(initialWidth: 1200)
        layout.bind(to: store)
        layout.editorTitleDraft = "Committed Title"
        layout.editorContentDraft = "Committed Body"
        XCTAssertTrue(layout.isEditorDraftDirty)

        let transport = MockShareHTTPTransport { request in
            let url = request.url!
            if url.path == "/v1/shares" && request.httpMethod == "POST" {
                events.withValue { $0.append("post.share") }
                let payload = """
                {
                  "slug": "synced-share-1",
                  "item_id": "\(note.item.id)",
                  "has_password": false,
                  "expires_at": null,
                  "allow_download": true,
                  "created_at": 1735603500000,
                  "revoked_at": null,
                  "share_url": "/s/synced-share-1"
                }
                """
                return (HTTPURLResponse(url: url, statusCode: 201, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            return (HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!, Data("{}".utf8))
        }

        let keychain = InMemoryKeychainStore()
        let suite = "typica-share-preflight-ok-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            transport: transport,
            settingsDefaults: defaults
        )
        try authStore.configureManualPAT(endpoint: "https://notes.example.com", token: "pat_preflight_ok")

        let flushCoordinator = ShareBlobFlushCoordinator(
            containerBaseURL: tempRoot,
            transport: NoopShareBlobUploadTransport()
        )
        let model = PublicShareSheetModel(pasteboard: MockSharePasteboard())

        let created = await model.createShare(
            for: note.item,
            authStore: authStore,
            layout: layout,
            shareFlushCoordinator: flushCoordinator
        )

        XCTAssertEqual(created?.slug, "synced-share-1")
        XCTAssertNil(model.errorMessage)
        XCTAssertFalse(layout.isEditorDraftDirty)
        XCTAssertEqual(store.selectedItemDetail?.item.title, "Committed Title")
        XCTAssertEqual(store.selectedItemDetail?.item.contentInline, "Committed Body")
        XCTAssertEqual(store.syncStatus.lastReport?.outboxPending, 0)
        XCTAssertEqual(observedTitleAtSync.get(), "Committed Title")
        XCTAssertEqual(observedBodyAtSync.get(), "Committed Body")
        XCTAssertEqual(events.get(), ["sync", "post.share"])
    }

    @MainActor
    func testPublicShareSheetModelAbortsShareCreationWhenPreFlightCommitOrSyncFails() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let rejectSyncWithError = LockedBox(true)
        let syncCallCount = LockedBox(0)

        let store = TypicaWorkspaceStore(
            bridge: bridge,
            syncExecutor: {
                syncCallCount.withValue { $0 += 1 }
                if rejectSyncWithError.get() {
                    throw URLError(.notConnectedToInternet)
                }
                return WorkspaceSyncReport(
                    pulledChanges: 0,
                    pushedAcked: 0,
                    pushedRejected: 1,
                    lastSyncedSeq: 0,
                    outboxPending: 1
                )
            }
        )
        try store.bootstrapColdStart()

        let note = try store.createItem(title: "Unsynced Note", content: "Draft content")
        let layout = WorkspaceLayoutState(initialWidth: 1200)
        layout.bind(to: store)
        layout.editorTitleDraft = "Edited Locally"
        layout.editorContentDraft = "Edited Body"

        let transport = MockShareHTTPTransport { request in
            XCTFail("Share API must not be called when pre-flight save or sync fails")
            return (HTTPURLResponse(url: request.url!, statusCode: 500, httpVersion: nil, headerFields: nil)!, Data())
        }

        let keychain = InMemoryKeychainStore()
        let suite = "typica-share-preflight-fail-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            transport: transport,
            settingsDefaults: defaults
        )
        try authStore.configureManualPAT(endpoint: "https://notes.example.com", token: "pat_preflight_fail")

        let flushCoordinator = ShareBlobFlushCoordinator(
            containerBaseURL: tempRoot,
            transport: NoopShareBlobUploadTransport()
        )
        let model = PublicShareSheetModel(pasteboard: MockSharePasteboard())

        let failedSyncResult = await model.createShare(
            for: note.item,
            authStore: authStore,
            layout: layout,
            shareFlushCoordinator: flushCoordinator
        )
        XCTAssertNil(failedSyncResult)
        XCTAssertNotNil(model.errorMessage)
        XCTAssertTrue(model.errorMessage?.contains("Failed to save and sync item before sharing") == true)
        XCTAssertTrue(transport.requests().isEmpty)
        XCTAssertFalse(layout.isEditorDraftDirty)
        XCTAssertGreaterThan(store.syncStatus.outboxPending, 0)

        rejectSyncWithError.set(false)
        let rejectedSyncResult = await model.createShare(
            for: note.item,
            authStore: authStore,
            layout: layout,
            shareFlushCoordinator: flushCoordinator
        )
        XCTAssertNil(rejectedSyncResult)
        XCTAssertEqual(
            model.errorMessage,
            ShareFlowError.syncFailed("Local changes were rejected during sync.").localizedDescription
        )
        XCTAssertTrue(transport.requests().isEmpty)

        let syncCallsBeforeConflict = syncCallCount.get()
        let currentRevision = try XCTUnwrap(store.selectedItemDetail?.item.revision)
        _ = try bridge.patchItem(
            id: note.item.id,
            patch: WorkspaceItemPatch(
                title: "External Revision Bump",
                baseRevision: currentRevision
            )
        )
        layout.editorTitleDraft = "Stale Revision Draft"
        XCTAssertTrue(layout.isEditorDraftDirty)

        let conflictResult = await model.createShare(
            for: note.item,
            authStore: authStore,
            layout: layout,
            shareFlushCoordinator: flushCoordinator
        )
        XCTAssertNil(conflictResult)
        XCTAssertNotNil(model.errorMessage)
        XCTAssertEqual(syncCallCount.get(), syncCallsBeforeConflict)
        XCTAssertTrue(transport.requests().isEmpty)
    }

    @MainActor
    func testPublicShareSheetModelClearsLoadingWhenCreateOrRevokeInvalidatesInFlightLoad() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(
            bridge: bridge,
            syncExecutor: {
                WorkspaceSyncReport(
                    pulledChanges: 0,
                    pushedAcked: 1,
                    pushedRejected: 0,
                    lastSyncedSeq: 1,
                    outboxPending: 0
                )
            }
        )
        try store.bootstrapColdStart()

        let note = try store.createItem(title: "Concurrent Load Item", content: "Body")
        let loadGate1 = AsyncTestGate()
        let loadGate2 = AsyncTestGate()
        let loadAttempt = LockedBox(0)

        let transport = MockShareHTTPTransport { request in
            let url = request.url!
            if url.path == "/v1/shares" && request.httpMethod == "GET" {
                let attempt = loadAttempt.withValue { value in
                    value += 1
                    return value
                }
                if attempt == 1 {
                    await loadGate1.signalArrivalAndWaitForRelease()
                    let payload = """
                    {
                      "shares": [
                        {
                          "slug": "stale-from-load-1",
                          "item_id": "\(note.item.id)",
                          "has_password": false,
                          "expires_at": null,
                          "allow_download": true,
                          "created_at": 1735603100000,
                          "revoked_at": null,
                          "share_url": "/s/stale-from-load-1"
                        }
                      ]
                    }
                    """
                    return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
                }
                await loadGate2.signalArrivalAndWaitForRelease()
                let payload = """
                {
                  "shares": [
                    {
                      "slug": "created-during-load",
                      "item_id": "\(note.item.id)",
                      "has_password": false,
                      "expires_at": null,
                      "allow_download": true,
                      "created_at": 1735603200000,
                      "revoked_at": null,
                      "share_url": "/s/created-during-load"
                    }
                  ]
                }
                """
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            if url.path == "/v1/shares" && request.httpMethod == "POST" {
                let payload = """
                {
                  "slug": "created-during-load",
                  "item_id": "\(note.item.id)",
                  "has_password": false,
                  "expires_at": null,
                  "allow_download": true,
                  "created_at": 1735603200000,
                  "revoked_at": null,
                  "share_url": "/s/created-during-load"
                }
                """
                return (HTTPURLResponse(url: url, statusCode: 201, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            if url.path == "/v1/shares/created-during-load" && request.httpMethod == "DELETE" {
                let payload = "{\"ok\":true,\"slug\":\"created-during-load\",\"revoked_at\":1735603300000}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            return (HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!, Data("{}".utf8))
        }

        let keychain = InMemoryKeychainStore()
        let suite = "typica-share-loading-invalidation-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            transport: transport,
            settingsDefaults: defaults
        )
        try authStore.configureManualPAT(endpoint: "https://notes.example.com", token: "pat_loading_test")

        let model = PublicShareSheetModel(pasteboard: MockSharePasteboard())

        let loadTask1 = Task { @MainActor in
            await model.loadShares(for: note.item, authStore: authStore)
        }
        await loadGate1.waitForArrival()
        XCTAssertTrue(model.isLoading)

        let created = await model.createShare(for: note.item, authStore: authStore)
        XCTAssertEqual(created?.slug, "created-during-load")
        XCTAssertFalse(model.isLoading)
        XCTAssertEqual(model.activeShares.map(\.slug), ["created-during-load"])

        await loadGate1.release()
        await loadTask1.value
        XCTAssertFalse(model.isLoading)
        XCTAssertEqual(model.activeShares.map(\.slug), ["created-during-load"])

        let loadTask2 = Task { @MainActor in
            await model.loadShares(for: note.item, authStore: authStore)
        }
        await loadGate2.waitForArrival()
        XCTAssertTrue(model.isLoading)

        let revoked = await model.revokeShare(slug: "created-during-load", authStore: authStore)
        XCTAssertTrue(revoked)
        XCTAssertFalse(model.isLoading)
        XCTAssertTrue(model.activeShares.isEmpty)

        await loadGate2.release()
        await loadTask2.value
        XCTAssertFalse(model.isLoading)
        XCTAssertTrue(model.activeShares.isEmpty)
    }

    @MainActor
    func testPublicShareSheetModelTracksConcurrentRevokesPerSlugWithoutDiscardingFirstResultOrError() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(
            bridge: bridge,
            syncExecutor: {
                WorkspaceSyncReport(
                    pulledChanges: 0,
                    pushedAcked: 1,
                    pushedRejected: 0,
                    lastSyncedSeq: 1,
                    outboxPending: 0
                )
            }
        )
        try store.bootstrapColdStart()

        let note = try store.createItem(title: "Concurrent Revoke Item", content: "Body")
        let gateAlpha = AsyncTestGate()
        let gateBeta = AsyncTestGate()
        let gateGamma = AsyncTestGate()
        let gateDelta = AsyncTestGate()

        let transport = MockShareHTTPTransport { request in
            let url = request.url!
            if url.path == "/v1/shares" && request.httpMethod == "GET" {
                let payload = """
                {
                  "shares": [
                    {
                      "slug": "slug-alpha",
                      "item_id": "\(note.item.id)",
                      "has_password": false,
                      "expires_at": null,
                      "allow_download": true,
                      "created_at": 1735603100000,
                      "revoked_at": null,
                      "share_url": "/s/slug-alpha"
                    },
                    {
                      "slug": "slug-beta",
                      "item_id": "\(note.item.id)",
                      "has_password": false,
                      "expires_at": null,
                      "allow_download": true,
                      "created_at": 1735603200000,
                      "revoked_at": null,
                      "share_url": "/s/slug-beta"
                    },
                    {
                      "slug": "slug-gamma",
                      "item_id": "\(note.item.id)",
                      "has_password": false,
                      "expires_at": null,
                      "allow_download": true,
                      "created_at": 1735603300000,
                      "revoked_at": null,
                      "share_url": "/s/slug-gamma"
                    },
                    {
                      "slug": "slug-delta",
                      "item_id": "\(note.item.id)",
                      "has_password": false,
                      "expires_at": null,
                      "allow_download": true,
                      "created_at": 1735603400000,
                      "revoked_at": null,
                      "share_url": "/s/slug-delta"
                    }
                  ]
                }
                """
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            if url.path == "/v1/shares/slug-alpha" && request.httpMethod == "DELETE" {
                await gateAlpha.signalArrivalAndWaitForRelease()
                let payload = "{\"ok\":true,\"slug\":\"slug-alpha\",\"revoked_at\":1735603500000}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            if url.path == "/v1/shares/slug-beta" && request.httpMethod == "DELETE" {
                await gateBeta.signalArrivalAndWaitForRelease()
                let payload = "{\"ok\":true,\"slug\":\"slug-beta\",\"revoked_at\":1735603501000}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            if url.path == "/v1/shares/slug-gamma" && request.httpMethod == "DELETE" {
                await gateGamma.signalArrivalAndWaitForRelease()
                return (
                    HTTPURLResponse(url: url, statusCode: 500, httpVersion: nil, headerFields: nil)!,
                    Data("{\"error\":\"Failed to revoke gamma\"}".utf8)
                )
            }
            if url.path == "/v1/shares/slug-delta" && request.httpMethod == "DELETE" {
                await gateDelta.signalArrivalAndWaitForRelease()
                let payload = "{\"ok\":true,\"slug\":\"slug-delta\",\"revoked_at\":1735603502000}"
                return (HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!, Data(payload.utf8))
            }
            return (HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!, Data("{}".utf8))
        }

        let keychain = InMemoryKeychainStore()
        let suite = "typica-share-concurrent-revoke-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            transport: transport,
            settingsDefaults: defaults
        )
        try authStore.configureManualPAT(endpoint: "https://notes.example.com", token: "pat_revoke_test")

        let model = PublicShareSheetModel(pasteboard: MockSharePasteboard())
        await model.loadShares(for: note.item, authStore: authStore)
        XCTAssertEqual(model.activeShares.map(\.slug), ["slug-alpha", "slug-beta", "slug-gamma", "slug-delta"])

        let revokeAlphaTask = Task { @MainActor in
            await model.revokeShare(slug: "slug-alpha", authStore: authStore)
        }
        await gateAlpha.waitForArrival()
        XCTAssertEqual(model.revokingSlugs, ["slug-alpha"])

        let revokeBetaTask = Task { @MainActor in
            await model.revokeShare(slug: "slug-beta", authStore: authStore)
        }
        await gateBeta.waitForArrival()
        XCTAssertEqual(model.revokingSlugs, ["slug-alpha", "slug-beta"])

        await gateAlpha.release()
        let alphaResult = await revokeAlphaTask.value
        XCTAssertTrue(alphaResult)
        XCTAssertEqual(model.activeShares.map(\.slug), ["slug-beta", "slug-gamma", "slug-delta"])
        XCTAssertEqual(model.statusMessage, "Revoked share link slug-alpha.")
        XCTAssertNil(model.errorMessage)
        XCTAssertEqual(model.revokingSlugs, ["slug-beta"])

        await gateBeta.release()
        let betaResult = await revokeBetaTask.value
        XCTAssertTrue(betaResult)
        XCTAssertEqual(model.activeShares.map(\.slug), ["slug-gamma", "slug-delta"])
        XCTAssertEqual(model.statusMessage, "Revoked share link slug-beta.")
        XCTAssertNil(model.errorMessage)
        XCTAssertTrue(model.revokingSlugs.isEmpty)

        let revokeGammaTask = Task { @MainActor in
            await model.revokeShare(slug: "slug-gamma", authStore: authStore)
        }
        await gateGamma.waitForArrival()
        XCTAssertEqual(model.revokingSlugs, ["slug-gamma"])

        let revokeDeltaTask = Task { @MainActor in
            await model.revokeShare(slug: "slug-delta", authStore: authStore)
        }
        await gateDelta.waitForArrival()
        XCTAssertEqual(model.revokingSlugs, ["slug-gamma", "slug-delta"])

        await gateGamma.release()
        let gammaResult = await revokeGammaTask.value
        XCTAssertFalse(gammaResult)
        XCTAssertEqual(model.activeShares.map(\.slug), ["slug-gamma", "slug-delta"])
        XCTAssertTrue(model.errorMessage?.contains("Failed to revoke gamma") == true)
        XCTAssertEqual(model.revokingSlugs, ["slug-delta"])

        await gateDelta.release()
        let deltaResult = await revokeDeltaTask.value
        XCTAssertTrue(deltaResult)
        XCTAssertEqual(model.activeShares.map(\.slug), ["slug-gamma"])
        XCTAssertEqual(model.statusMessage, "Revoked share link slug-delta.")
        XCTAssertTrue(model.revokingSlugs.isEmpty)
    }
}

import Foundation
import SwiftUI
import XCTest
@testable import TypicaAuth
@testable import TypicaCore
@testable import TypicaUI

private final class MockShareHTTPTransport: AuthHTTPTransport, @unchecked Sendable {
    struct RecordedRequest: Sendable {
        let method: String
        let url: URL
        let authorization: String?
        let contentType: String?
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
                    contentType: request.value(forHTTPHeaderField: "Content-Type"),
                    body: request.httpBody
                )
            )
            return handler
        }
        let (response, data) = try snapshotHandler(request)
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
        let store = TypicaWorkspaceStore(bridge: bridge)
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
    }
}

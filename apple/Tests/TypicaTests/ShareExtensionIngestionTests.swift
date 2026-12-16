import CryptoKit
import Foundation
import SwiftUI
import UniformTypeIdentifiers
import XCTest
@testable import TypicaAuth
@testable import TypicaCore
@testable import TypicaShareExtension
@testable import TypicaUI
@testable import TypicaViewers

private final class MockShareUploadTransport: ShareBlobUploadTransport, @unchecked Sendable {
    private let lock = NSLock()
    private var uploadedBytesBySha: [String: Data] = [:]
    private var uploadedURLsBySha: [String: URL] = [:]
    private var committedShas: Set<String> = []
    private var recordedEvents: [String] = []
    var failPresignStatusCode: Int?
    var presignUploadURLOverride: String?
    var delayNanoseconds: UInt64 = 0

    func uploadedData(for sha256: String) -> Data? {
        lock.lock()
        defer { lock.unlock() }
        return uploadedBytesBySha[sha256]
    }

    func uploadURL(for sha256: String) -> URL? {
        lock.lock()
        defer { lock.unlock() }
        return uploadedURLsBySha[sha256]
    }

    func isCommitted(_ sha256: String) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return committedShas.contains(sha256)
    }

    func events() -> [String] {
        lock.lock()
        defer { lock.unlock() }
        return recordedEvents
    }

    func recordExternalEvent(_ name: String) {
        lock.withLock {
            recordedEvents.append(name)
        }
    }

    func resetEvents() {
        lock.withLock {
            recordedEvents.removeAll()
        }
    }

    func send(_ request: URLRequest, body: Data?) async throws -> (Data, HTTPURLResponse) {
        let delay = lock.withLock { delayNanoseconds }
        if delay > 0 {
            try await Task.sleep(nanoseconds: delay)
        }
        let url = request.url!
        let path = url.path
        if path == "/v1/blobs/presign" {
            lock.withLock { recordedEvents.append("blob.presign") }
            if let failStatus = lock.withLock({ failPresignStatusCode }) {
                return (Data("{\"error\":\"presign failed\"}".utf8), HTTPURLResponse(url: url, statusCode: failStatus, httpVersion: nil, headerFields: nil)!)
            }
            let obj = try JSONSerialization.jsonObject(with: body ?? Data()) as? [String: Any]
            let sha = (obj?["sha256"] as? String) ?? ""
            let uploadPath = lock.withLock { presignUploadURLOverride } ?? "/v1/blobs/upload/\(sha)"
            let responseJson = "{\"exists\":false,\"method\":\"PUT\",\"upload_url\":\"\(uploadPath)\"}"
            return (Data(responseJson.utf8), HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!)
        }
        if path.hasPrefix("/v1/blobs/upload/") {
            let sha = String(path.dropFirst("/v1/blobs/upload/".count))
            lock.withLock {
                recordedEvents.append("blob.upload")
                uploadedBytesBySha[sha] = body ?? Data()
                uploadedURLsBySha[sha] = url
            }
            let responseJson = "{\"sha256\":\"\(sha)\",\"uploaded\":true}"
            return (Data(responseJson.utf8), HTTPURLResponse(url: url, statusCode: 201, httpVersion: nil, headerFields: nil)!)
        }
        if path == "/v1/blobs/commit" {
            let obj = try JSONSerialization.jsonObject(with: body ?? Data()) as? [String: Any]
            let sha = (obj?["sha256"] as? String) ?? ""
            lock.withLock {
                recordedEvents.append("blob.commit")
                _ = committedShas.insert(sha)
            }
            let responseJson = "{\"sha256\":\"\(sha)\",\"committed\":true}"
            return (Data(responseJson.utf8), HTTPURLResponse(url: url, statusCode: 201, httpVersion: nil, headerFields: nil)!)
        }
        return (Data("{}".utf8), HTTPURLResponse(url: url, statusCode: 404, httpVersion: nil, headerFields: nil)!)
    }
}

final class ShareExtensionIngestionTests: XCTestCase {
    private var containerBaseURL: URL!

    override func setUpWithError() throws {
        containerBaseURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-share-group-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: containerBaseURL, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        if let containerBaseURL {
            try? FileManager.default.removeItem(at: containerBaseURL)
        }
    }

    func testAppGroupIdentityAndPayloadClassification() {
        XCTAssertEqual(TypicaAppIdentity.bundleIdentifier, "io.damao.typica")
        XCTAssertEqual(TypicaAppIdentity.appGroupIdentifier, "group.io.damao.typica")
        XCTAssertEqual(TypicaAppIdentity.resolveStorageBaseURL(overrideBaseURL: containerBaseURL), containerBaseURL)

        XCTAssertEqual(SharePayloadClassifier.classifyKind(utType: .url, filename: nil), .link)
        XCTAssertEqual(SharePayloadClassifier.classifyKind(utType: nil, filename: "readme.md"), .markdown)
        XCTAssertEqual(SharePayloadClassifier.classifyKind(utType: .plainText, filename: "clip.txt"), .plaintext)
        XCTAssertEqual(SharePayloadClassifier.classifyKind(utType: .png, filename: "photo.png"), .image)
        XCTAssertEqual(SharePayloadClassifier.classifyKind(utType: .mpeg4Audio, filename: "memo.m4a"), .audio)
        XCTAssertEqual(SharePayloadClassifier.classifyKind(utType: .mpeg4Movie, filename: "clip.mp4"), .video)
        XCTAssertEqual(SharePayloadClassifier.classifyKind(utType: .json, filename: "data.json"), .json)
        XCTAssertEqual(SharePayloadClassifier.classifyKind(utType: nil, filename: "events.jsonl"), .jsonl)
        XCTAssertEqual(SharePayloadClassifier.classifyKind(utType: .xml, filename: "feed.xml"), .xml)
        XCTAssertEqual(SharePayloadClassifier.classifyKind(utType: .html, filename: "page.html"), .html)
        XCTAssertEqual(SharePayloadClassifier.classifyKind(utType: .pdf, filename: "paper.pdf"), .file)
    }

    @MainActor
    func testShareIngestionWritesAllSupportedTypesToSharedOutboxUnder100Ms() throws {
        let coordinator = try ShareIngestionCoordinator(containerBaseURL: containerBaseURL)
        let inbox = try coordinator.bridge.createFolder(name: "Inbox")

        let urlPayload = ShareIngestionPayload.url(
            URL(string: "https://typica.dev/notes/design")!,
            title: "Typica Design",
            notes: "Reference from Safari"
        )
        let urlResult = try coordinator.ingest(
            urlPayload,
            folderId: inbox.id,
            tagNames: ["shared", "safari"]
        )
        XCTAssertEqual(urlResult.item.item.kind, .link)
        XCTAssertEqual(urlResult.item.item.title, "Typica Design")
        XCTAssertEqual(urlResult.item.item.folderId, inbox.id)
        XCTAssertEqual(Set(urlResult.item.tags.map(\.name)), Set(["shared", "safari"]))
        XCTAssertLessThan(urlResult.elapsedMilliseconds, 100.0)
        let linkVm = LinkViewerViewModel()
        linkVm.load(contentInline: urlResult.item.item.contentInline ?? "", tags: [])
        XCTAssertEqual(linkVm.urlString, "https://typica.dev/notes/design")
        XCTAssertEqual(linkVm.notesText, "Reference from Safari")

        let markdownResult = try coordinator.ingest(
            .markdown("# Shared Heading\n\nBody with 中文 and `code`.", title: "Shared Heading"),
            folderId: inbox.id,
            tagNames: ["markdown"]
        )
        XCTAssertEqual(markdownResult.item.item.kind, .markdown)
        XCTAssertTrue(markdownResult.item.item.contentInline?.contains("Shared Heading") == true)
        XCTAssertLessThan(markdownResult.elapsedMilliseconds, 100.0)

        let textResult = try coordinator.ingest(
            .text("Quick snippet from clipboard", title: nil),
            folderId: nil,
            tagNames: []
        )
        XCTAssertEqual(textResult.item.item.kind, .plaintext)
        XCTAssertEqual(textResult.item.item.contentInline, "Quick snippet from clipboard")
        XCTAssertLessThan(textResult.elapsedMilliseconds, 100.0)

        let imageBytes = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x01, 0x02])
        let expectedImgSha = SHA256.hash(data: imageBytes).map { String(format: "%02x", $0) }.joined()
        let imageResult = try coordinator.ingest(
            .image(data: imageBytes, filename: "diagram.png", mimeType: "image/png", caption: "Architecture"),
            folderId: inbox.id,
            tagNames: ["media"]
        )
        XCTAssertEqual(imageResult.item.item.kind, .image)
        XCTAssertEqual(imageResult.stagedBlob?.sha256, expectedImgSha)
        XCTAssertEqual(imageResult.item.item.blobSha256, imageResult.stagedBlob?.sha256)
        XCTAssertEqual(imageResult.item.item.mimeType, "image/png")
        XCTAssertEqual(try coordinator.bridge.getCachedBlob(sha256: expectedImgSha), imageBytes)
        XCTAssertLessThan(imageResult.elapsedMilliseconds, 100.0)

        let audioBytes = Data("ID3audio-clip".utf8)
        let audioResult = try coordinator.ingest(
            .audio(data: audioBytes, filename: "voice.m4a", mimeType: "audio/m4a", notes: "Meeting memo"),
            folderId: inbox.id,
            tagNames: []
        )
        XCTAssertEqual(audioResult.item.item.kind, .audio)
        let audioSha = try XCTUnwrap(audioResult.stagedBlob?.sha256)
        XCTAssertEqual(audioResult.item.item.blobSha256, audioSha)
        XCTAssertEqual(audioResult.item.item.mimeType, "audio/m4a")
        XCTAssertEqual(try coordinator.bridge.getCachedBlob(sha256: audioSha), audioBytes)
        XCTAssertLessThan(audioResult.elapsedMilliseconds, 100.0)

        let videoBytes = Data("ftypmp42video-clip".utf8)
        let videoResult = try coordinator.ingest(
            .video(data: videoBytes, filename: "demo.mp4", mimeType: "video/mp4", notes: "Screen capture"),
            folderId: inbox.id,
            tagNames: []
        )
        XCTAssertEqual(videoResult.item.item.kind, .video)
        let videoSha = try XCTUnwrap(videoResult.stagedBlob?.sha256)
        XCTAssertEqual(videoResult.item.item.blobSha256, videoSha)
        XCTAssertEqual(videoResult.item.item.mimeType, "video/mp4")
        XCTAssertEqual(try coordinator.bridge.getCachedBlob(sha256: videoSha), videoBytes)
        XCTAssertLessThan(videoResult.elapsedMilliseconds, 100.0)

        let pdfBytes = Data("%PDF-1.7\n1 0 obj\n".utf8)
        let fileResult = try coordinator.ingest(
            .file(data: pdfBytes, filename: "paper.pdf", mimeType: "application/pdf", notes: "Research PDF"),
            folderId: inbox.id,
            tagNames: ["papers"]
        )
        XCTAssertEqual(fileResult.item.item.kind, .file)
        let fileSha = try XCTUnwrap(fileResult.stagedBlob?.sha256)
        XCTAssertEqual(fileResult.item.item.blobSha256, fileSha)
        XCTAssertEqual(fileResult.item.item.mimeType, "application/pdf")
        XCTAssertEqual(try coordinator.bridge.getCachedBlob(sha256: fileSha), pdfBytes)
        XCTAssertLessThan(fileResult.elapsedMilliseconds, 100.0)

        let storageLocations = TypicaWorkspaceBridge.defaultStorageLocations(appGroupOrSupportBase: containerBaseURL)
        let mainAppBridge = try TypicaWorkspaceBridge(
            databaseURL: storageLocations.databaseURL,
            blobsDirectoryURL: storageLocations.blobsDirectoryURL
        )
        XCTAssertGreaterThanOrEqual(try mainAppBridge.outboxPendingCount(), 7)
        XCTAssertNotNil(try mainAppBridge.getItem(id: urlResult.item.item.id))
        XCTAssertNotNil(try mainAppBridge.getItem(id: markdownResult.item.item.id))
        XCTAssertEqual(try mainAppBridge.getItem(id: imageResult.item.item.id)?.item.blobSha256, expectedImgSha)
        XCTAssertEqual(try mainAppBridge.getItem(id: fileResult.item.item.id)?.item.blobSha256, fileSha)
        XCTAssertEqual(try mainAppBridge.getCachedBlob(sha256: expectedImgSha), imageBytes)

        let shareView = TypicaShareExtensionView(
            coordinator: coordinator,
            initialPayloads: [urlPayload, .text("Additional note", title: "Note")],
            onCancel: {},
            onComplete: { _ in }
        )
        _ = shareView.body
    }

    @MainActor
    func testBackgroundBlobUploaderUploadsAndCommitsStagedBlobs() async throws {
        let coordinator = try ShareIngestionCoordinator(containerBaseURL: containerBaseURL)
        let blobData = Data("staged-upload-payload-123".utf8)
        let expectedSha = SHA256.hash(data: blobData).map { String(format: "%02x", $0) }.joined()
        let result = try coordinator.ingest(
            .file(data: blobData, filename: "notes.pdf", mimeType: "application/pdf", notes: ""),
            folderId: nil,
            tagNames: []
        )
        XCTAssertEqual(result.stagedBlob?.sha256, expectedSha)
        XCTAssertEqual(try coordinator.pendingStagedBlobs().count, 1)

        let transport = MockShareUploadTransport()
        let uploader = try ShareBackgroundUploader(containerBaseURL: containerBaseURL, transport: transport)
        let uploadedCount = try await uploader.uploadPendingBlobs(
            endpointURL: "https://sync.example.com",
            bearerToken: "tok_test"
        )
        XCTAssertEqual(uploadedCount, 1)
        let putURL = transport.uploadURL(for: expectedSha)
        XCTAssertEqual(putURL?.scheme, "https")
        XCTAssertEqual(putURL?.host, "sync.example.com")
        XCTAssertEqual(putURL?.path, "/v1/blobs/upload/\(expectedSha)")
        XCTAssertEqual(putURL?.absoluteString, "https://sync.example.com/v1/blobs/upload/\(expectedSha)")
        XCTAssertEqual(transport.uploadedData(for: expectedSha), blobData)
        XCTAssertTrue(transport.isCommitted(expectedSha))
        XCTAssertTrue(try coordinator.pendingStagedBlobs().isEmpty)
    }

    @MainActor
    func testExtensionItemLoaderExtractsUrlAndTextProviders() async throws {
        let urlItem = NSExtensionItem()
        urlItem.attributedTitle = NSAttributedString(string: "Shared Link")
        urlItem.attachments = [NSItemProvider(object: URL(string: "https://typica.dev")! as NSURL)]

        let textItem = NSExtensionItem()
        textItem.attachments = [NSItemProvider(object: "Shared NSItemProvider note" as NSString)]

        let loaded = await ShareExtensionItemLoader.loadPayloads(from: [urlItem, textItem])
        XCTAssertEqual(loaded.count, 2)
        if case .url(let url, let title, _) = loaded[0] {
            XCTAssertEqual(url.absoluteString, "https://typica.dev")
            XCTAssertEqual(title, "Shared Link")
        } else {
            XCTFail("Expected URL payload, got \(loaded[0])")
        }
        if case .text(let body, _) = loaded[1] {
            XCTAssertEqual(body, "Shared NSItemProvider note")
        } else {
            XCTFail("Expected text payload, got \(loaded[1])")
        }
    }

    @MainActor
    func testStagedShareBlobsFlushWhenUnlockingFromPinLock() async throws {
        let coordinator = try ShareIngestionCoordinator(containerBaseURL: containerBaseURL)
        let blobData = Data("pin-locked-staged-blob-payload".utf8)
        let expectedSha = SHA256.hash(data: blobData).map { String(format: "%02x", $0) }.joined()
        let ingested = try coordinator.ingest(
            .image(data: blobData, filename: "locked-share.png", mimeType: "image/png", caption: nil)
        )
        XCTAssertEqual(ingested.item.item.blobSha256, expectedSha)
        try coordinator.bridge.setLocalPin("246810")

        let locations = TypicaWorkspaceBridge.defaultStorageLocations(appGroupOrSupportBase: containerBaseURL)
        let lockedBridge = try TypicaWorkspaceBridge(
            databaseURL: locations.databaseURL,
            blobsDirectoryURL: locations.blobsDirectoryURL
        )
        let store = TypicaWorkspaceStore(bridge: lockedBridge)
        try store.bootstrapColdStart()
        XCTAssertTrue(store.pinConfigured)
        XCTAssertTrue(store.isAppLocked)

        let suiteName = "typica-share-pin-flush-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suiteName)!
        defer { defaults.removePersistentDomain(forName: suiteName) }
        defaults.set("http://127.0.0.1:9", forKey: "typica.auth.endpoint_url")

        let keychain = InMemoryKeychainStore()
        try keychain.saveString("tok_pin_unlock_test", account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            settingsDefaults: defaults
        )
        authStore.loadPersistedSessionIfUnlocked()
        XCTAssertFalse(authStore.isSignedIn)

        let transport = MockShareUploadTransport()
        let flushCoordinator = ShareBlobFlushCoordinator(
            containerBaseURL: containerBaseURL,
            transport: transport
        )

        let lockedFlushCount = await flushCoordinator.activateUnlockedWorkspace(
            store: store,
            authStore: authStore
        )
        XCTAssertEqual(lockedFlushCount, 0)
        XCTAssertFalse(authStore.isSignedIn)
        XCTAssertEqual(try coordinator.pendingStagedBlobs().count, 1)
        XCTAssertFalse(transport.isCommitted(expectedSha))

        let layout = WorkspaceLayoutState(initialWidth: 1200)
        XCTAssertTrue(try authStore.unlockAppWithPin("246810"))
        XCTAssertFalse(store.isAppLocked)
        XCTAssertTrue(authStore.isSignedIn)

        let unlockTask = flushCoordinator.handleLockStateChange(
            wasLocked: true,
            isLocked: store.isAppLocked,
            store: store,
            layout: layout,
            authStore: authStore
        )
        let flushedAfterUnlock = await unlockTask?.value
        XCTAssertEqual(flushedAfterUnlock, 1)
        XCTAssertEqual(transport.uploadedData(for: expectedSha), blobData)
        XCTAssertTrue(transport.isCommitted(expectedSha))
        XCTAssertTrue(try coordinator.pendingStagedBlobs().isEmpty)

        let putURL = transport.uploadURL(for: expectedSha)
        XCTAssertEqual(putURL?.absoluteString, "http://127.0.0.1:9/v1/blobs/upload/\(expectedSha)")
    }

    @MainActor
    func testShareBackgroundUploaderRejectsRemoteCleartextHTTPAndAcceptsLoopbackAndHTTPS() async throws {
        let coordinator = try ShareIngestionCoordinator(containerBaseURL: containerBaseURL)
        let blobData = Data("endpoint-validation-payload".utf8)
        _ = try coordinator.ingest(
            .file(data: blobData, filename: "doc.pdf", mimeType: "application/pdf", notes: "")
        )
        let transport = MockShareUploadTransport()
        let uploader = try ShareBackgroundUploader(containerBaseURL: containerBaseURL, transport: transport)

        do {
            _ = try await uploader.uploadPendingBlobs(
                endpointURL: "http://notes.example.com",
                bearerToken: "tok_test"
            )
            XCTFail("Expected remote cleartext http:// endpoint to be rejected")
        } catch let error as WorkspaceError {
            guard case .invalidInput = error else {
                XCTFail("Expected invalidInput, got \(error)")
                return
            }
        }
        XCTAssertEqual(try coordinator.pendingStagedBlobs().count, 1)

        let uploadedIPv6 = try await uploader.uploadPendingBlobs(
            endpointURL: "http://[::1]:8787",
            bearerToken: "tok_test"
        )
        XCTAssertEqual(uploadedIPv6, 1)

        _ = try coordinator.ingest(
            .file(data: Data("https-payload".utf8), filename: "https.pdf", mimeType: "application/pdf", notes: "")
        )
        let uploadedHTTPS = try await uploader.uploadPendingBlobs(
            endpointURL: "https://notes.example.com",
            bearerToken: "tok_test"
        )
        XCTAssertEqual(uploadedHTTPS, 1)

        _ = try coordinator.ingest(
            .file(data: Data("localhost-payload".utf8), filename: "local.pdf", mimeType: "application/pdf", notes: "")
        )
        let uploadedLocalhost = try await uploader.uploadPendingBlobs(
            endpointURL: "http://localhost:8787",
            bearerToken: "tok_test"
        )
        XCTAssertEqual(uploadedLocalhost, 1)

        _ = try coordinator.ingest(
            .file(data: Data("bad-upload-url-payload".utf8), filename: "bad.pdf", mimeType: "application/pdf", notes: "")
        )
        transport.presignUploadURLOverride = "http://remote.example.com/upload"
        do {
            _ = try await uploader.uploadPendingBlobs(
                endpointURL: "https://notes.example.com",
                bearerToken: "tok_test"
            )
            XCTFail("Expected remote cleartext upload_url to be rejected")
        } catch let error as WorkspaceError {
            guard case .invalidInput = error else {
                XCTFail("Expected invalidInput, got \(error)")
                return
            }
        }
    }

    @MainActor
    func testActivateUnlockedWorkspaceCommitsStagedBlobsBeforeSyncAndSkipsSyncOnFailure() async throws {
        let coordinator = try ShareIngestionCoordinator(containerBaseURL: containerBaseURL)
        let blobData = Data("ordered-blob-upload-payload".utf8)
        let ingested = try coordinator.ingest(
            .image(data: blobData, filename: "pending.png", mimeType: "image/png", caption: nil)
        )

        let transport = MockShareUploadTransport()
        transport.failPresignStatusCode = 500
        let locations = TypicaWorkspaceBridge.defaultStorageLocations(appGroupOrSupportBase: containerBaseURL)
        let bridge = try TypicaWorkspaceBridge(
            databaseURL: locations.databaseURL,
            blobsDirectoryURL: locations.blobsDirectoryURL
        )
        let store = TypicaWorkspaceStore(
            bridge: bridge,
            syncExecutor: {
                transport.recordExternalEvent("sync.trigger")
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

        let suiteName = "typica-share-order-sync-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suiteName)!
        defer { defaults.removePersistentDomain(forName: suiteName) }
        defaults.set("https://notes.example.com", forKey: "typica.auth.endpoint_url")

        let keychain = InMemoryKeychainStore()
        try keychain.saveString("tok_order_test", account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)

        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            settingsDefaults: defaults
        )
        let flushCoordinator = ShareBlobFlushCoordinator(
            containerBaseURL: containerBaseURL,
            transport: transport
        )

        let failedCount = await flushCoordinator.activateUnlockedWorkspace(store: store, authStore: authStore)
        XCTAssertEqual(failedCount, 0)
        XCTAssertEqual(try coordinator.pendingStagedBlobs().count, 1)
        XCTAssertTrue(store.items.contains(where: { $0.id == ingested.item.item.id }))
        XCTAssertFalse(transport.events().contains("sync.trigger"))
        XCTAssertNotNil(store.syncStatus.lastError)

        transport.failPresignStatusCode = nil
        transport.resetEvents()
        let succeededCount = await flushCoordinator.activateUnlockedWorkspace(store: store, authStore: authStore)
        XCTAssertEqual(succeededCount, 1)
        XCTAssertTrue(try coordinator.pendingStagedBlobs().isEmpty)
        XCTAssertEqual(
            transport.events(),
            ["blob.presign", "blob.upload", "blob.commit", "sync.trigger"]
        )
    }

    @MainActor
    func testManualSyncTriggerFlushesStagedBlobsBeforeSyncAndSkipsOnFailure() async throws {
        let coordinator = try ShareIngestionCoordinator(containerBaseURL: containerBaseURL)
        let locations = TypicaWorkspaceBridge.defaultStorageLocations(appGroupOrSupportBase: containerBaseURL)
        let bridge = try TypicaWorkspaceBridge(
            databaseURL: locations.databaseURL,
            blobsDirectoryURL: locations.blobsDirectoryURL
        )
        let transport = MockShareUploadTransport()
        let store = TypicaWorkspaceStore(
            bridge: bridge,
            syncExecutor: {
                transport.recordExternalEvent("sync.trigger")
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

        let suiteName = "typica-manual-sync-flush-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suiteName)!
        defer { defaults.removePersistentDomain(forName: suiteName) }
        defaults.set("https://notes.example.com", forKey: "typica.auth.endpoint_url")

        let keychain = InMemoryKeychainStore()
        try keychain.saveString("tok_manual_sync", account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)
        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            settingsDefaults: defaults
        )
        authStore.loadPersistedSessionIfUnlocked()

        let flushCoordinator = ShareBlobFlushCoordinator(
            containerBaseURL: containerBaseURL,
            transport: transport
        )
        let layout = WorkspaceLayoutState(initialWidth: 1200)
        let dispatcher = WorkspaceCommandDispatcher(
            store: store,
            layout: layout,
            authStore: authStore,
            shareFlushCoordinator: flushCoordinator
        )

        _ = try coordinator.ingest(
            .image(data: Data("manual-sync-blob".utf8), filename: "manual.png", mimeType: "image/png", caption: nil)
        )
        transport.failPresignStatusCode = 503
        dispatcher.execute(commandId: "sync.trigger")
        try await Task.sleep(nanoseconds: 100_000_000)

        XCTAssertEqual(try coordinator.pendingStagedBlobs().count, 1)
        XCTAssertFalse(transport.events().contains("sync.trigger"))
        XCTAssertNotNil(store.syncStatus.lastError)

        transport.failPresignStatusCode = nil
        transport.resetEvents()
        dispatcher.execute(commandId: "sync.trigger")
        try await Task.sleep(nanoseconds: 100_000_000)

        XCTAssertTrue(try coordinator.pendingStagedBlobs().isEmpty)
        XCTAssertEqual(
            transport.events(),
            ["blob.presign", "blob.upload", "blob.commit", "sync.trigger"]
        )
    }

    @MainActor
    func testScenePhaseActiveFlushesNewlyStagedSharesAndDeduplicatesConcurrentTasks() async throws {
        let coordinator = try ShareIngestionCoordinator(containerBaseURL: containerBaseURL)
        let locations = TypicaWorkspaceBridge.defaultStorageLocations(appGroupOrSupportBase: containerBaseURL)
        let bridge = try TypicaWorkspaceBridge(
            databaseURL: locations.databaseURL,
            blobsDirectoryURL: locations.blobsDirectoryURL
        )
        let transport = MockShareUploadTransport()
        transport.delayNanoseconds = 30_000_000
        let store = TypicaWorkspaceStore(
            bridge: bridge,
            syncExecutor: {
                transport.recordExternalEvent("sync.trigger")
                return WorkspaceSyncReport(
                    pulledChanges: 0,
                    pushedAcked: 1,
                    pushedRejected: 0,
                    lastSyncedSeq: 3,
                    outboxPending: 0
                )
            }
        )
        try store.bootstrapColdStart()

        let suiteName = "typica-scene-active-flush-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suiteName)!
        defer { defaults.removePersistentDomain(forName: suiteName) }
        defaults.set("https://notes.example.com", forKey: "typica.auth.endpoint_url")

        let keychain = InMemoryKeychainStore()
        try keychain.saveString("tok_scene_active", account: TypicaKeychainAccounts.bearerToken, requireBiometry: false)
        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: keychain,
            settingsDefaults: defaults
        )
        let flushCoordinator = ShareBlobFlushCoordinator(
            containerBaseURL: containerBaseURL,
            transport: transport
        )

        XCTAssertNil(flushCoordinator.handleScenePhaseActive(isActive: false, store: store, authStore: authStore))

        let ingested = try coordinator.ingest(
            .image(data: Data("foreground-share-blob".utf8), filename: "fg.png", mimeType: "image/png", caption: nil)
        )
        XCTAssertFalse(store.items.contains(where: { $0.id == ingested.item.item.id }))

        async let firstRun = flushCoordinator.activateUnlockedWorkspace(store: store, authStore: authStore)
        let secondTask = flushCoordinator.handleScenePhaseActive(isActive: true, store: store, authStore: authStore)
        let firstCount = await firstRun
        let secondCount = await secondTask?.value

        XCTAssertEqual(firstCount, 1)
        XCTAssertEqual(secondCount, 1)
        XCTAssertTrue(store.items.contains(where: { $0.id == ingested.item.item.id }))
        XCTAssertTrue(try coordinator.pendingStagedBlobs().isEmpty)
        XCTAssertEqual(transport.events().filter { $0 == "blob.presign" }.count, 1)
        XCTAssertEqual(transport.events().filter { $0 == "blob.upload" }.count, 1)
        XCTAssertEqual(transport.events().filter { $0 == "blob.commit" }.count, 1)
    }

    @MainActor
    func testShareExtensionComposerViewModelHandlesEmptySingleAndMultiPayloads() throws {
        let coordinator = try ShareIngestionCoordinator(containerBaseURL: containerBaseURL)
        let inbox = try coordinator.bridge.createFolder(name: "Mobile Inbox")
        _ = try coordinator.bridge.createFolder(name: "Secret Vault", isVault: true)

        let emptyVm = ShareExtensionComposerViewModel(coordinator: coordinator, initialPayloads: [])
        XCTAssertThrowsError(try emptyVm.saveAll()) { error in
            guard let wsError = error as? WorkspaceError, case .invalidInput = wsError else {
                XCTFail("Expected invalidInput, got \(error)")
                return
            }
        }

        let singleVm = ShareExtensionComposerViewModel(
            coordinator: coordinator,
            initialPayloads: [.url(URL(string: "https://typica.dev/ios")!, title: "Original", notes: nil)]
        )
        singleVm.titleOverride = "Custom iOS Clip"
        singleVm.notesOverride = "Captured from iPad Safari"
        singleVm.tagsInput = "ios, , safari , reading"
        singleVm.selectedFolderId = inbox.id

        let singleResults = try singleVm.saveAll()
        XCTAssertEqual(singleResults.count, 1)
        XCTAssertEqual(singleResults[0].item.item.title, "Custom iOS Clip")
        XCTAssertEqual(singleResults[0].item.item.folderId, inbox.id)
        XCTAssertEqual(Set(singleResults[0].item.tags.map(\.name)), Set(["ios", "safari", "reading"]))
        XCTAssertLessThan(singleVm.lastElapsedMs ?? 999.0, 100.0)

        let linkVm = LinkViewerViewModel()
        linkVm.load(contentInline: singleResults[0].item.item.contentInline ?? "", tags: [])
        XCTAssertEqual(linkVm.notesText, "Captured from iPad Safari")

        let batchVm = ShareExtensionComposerViewModel(
            coordinator: coordinator,
            initialPayloads: [
                .text("First shared snippet", title: "First"),
                .markdown("# Second Note\nBody", title: "Second"),
            ]
        )
        batchVm.titleOverride = "First Override"
        batchVm.notesOverride = "Ignored for multi-payload"
        batchVm.selectedFolderId = inbox.id
        let batchResults = try batchVm.saveAll()
        XCTAssertEqual(batchResults.count, 2)
        XCTAssertEqual(batchResults[0].item.item.title, "First Override")
        XCTAssertEqual(batchResults[1].item.item.title, "Second")
        XCTAssertTrue(batchVm.folders.contains(where: { $0.id == inbox.id }))
    }

    @MainActor
    func testShareExtensionItemLoaderHandlesNilContextTextFallbacksAndFileURLs() async throws {
        let nilContextLoaded = await ShareExtensionItemLoader.loadPayloads(from: nil as NSExtensionContext?)
        XCTAssertTrue(nilContextLoaded.isEmpty)

        let fallbackItem = NSExtensionItem()
        fallbackItem.attributedTitle = NSAttributedString(string: "iPhone Selection")
        fallbackItem.attributedContentText = NSAttributedString(string: "Selected paragraph on iOS")
        fallbackItem.attachments = nil

        let urlTextItem = NSExtensionItem()
        urlTextItem.attributedTitle = NSAttributedString(string: "Clipped URL")
        urlTextItem.attachments = [NSItemProvider(object: "https://typica.dev/mobile" as NSString)]

        let multilineTextItem = NSExtensionItem()
        multilineTextItem.attachments = [NSItemProvider(object: "https://typica.dev/a\nsecond line" as NSString)]

        let encodedNewlineURLItem = NSExtensionItem()
        encodedNewlineURLItem.attachments = [
            NSItemProvider(object: URL(string: "https://example.com/search?q=first%0Asecond")! as NSURL)
        ]

        let dualProvider = NSItemProvider()
        dualProvider.registerDataRepresentation(forTypeIdentifier: UTType.url.identifier, visibility: .all) { completion in
            completion(Data("https://typica.dev/a".utf8), nil)
            return nil
        }
        dualProvider.registerDataRepresentation(forTypeIdentifier: UTType.plainText.identifier, visibility: .all) { completion in
            completion(Data("https://typica.dev/a\nsecond line".utf8), nil)
            return nil
        }
        let dualMultilineItem = NSExtensionItem()
        dualMultilineItem.attachments = [dualProvider]

        let mdFileURL = containerBaseURL.appendingPathComponent("ipad-capture.md")
        try "# iPad Capture\n\nContent".write(to: mdFileURL, atomically: true, encoding: .utf8)
        let mdProvider = try XCTUnwrap(NSItemProvider(contentsOf: mdFileURL))
        let mdItem = NSExtensionItem()
        mdItem.attachments = [mdProvider]

        let loaded = await ShareExtensionItemLoader.loadPayloads(
            from: [fallbackItem, urlTextItem, multilineTextItem, encodedNewlineURLItem, dualMultilineItem, mdItem]
        )
        XCTAssertEqual(loaded.count, 6)

        if case .text(let body, let title) = loaded[0] {
            XCTAssertEqual(title, "iPhone Selection")
            XCTAssertEqual(body, "Selected paragraph on iOS")
        } else {
            XCTFail("Expected fallback text payload, got \(loaded[0])")
        }

        if case .url(let url, let title, _) = loaded[1] {
            XCTAssertEqual(url.absoluteString, "https://typica.dev/mobile")
            XCTAssertEqual(title, "Clipped URL")
        } else {
            XCTFail("Expected URL payload from single-line URL string, got \(loaded[1])")
        }

        if case .text(let body, _) = loaded[2] {
            XCTAssertTrue(body.contains("\nsecond line"))
        } else {
            XCTFail("Expected multiline text payload, got \(loaded[2])")
        }

        if case .url(let url, _, _) = loaded[3] {
            XCTAssertEqual(url.absoluteString, "https://example.com/search?q=first%0Asecond")
        } else {
            XCTFail("Expected URL payload preserving percent-encoded newline, got \(loaded[3])")
        }

        if case .text(let body, _) = loaded[4] {
            XCTAssertEqual(body, "https://typica.dev/a\nsecond line")
        } else {
            XCTFail("Expected dual-provider multiline text to fall back to .text, got \(loaded[4])")
        }

        if case .markdown(let body, _) = loaded[5] {
            XCTAssertTrue(body.contains("# iPad Capture"))
        } else {
            XCTFail("Expected markdown payload from file URL provider, got \(loaded[5])")
        }
    }
}

import CryptoKit
import Foundation
import SwiftUI
import UniformTypeIdentifiers
import XCTest
@testable import TypicaCore
@testable import TypicaShareExtension
@testable import TypicaViewers

private final class MockShareUploadTransport: ShareBlobUploadTransport, @unchecked Sendable {
    private let lock = NSLock()
    private var uploadedBytesBySha: [String: Data] = [:]
    private var committedShas: Set<String> = []

    func uploadedData(for sha256: String) -> Data? {
        lock.lock()
        defer { lock.unlock() }
        return uploadedBytesBySha[sha256]
    }

    func isCommitted(_ sha256: String) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return committedShas.contains(sha256)
    }

    func send(_ request: URLRequest, body: Data?) async throws -> (Data, HTTPURLResponse) {
        let url = request.url!
        let path = url.path
        if path == "/v1/blobs/presign" {
            let obj = try JSONSerialization.jsonObject(with: body ?? Data()) as? [String: Any]
            let sha = (obj?["sha256"] as? String) ?? ""
            let responseJson = "{\"exists\":false,\"method\":\"PUT\",\"upload_url\":\"\(url.scheme ?? "https")://\(url.host ?? "sync.example.com")/v1/blobs/upload/\(sha)\"}"
            return (Data(responseJson.utf8), HTTPURLResponse(url: url, statusCode: 200, httpVersion: nil, headerFields: nil)!)
        }
        if path.hasPrefix("/v1/blobs/upload/") {
            let sha = String(path.dropFirst("/v1/blobs/upload/".count))
            lock.withLock {
                uploadedBytesBySha[sha] = body ?? Data()
            }
            let responseJson = "{\"sha256\":\"\(sha)\",\"uploaded\":true}"
            return (Data(responseJson.utf8), HTTPURLResponse(url: url, statusCode: 201, httpVersion: nil, headerFields: nil)!)
        }
        if path == "/v1/blobs/commit" {
            let obj = try JSONSerialization.jsonObject(with: body ?? Data()) as? [String: Any]
            let sha = (obj?["sha256"] as? String) ?? ""
            lock.withLock {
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
        XCTAssertEqual(try coordinator.bridge.getCachedBlob(sha256: expectedImgSha), imageBytes)
        XCTAssertLessThan(imageResult.elapsedMilliseconds, 100.0)

        let audioBytes = Data("ID3audio-clip".utf8)
        let audioResult = try coordinator.ingest(
            .audio(data: audioBytes, filename: "voice.m4a", mimeType: "audio/m4a", notes: "Meeting memo"),
            folderId: inbox.id,
            tagNames: []
        )
        XCTAssertEqual(audioResult.item.item.kind, .audio)
        XCTAssertNotNil(audioResult.stagedBlob)
        XCTAssertLessThan(audioResult.elapsedMilliseconds, 100.0)

        let videoBytes = Data("ftypmp42video-clip".utf8)
        let videoResult = try coordinator.ingest(
            .video(data: videoBytes, filename: "demo.mp4", mimeType: "video/mp4", notes: "Screen capture"),
            folderId: inbox.id,
            tagNames: []
        )
        XCTAssertEqual(videoResult.item.item.kind, .video)
        XCTAssertNotNil(videoResult.stagedBlob)
        XCTAssertLessThan(videoResult.elapsedMilliseconds, 100.0)

        let pdfBytes = Data("%PDF-1.7\n1 0 obj\n".utf8)
        let fileResult = try coordinator.ingest(
            .file(data: pdfBytes, filename: "paper.pdf", mimeType: "application/pdf", notes: "Research PDF"),
            folderId: inbox.id,
            tagNames: ["papers"]
        )
        XCTAssertEqual(fileResult.item.item.kind, .file)
        XCTAssertNotNil(fileResult.stagedBlob)
        XCTAssertLessThan(fileResult.elapsedMilliseconds, 100.0)

        let storageLocations = TypicaWorkspaceBridge.defaultStorageLocations(appGroupOrSupportBase: containerBaseURL)
        let mainAppBridge = try TypicaWorkspaceBridge(
            databaseURL: storageLocations.databaseURL,
            blobsDirectoryURL: storageLocations.blobsDirectoryURL
        )
        XCTAssertGreaterThanOrEqual(try mainAppBridge.outboxPendingCount(), 7)
        XCTAssertNotNil(try mainAppBridge.getItem(id: urlResult.item.item.id))
        XCTAssertNotNil(try mainAppBridge.getItem(id: markdownResult.item.item.id))
        XCTAssertNotNil(try mainAppBridge.getItem(id: imageResult.item.item.id))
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
}

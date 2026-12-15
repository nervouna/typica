import CryptoKit
import Foundation
import PDFKit
import SwiftUI
import WebKit
import XCTest
@testable import TypicaCore
@testable import TypicaViewers

@MainActor
final class TypicaViewersTests: XCTestCase {
    func testJsonTreeBuilderAndViewModelFormatValidateAndJsonPath() throws {
        let rawJson = "{\"user\":{\"name\":\"Ada\",\"scores\":[10,20]},\"active\":true}"
        let nodes = try JsonTreeBuilder.build(from: rawJson)
        XCTAssertEqual(nodes.count, 1)

        let root = try XCTUnwrap(nodes.first)
        XCTAssertEqual(root.id, "$")
        XCTAssertEqual(root.valueKind, .object)
        XCTAssertEqual(root.children?.map(\.key), ["active", "user"])

        let userNode = try XCTUnwrap(root.children?.first(where: { $0.key == "user" }))
        XCTAssertEqual(userNode.id, "$.user")
        XCTAssertEqual(userNode.valueKind, .object)

        let scoresNode = try XCTUnwrap(userNode.children?.first(where: { $0.key == "scores" }))
        XCTAssertEqual(scoresNode.id, "$.user.scores")
        XCTAssertEqual(scoresNode.valueKind, .array)
        XCTAssertEqual(scoresNode.children?.count, 2)
        XCTAssertEqual(scoresNode.children?.first?.id, "$.user.scores[0]")
        XCTAssertEqual(scoresNode.children?.first?.rawScalar, "10")

        let vm = JsonViewerViewModel()
        vm.load(text: rawJson)
        XCTAssertTrue(vm.isValid)
        XCTAssertNil(vm.validationError)

        let formatted = try XCTUnwrap(vm.formatSource(rawJson, pretty: true))
        XCTAssertTrue(formatted.contains("\n"))
        let minified = try XCTUnwrap(vm.formatSource(formatted, pretty: false))
        XCTAssertFalse(minified.contains("\n"))

        vm.jsonPathQuery = "$.user.name"
        vm.evaluateQuery(on: rawJson)
        XCTAssertNil(vm.jsonPathError)
        XCTAssertTrue(vm.jsonPathResult.contains("Ada"))

        vm.load(text: "{invalid json")
        XCTAssertFalse(vm.isValid)
        XCTAssertNotNil(vm.validationError)
    }

    func testXmlTreeBuilderSvgDetectionAndXPathQuery() throws {
        let xml = "<catalog><book id=\"b1\"><title>Typica</title></book><book id=\"b2\"><title>Notes</title></book></catalog>"
        let root = try XmlTreeBuilder.build(from: xml)
        XCTAssertEqual(root.tag, "catalog")
        XCTAssertEqual(root.children?.count, 2)
        XCTAssertEqual(root.children?.first?.attributes["id"], "b1")
        XCTAssertEqual(root.children?.first?.children?.first?.text, "Typica")

        let vm = XmlViewerViewModel()
        vm.load(text: xml, mimeType: "application/xml")
        XCTAssertNil(vm.parseError)
        XCTAssertFalse(vm.isSvg)
        XCTAssertEqual(vm.mode, .tree)

        vm.xpathQuery = "//book[@id=\"b2\"]/title"
        vm.evaluateXPath(on: xml)
        XCTAssertNil(vm.xpathError)
        XCTAssertEqual(vm.xpathResults.count, 1)
        XCTAssertEqual(vm.xpathResults.first?.tag, "title")
        XCTAssertEqual(vm.xpathResults.first?.text, "Notes")

        let svg = "<svg width=\"120\" height=\"80\" xmlns=\"http://www.w3.org/2000/svg\"><rect width=\"100\" height=\"60\"/></svg>"
        vm.load(text: svg, mimeType: "image/svg+xml")
        XCTAssertTrue(vm.isSvg)
        XCTAssertEqual(vm.rootNode?.tag, "svg")
    }

    func testJsonlViewportPaginationSchemaAndFilterState() throws {
        let lines = (1...5).map { idx in
            "{\"id\":\(idx),\"name\":\"row-\(idx)\",\"group\":\"\(idx % 2 == 0 ? "even" : "odd")\"}"
        }.joined(separator: "\n")

        let vm = JsonlViewerViewModel(pageSize: 2)
        vm.loadInline(lines)
        XCTAssertNil(vm.errorMessage)
        XCTAssertEqual(vm.totalLines, 5)
        XCTAssertEqual(vm.matchedRows, 5)
        XCTAssertEqual(vm.totalPages, 3)
        XCTAssertEqual(vm.currentPage, 1)
        XCTAssertFalse(vm.canGoPrevious)
        XCTAssertTrue(vm.canGoNext)
        XCTAssertEqual(vm.rows.count, 2)
        XCTAssertEqual(vm.rows.first?.cells["id"], "1")

        vm.nextPage()
        XCTAssertEqual(vm.currentPage, 2)
        XCTAssertEqual(vm.offset, 2)
        XCTAssertEqual(vm.rows.count, 2)
        XCTAssertEqual(vm.rows.first?.cells["id"], "3")
        XCTAssertTrue(vm.canGoPrevious)
        XCTAssertTrue(vm.canGoNext)

        vm.nextPage()
        XCTAssertEqual(vm.currentPage, 3)
        XCTAssertEqual(vm.rows.count, 1)
        XCTAssertEqual(vm.rows.first?.cells["id"], "5")
        XCTAssertFalse(vm.canGoNext)

        vm.applyFilter(field: "group", op: .eq, value: "even", projectedFields: ["id", "name"])
        XCTAssertEqual(vm.offset, 0)
        XCTAssertEqual(vm.matchedRows, 2)
        XCTAssertEqual(vm.rows.count, 2)
        XCTAssertEqual(vm.rows.map { $0.cells["id"] }, ["2", "4"])
        XCTAssertNil(vm.rows.first?.cells["group"])

        let tempURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-jsonl-\(UUID().uuidString).jsonl")
        defer { try? FileManager.default.removeItem(at: tempURL) }
        try lines.write(to: tempURL, atomically: true, encoding: .utf8)

        let fileVm = JsonlViewerViewModel(pageSize: 2)
        fileVm.loadFile(path: tempURL.path)
        XCTAssertNil(fileVm.errorMessage)
        XCTAssertEqual(fileVm.totalLines, 5)
        XCTAssertEqual(fileVm.rows.count, 2)
        XCTAssertTrue(fileVm.columns.contains(where: { $0.name == "group" && $0.fieldType == "string" }))
    }

    func testSandboxedHtmlWebViewConfigurationDefaultsJavaScriptDisabled() {
        let sandbox = HtmlSandboxConfiguration()
        XCTAssertFalse(sandbox.javaScriptEnabled)
        XCTAssertFalse(sandbox.allowExternalNavigation)

        let defaultConfig = sandbox.makeWebViewConfiguration()
        XCTAssertFalse(defaultConfig.defaultWebpagePreferences.allowsContentJavaScript)
        XCTAssertFalse(defaultConfig.websiteDataStore.isPersistent)

        let vm = HtmlViewerViewModel()
        XCTAssertFalse(vm.javaScriptEnabled)
        XCTAssertFalse(vm.makeWebViewConfiguration().defaultWebpagePreferences.allowsContentJavaScript)

        vm.javaScriptEnabled = true
        XCTAssertTrue(vm.makeWebViewConfiguration().defaultWebpagePreferences.allowsContentJavaScript)

        XCTAssertFalse(sandbox.shouldAllowNavigation(url: URL(string: "https://example.com"), navigationType: .linkActivated))
        XCTAssertTrue(sandbox.shouldAllowNavigation(url: URL(string: "about:blank"), navigationType: .other))
    }

    func testLinkViewerViewModelMetadataTagsNotesAndSnapshot() throws {
        let payload = "{\"url\":\"https://example.com/article\",\"site_name\":\"Example\",\"description\":\"Deep dive\",\"notes\":\"Check [[item-123|Ref]]\",\"snapshot_html\":\"<article><h1>Cached</h1><p>Offline body</p></article>\"}"
        let vm = LinkViewerViewModel()
        vm.load(contentInline: payload, tags: ["reading", "swift"])

        XCTAssertEqual(vm.urlString, "https://example.com/article")
        XCTAssertEqual(vm.siteName, "Example")
        XCTAssertEqual(vm.descriptionText, "Deep dive")
        XCTAssertEqual(vm.notesText, "Check [[item-123|Ref]]")
        XCTAssertTrue(vm.hasOfflineSnapshot)
        XCTAssertEqual(vm.openableURL?.host, "example.com")
        XCTAssertEqual(vm.extractedLinks.map(\.targetId), ["item-123"])
        XCTAssertEqual(vm.tags, ["reading", "swift"])

        vm.addTag("architecture")
        XCTAssertEqual(vm.tags, ["reading", "swift", "architecture"])
        vm.removeTag("reading")
        XCTAssertEqual(vm.tags, ["swift", "architecture"])

        vm.notesText = "Updated notes"
        let serialized = vm.serializedContentInline()
        let reloaded = LinkViewerViewModel()
        reloaded.load(contentInline: serialized, tags: vm.tags)
        XCTAssertEqual(reloaded.urlString, "https://example.com/article")
        XCTAssertEqual(reloaded.notesText, "Updated notes")
        XCTAssertTrue(reloaded.hasOfflineSnapshot)

        let snapshotConfig = vm.makeSnapshotWebViewConfiguration()
        XCTAssertFalse(snapshotConfig.defaultWebpagePreferences.allowsContentJavaScript)
        XCTAssertFalse(snapshotConfig.websiteDataStore.isPersistent)
    }

    func testMediaAndFileViewModelsZoomTranscriptCsvAndBlobResolution() throws {
        let blobsURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-viewers-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: blobsURL) }

        let bridge = try TypicaWorkspaceBridge(inMemoryBlobsDirectoryURL: blobsURL)

        let imageCreated = try bridge.createItem(
            WorkspaceItemCreate(
                kind: .image,
                title: "Diagram",
                contentInline: "{\"caption\":\"Architecture\",\"alt\":\"Flowchart\",\"ocr_text\":\"SyncHub\"}"
            )
        )
        let imageVm = ImageViewerViewModel()
        imageVm.load(item: imageCreated.item, cachedBlobData: Data([0x89, 0x50, 0x4E, 0x47]))
        XCTAssertEqual(imageVm.caption, "Architecture")
        XCTAssertEqual(imageVm.altText, "Flowchart")
        XCTAssertEqual(imageVm.ocrText, "SyncHub")
        XCTAssertEqual(imageVm.zoomScale, 1.0, accuracy: 0.001)
        imageVm.zoomIn()
        XCTAssertGreaterThan(imageVm.zoomScale, 1.0)
        imageVm.resetZoom()
        XCTAssertEqual(imageVm.zoomScale, 1.0, accuracy: 0.001)
        imageVm.caption = "Updated Caption"
        XCTAssertTrue(imageVm.serializedContentInline().contains("Updated Caption"))

        let audioCreated = try bridge.createItem(
            WorkspaceItemCreate(
                kind: .audio,
                title: "Voice Memo",
                contentInline: "{\"url\":\"https://cdn.example.com/memo.m4a\",\"transcript\":\"[00:05] Intro\\n[01:15] Summary\",\"notes\":\"Team sync\"}"
            )
        )
        let mediaVm = MediaPlayerViewModel(kind: .audio)
        mediaVm.load(item: audioCreated.item, bridge: bridge)
        XCTAssertEqual(mediaVm.mediaURL?.absoluteString, "https://cdn.example.com/memo.m4a")
        XCTAssertEqual(mediaVm.segments.count, 2)
        XCTAssertEqual(mediaVm.segments[0].timestampSeconds, 5.0, accuracy: 0.001)
        XCTAssertEqual(mediaVm.segments[1].timestampSeconds, 75.0, accuracy: 0.001)
        mediaVm.seek(toSeconds: 82.0)
        XCTAssertEqual(mediaVm.currentTimeSeconds, 82.0, accuracy: 0.001)
        mediaVm.insertTimestampAtCurrentTime()
        XCTAssertTrue(mediaVm.transcriptText.contains("[01:22]"))

        let csvText = "name,role,score\n\"Ada, Lovelace\",engineer,99\nBob,researcher,88"
        let csvData = try XCTUnwrap(csvText.data(using: .utf8))
        let fileCreated = try bridge.createItem(
            WorkspaceItemCreate(
                kind: .file,
                title: "metrics.csv",
                contentInline: "{\"filename\":\"metrics.csv\",\"notes\":\"Q1 results\"}"
            )
        )
        let fileVm = FileViewerViewModel()
        fileVm.load(item: fileCreated.item, cachedBlobData: csvData, mimeTypeOverride: "text/csv")
        XCTAssertEqual(fileVm.previewKind, .csv)
        XCTAssertEqual(fileVm.csvData?.headers, ["name", "role", "score"])
        XCTAssertEqual(fileVm.csvData?.rows.count, 2)
        XCTAssertEqual(fileVm.csvData?.rows.first?.first, "Ada, Lovelace")
        XCTAssertEqual(fileVm.notesText, "Q1 results")

        let pdfItem = try bridge.createItem(
            WorkspaceItemCreate(
                kind: .file,
                title: "paper.pdf",
                contentInline: ""
            )
        )
        fileVm.load(item: pdfItem.item, cachedBlobData: Data("%PDF-1.4".utf8), mimeTypeOverride: "application/pdf")
        XCTAssertEqual(fileVm.previewKind, .pdf)
        XCTAssertNotNil(fileVm.localFileURL)
    }

    func testFileBackedJsonlFilterAndCachedBlobMediaAndViewerRouterCoverage() throws {
        let blobsURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-blob-viewers-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: blobsURL) }

        let bridge = try TypicaWorkspaceBridge(inMemoryBlobsDirectoryURL: blobsURL)

        let payloadBytes = Data("ID3fakeaudio".utf8)
        let sha = SHA256.hash(data: payloadBytes).map { String(format: "%02x", $0) }.joined()
        try bridge.putCachedBlob(expectedSha256: sha, bytes: payloadBytes, pinned: false)
        let fetched = try bridge.getCachedBlob(sha256: sha)
        XCTAssertEqual(fetched, payloadBytes)

        let jsonlLines = (1...12).map { idx in
            "{\"id\":\(idx),\"env\":\"\(idx % 3 == 0 ? "prod" : "dev")\"}"
        }.joined(separator: "\n")
        let tempJsonl = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-filter-\(UUID().uuidString).jsonl")
        defer { try? FileManager.default.removeItem(at: tempJsonl) }
        try jsonlLines.write(to: tempJsonl, atomically: true, encoding: .utf8)

        let jsonlVm = JsonlViewerViewModel(pageSize: 2)
        jsonlVm.loadFile(path: tempJsonl.path)
        jsonlVm.applyFilter(field: "env", op: .eq, value: "prod", projectedFields: ["id"])
        XCTAssertNil(jsonlVm.errorMessage)
        XCTAssertEqual(jsonlVm.matchedRows, 4)
        XCTAssertEqual(jsonlVm.rows.map { $0.cells["id"] }, ["3", "6"])
        jsonlVm.nextPage()
        XCTAssertEqual(jsonlVm.rows.map { $0.cells["id"] }, ["9", "12"])

        let xmlVm = XmlViewerViewModel()
        let svgConfig = xmlVm.makeSvgWebViewConfiguration()
        XCTAssertFalse(svgConfig.defaultWebpagePreferences.allowsContentJavaScript)
        XCTAssertFalse(svgConfig.websiteDataStore.isPersistent)

        let viewerKinds: [ItemKind] = [.json, .jsonl, .xml, .html, .link, .image, .audio, .video, .file]
        for kind in viewerKinds {
            let created = try bridge.createItem(
                WorkspaceItemCreate(
                    kind: kind,
                    title: "Sample \(kind.rawValue)",
                    contentInline: "{}"
                )
            )
            let router = TypicaViewerRouterView(
                detail: created,
                contentDraft: .constant(created.item.contentInline ?? ""),
                bridge: bridge,
                theme: .fallbackLight
            )
            _ = router.body
        }
    }

    func testMediaPlayerPreservesStreamingURLWhenCachedBlobActive() throws {
        let blobsURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-media-cache-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: blobsURL) }

        let bridge = try TypicaWorkspaceBridge(inMemoryBlobsDirectoryURL: blobsURL)
        let bytes = Data("ID3cachedaudio".utf8)
        let sha = SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined()
        try bridge.putCachedBlob(expectedSha256: sha, bytes: bytes, pinned: false)

        let audioItem = WorkspaceItem(
            id: "audio-cached-1",
            kind: .audio,
            mimeType: "audio/mpeg",
            title: "Cached Audio",
            contentInline: "{\"url\":\"https://cdn.example.com/audio.mp3\",\"transcript\":\"[00:01] Start\",\"notes\":\"Initial\"}",
            blobSha256: sha
        )

        let audioVm = MediaPlayerViewModel(kind: .audio)
        audioVm.load(item: audioItem, bridge: bridge)
        XCTAssertTrue(audioVm.isUsingLocalCache)
        XCTAssertEqual(audioVm.playbackURL?.isFileURL, true)
        XCTAssertEqual(audioVm.mediaURL, audioVm.playbackURL)
        XCTAssertEqual(audioVm.sourceURL?.absoluteString, "https://cdn.example.com/audio.mp3")

        audioVm.notesText = "Edited notes"
        audioVm.transcriptText = "[00:01] Start\n[00:10] End"
        let serializedAudioData = try XCTUnwrap(audioVm.serializedContentInline().data(using: .utf8))
        let serializedAudioDict = try XCTUnwrap(JSONSerialization.jsonObject(with: serializedAudioData) as? [String: Any])
        XCTAssertEqual(serializedAudioDict["url"] as? String, "https://cdn.example.com/audio.mp3")
        XCTAssertEqual(serializedAudioDict["notes"] as? String, "Edited notes")
        XCTAssertEqual(serializedAudioDict["transcript"] as? String, "[00:01] Start\n[00:10] End")

        let videoItem = WorkspaceItem(
            id: "video-cached-1",
            kind: .video,
            mimeType: "video/mp4",
            title: "Cached Video",
            contentInline: "{\"stream_url\":\"https://cdn.example.com/video.mp4\",\"notes\":\"Clip\"}",
            blobSha256: sha
        )

        let videoVm = MediaPlayerViewModel(kind: .video)
        videoVm.load(item: videoItem, bridge: bridge)
        XCTAssertTrue(videoVm.isUsingLocalCache)
        XCTAssertEqual(videoVm.playbackURL?.isFileURL, true)
        XCTAssertEqual(videoVm.sourceURL?.absoluteString, "https://cdn.example.com/video.mp4")

        videoVm.notesText = "Updated clip"
        let serializedVideoData = try XCTUnwrap(videoVm.serializedContentInline().data(using: .utf8))
        let serializedVideoDict = try XCTUnwrap(JSONSerialization.jsonObject(with: serializedVideoData) as? [String: Any])
        XCTAssertEqual(serializedVideoDict["stream_url"] as? String, "https://cdn.example.com/video.mp4")
        XCTAssertNil(serializedVideoDict["url"])
        XCTAssertEqual(serializedVideoDict["notes"] as? String, "Updated clip")
    }

    func testJsonlInlineRecomputesColumnsWhenSourceChanges() {
        let vm = JsonlViewerViewModel(pageSize: 10)
        vm.loadInline("{\"a\":1}")
        XCTAssertEqual(vm.columns.map(\.name), ["a"])
        XCTAssertEqual(vm.displayedColumns, ["a"])
        XCTAssertEqual(vm.rows.first?.cells["a"], "1")

        vm.updateInlineText("{\"b\":2}")
        XCTAssertEqual(vm.columns.map(\.name), ["b"])
        XCTAssertEqual(vm.displayedColumns, ["b"])
        XCTAssertEqual(vm.rows.first?.cells["b"], "2")

        vm.loadInline("{\"c\":3,\"d\":4}")
        XCTAssertEqual(vm.columns.map(\.name), ["c", "d"])
        XCTAssertEqual(vm.displayedColumns, ["c", "d"])

        vm.loadInline("")
        XCTAssertTrue(vm.columns.isEmpty)
        XCTAssertTrue(vm.rows.isEmpty)
    }

    func testPdfCoordinatorRefreshesDocumentWhenDataChanges() throws {
        let doc1 = PDFDocument()
        doc1.insert(PDFPage(), at: 0)
        let data1 = try XCTUnwrap(doc1.dataRepresentation())

        let doc2 = PDFDocument()
        doc2.insert(PDFPage(), at: 0)
        doc2.insert(PDFPage(), at: 1)
        let data2 = try XCTUnwrap(doc2.dataRepresentation())

        let coordinator = PdfDocumentCoordinator()
        let pdfView = PDFView()

        XCTAssertTrue(coordinator.shouldReload(for: data1))
        coordinator.updateDocument(in: pdfView, data: data1)
        XCTAssertEqual(pdfView.document?.pageCount, 1)
        XCTAssertFalse(coordinator.shouldReload(for: data1))

        XCTAssertTrue(coordinator.shouldReload(for: data2))
        coordinator.updateDocument(in: pdfView, data: data2)
        XCTAssertEqual(pdfView.document?.pageCount, 2)
        XCTAssertFalse(coordinator.shouldReload(for: data2))
    }
}

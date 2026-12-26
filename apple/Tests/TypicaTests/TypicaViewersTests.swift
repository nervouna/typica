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

    #if os(macOS)
    func testDocumentReadingFramesGiveThePreviewSpaceAtWideAndCompactSizes() {
        let wide = DocumentReadingFrames(size: CGSize(width: 840, height: 650))
        XCTAssertGreaterThan(wide.preview.width, 540)
        XCTAssertEqual(wide.preview.height, 650)
        XCTAssertEqual(wide.inspector.maxX, 840)
        XCTAssertEqual(wide.preview.minY, wide.inspector.minY)
        XCTAssertGreaterThan(wide.inspector.minX, wide.preview.maxX)

        let compact = DocumentReadingFrames(size: CGSize(width: 360, height: 400))
        XCTAssertEqual(compact.preview.width, 360)
        XCTAssertGreaterThan(compact.preview.height, 240)
        XCTAssertEqual(compact.inspector.width, 360)
        XCTAssertEqual(compact.inspector.maxY, 400)
        XCTAssertGreaterThan(compact.inspector.minY, compact.preview.maxY)

        let short = DocumentReadingFrames(size: CGSize(width: 360, height: 130))
        XCTAssertGreaterThan(short.preview.height, 0)
        XCTAssertGreaterThan(short.inspector.height, 0)
    }

    func testCachedPdfAndMissingAttachmentKeepDraftsAndFileMetadataIndependent() throws {
        let document = PDFDocument()
        document.insert(PDFPage(), at: 0)
        document.insert(PDFPage(), at: 1)
        let bytes = try XCTUnwrap(document.dataRepresentation())
        let sha = SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined()
        let blobDirectory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: blobDirectory) }
        let bridge = try TypicaWorkspaceBridge(inMemoryBlobsDirectoryURL: blobDirectory)
        try bridge.putCachedBlob(expectedSha256: sha, bytes: bytes, pinned: false)

        let first = WorkspaceItem(
            id: UUID().uuidString,
            kind: .file,
            mimeType: "application/pdf",
            title: "Reader.pdf",
            contentInline: #"{"filename":"Reader.pdf","notes":"旧 notes","metadata":{"pages":2}}"#,
            blobSha256: sha
        )
        let second = WorkspaceItem(
            id: UUID().uuidString,
            kind: .file,
            mimeType: "application/octet-stream",
            title: "Missing",
            contentInline: #"{"notes":"第二份 notes"}"#
        )
        let draft = DocumentDraftSession()
        let file = FileViewerViewModel()
        let firstSource = try XCTUnwrap(first.contentInline)
        draft.load(item: first, source: firstSource)
        let firstSession = try XCTUnwrap(draft.token)
        file.load(item: first, cachedBlobData: try bridge.getCachedBlob(sha256: sha), contentOverride: firstSource)
        let fileURL = try XCTUnwrap(file.localFileURL)
        defer { try? FileManager.default.removeItem(at: fileURL) }
        let pdf = PDFView()
        let coordinator = PdfDocumentCoordinator()
        coordinator.updateDocument(in: pdf, data: try XCTUnwrap(file.fileData))
        XCTAssertEqual(pdf.document?.pageCount, 2)
        XCTAssertEqual(file.filename, "Reader.pdf")
        XCTAssertEqual(file.byteSize, bytes.count)
        XCTAssertEqual(draft.source, firstSource)

        let edited = try XCTUnwrap(draft.edit(token: firstSession, source: firstSource) {
            file.notesText = "修改 Reader 📝"
            return file.serializedContentInline()
        })
        let payload = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(edited.utf8)) as? [String: Any])
        XCTAssertEqual(payload["notes"] as? String, "修改 Reader 📝")
        XCTAssertEqual((payload["metadata"] as? [String: Int])?["pages"], 2)
        XCTAssertEqual(payload["filename"] as? String, "Reader.pdf")

        let secondSource = try XCTUnwrap(second.contentInline)
        draft.load(item: second, source: secondSource)
        file.load(item: second, cachedBlobData: nil, contentOverride: secondSource)
        coordinator.updateDocument(in: pdf, data: file.fileData)
        XCTAssertNil(pdf.document)
        XCTAssertNil(file.localFileURL)
        XCTAssertNil(file.textPreview)
        XCTAssertNil(file.csvData)
        XCTAssertEqual(file.notesText, "第二份 notes")
        XCTAssertNil(draft.edit(token: firstSession, source: secondSource) {
            XCTFail("A stale editor cannot update a new attachment")
            return edited
        })
        XCTAssertEqual(draft.source, secondSource)
        draft.load(item: first, source: firstSource)
        XCTAssertNil(draft.edit(token: firstSession, source: firstSource) {
            XCTFail("Reopening an attachment cannot reactivate the old editor")
            return edited
        })
    }

    func testCorruptPDFHasAnUnavailableStateAndNoDownloadAction() throws {
        let item = WorkspaceItem(
            id: UUID().uuidString,
            kind: .file,
            mimeType: "application/pdf",
            title: "Reader.pdf",
            contentInline: #"{"filename":"Reader.pdf","notes":"保留 notes"}"#,
            blobSha256: "pdf"
        )
        let file = FileViewerViewModel()
        file.load(item: item, cachedBlobData: nil)
        XCTAssertTrue(file.canDownloadBlob)
        XCTAssertFalse(file.hasInvalidPDF)

        file.load(item: item, cachedBlobData: nil, contentOverride: "旧版 plain notes")
        XCTAssertEqual(file.notesText, "旧版 plain notes")
        XCTAssertNil(file.localFileURL)
        XCTAssertTrue(file.canDownloadBlob)

        let truncated = Data("%PDF-1.4".utf8)
        file.load(item: item, cachedBlobData: truncated)
        let temporaryURL = try XCTUnwrap(file.localFileURL)
        defer { try? FileManager.default.removeItem(at: temporaryURL) }
        XCTAssertTrue(file.hasInvalidPDF)
        XCTAssertNil(file.pdfDocument)
        XCTAssertFalse(file.canDownloadBlob)
        XCTAssertEqual(file.notesText, "保留 notes")

        let valid = PDFDocument()
        valid.insert(PDFPage(), at: 0)
        let bytes = try XCTUnwrap(valid.dataRepresentation())
        file.load(item: item, cachedBlobData: bytes)
        let prepared = try XCTUnwrap(file.pdfDocument)
        XCTAssertEqual(prepared.pageCount, 1)
        XCTAssertFalse(file.hasInvalidPDF)

        file.load(item: item, cachedBlobData: bytes, contentOverride: #"{"notes":"更新 notes"}"#)
        XCTAssertTrue(file.pdfDocument === prepared)
        XCTAssertEqual(file.notesText, "更新 notes")

        valid.insert(PDFPage(), at: 1)
        file.load(item: item, cachedBlobData: try XCTUnwrap(valid.dataRepresentation()))
        XCTAssertFalse(file.pdfDocument === prepared)
        XCTAssertEqual(file.pdfDocument?.pageCount, 2)
    }

    func testProtectedFileDoesNotPreviewNotesOrCacheBytes() {
        let id = UUID().uuidString
        let file = FileViewerViewModel()
        let attachment = WorkspaceItem(
            id: id,
            kind: .file,
            mimeType: "application/pdf",
            title: "Vault.pdf",
            contentInline: "私人 vault notes",
            blobSha256: "encrypted",
            encryptionMode: .e2eeV1
        )
        let temp = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-blob-preview")
            .appendingPathComponent(id + ".pdf")
        defer { try? FileManager.default.removeItem(at: temp) }

        for cache in [nil, Data("opaque cache".utf8)] {
            file.load(item: attachment, cachedBlobData: cache)
            XCTAssertEqual(file.notesText, "私人 vault notes")
            XCTAssertNil(file.fileData)
            XCTAssertNil(file.localFileURL)
            XCTAssertNil(file.pdfDocument)
            XCTAssertFalse(file.hasInvalidPDF)
            XCTAssertFalse(file.canDownloadBlob)
            XCTAssertFalse(FileManager.default.fileExists(atPath: temp.path))
        }

        let locked = WorkspaceItem(
            id: id,
            kind: .file,
            mimeType: "application/pdf",
            title: "Vault.pdf",
            contentInline: attachment.contentInline,
            blobSha256: attachment.blobSha256,
            encryptionMode: .e2eeV1,
            decryptionLocked: true
        )
        file.load(item: locked, cachedBlobData: nil)
        XCTAssertTrue(file.notesText.isEmpty)
        XCTAssertNil(file.fileData)
        XCTAssertNil(file.localFileURL)
        XCTAssertFalse(file.canDownloadBlob)
        XCTAssertFalse(FileManager.default.fileExists(atPath: temp.path))
    }

    func testProtectedMediaKeepsUnlockedSidecarWithoutLoadingAssets() async throws {
        let bytes = Data("opaque media".utf8)
        let sha = SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined()
        let blobDirectory = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: blobDirectory) }
        let bridge = try TypicaWorkspaceBridge(inMemoryBlobsDirectoryURL: blobDirectory)
        try bridge.putCachedBlob(expectedSha256: sha, bytes: bytes, pinned: false)

        let id = UUID().uuidString
        let item = WorkspaceItem(
            id: id,
            kind: .audio,
            mimeType: "audio/mpeg",
            title: "Vault audio",
            contentInline: "{\"url\":\"https://example.invalid/vault.mp3\",\"notes\":\"保密 notes\",\"transcript\":\"[00:07] 私人 chapter\"}",
            blobSha256: sha,
            encryptionMode: .e2eeV1
        )
        let temp = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-blob-preview")
            .appendingPathComponent(id + ".mp3")
        defer { try? FileManager.default.removeItem(at: temp) }

        let media = MediaPlayerViewModel(kind: .audio)
        media.load(item: item, bridge: bridge)
        await media.fetchMediaBlob(item: item) {
            XCTFail("A protected media item cannot start a download")
            return Data()
        }
        XCTAssertNil(media.playbackURL)
        XCTAssertNil(media.posterImageData)
        XCTAssertFalse(media.isUsingLocalCache)
        XCTAssertFalse(FileManager.default.fileExists(atPath: temp.path))
        XCTAssertEqual(media.notesText, "保密 notes")
        XCTAssertEqual(media.segments.first?.text, "私人 chapter")
        XCTAssertEqual(media.sourceURL?.absoluteString, "https://example.invalid/vault.mp3")

        let locked = WorkspaceItem(
            id: id,
            kind: .audio,
            mimeType: "audio/mpeg",
            title: item.title,
            contentInline: item.contentInline,
            blobSha256: sha,
            encryptionMode: .e2eeV1,
            decryptionLocked: true
        )
        media.load(item: locked, bridge: bridge)
        XCTAssertNil(media.sourceURL)
        XCTAssertNil(media.playbackURL)
        XCTAssertTrue(media.notesText.isEmpty)
        XCTAssertTrue(media.transcriptText.isEmpty)
        XCTAssertTrue(media.segments.isEmpty)
    }

    func testMediaSelectionRejectsStaleFetchesAndResetsTransientState() async throws {
        let first = WorkspaceItem(
            id: "old-media",
            kind: .audio,
            mimeType: "audio/mpeg",
            title: "First",
            contentInline: "{\"stream_url\":\"https://example.invalid/old.mp3\",\"notes\":\"旧 note\",\"transcript\":\"[00:07] Chapter\"}",
            blobSha256: "old"
        )
        let second = WorkspaceItem(
            id: "new-media",
            kind: .audio,
            mimeType: "audio/mpeg",
            title: "Second",
            contentInline: #"{"notes":"新 note","duration":9}"#
        )
        let model = MediaPlayerViewModel(kind: .audio)
        model.load(item: first, bridge: nil)
        model.seek(toSeconds: 7)
        model.isPlaying = true
        model.playbackRate = 2
        await model.fetchMediaBlob(item: first) {
            model.load(item: second, bridge: nil)
            return Data("stale audio".utf8)
        }
        await model.fetchMediaBlob(item: first) {
            XCTFail("A stale download action cannot start a transfer")
            return Data()
        }

        XCTAssertNil(model.sourceURL)
        XCTAssertNil(model.playbackURL)
        XCTAssertFalse(model.isUsingLocalCache)
        XCTAssertFalse(model.isFetchingMediaBlob)
        XCTAssertEqual(model.currentTimeSeconds, 0)
        XCTAssertEqual(model.durationSeconds, 9)
        XCTAssertFalse(model.isPlaying)
        XCTAssertEqual(model.playbackRate, 1)
        XCTAssertEqual(model.notesText, "新 note")
        XCTAssertEqual(model.transcriptText, "")
        XCTAssertTrue(model.segments.isEmpty)

        model.load(item: first, bridge: nil)
        await model.fetchMediaBlob(item: first) {
            model.invalidateMediaSelection()
            model.load(item: first, bridge: nil)
            return Data("earlier playback".utf8)
        }
        XCTAssertFalse(model.isUsingLocalCache)
        XCTAssertEqual(model.playbackURL, model.sourceURL)
        XCTAssertEqual(model.segments.first?.timestampSeconds, 7)
    }

    func testMediaPlaybackDetachesAndRejectsOldObserverUpdates() throws {
        let playback = MacMediaPlayback()
        let first = try XCTUnwrap(URL(string: "file:///typica-tests/audio.m4a"))
        let second = try XCTUnwrap(URL(string: "file:///typica-tests/video.mp4"))
        playback.replace(with: first)
        let previous = try XCTUnwrap(playback.player)
        XCTAssertEqual(previous.rate, 0)
        playback.updateTime(3, from: previous)
        XCTAssertEqual(playback.currentTime, 3)

        playback.replace(with: second)
        let current = try XCTUnwrap(playback.player)
        XCTAssertNil(previous.currentItem)
        XCTAssertEqual(previous.rate, 0)
        XCTAssertEqual(current.rate, 0)
        playback.updateTime(55, from: previous)
        playback.seek(to: 17, in: previous)
        playback.togglePlayback(previous)
        XCTAssertEqual(playback.currentTime, 0)
        XCTAssertEqual(previous.rate, 0)
        XCTAssertEqual(current.rate, 0)

        playback.detach()
        XCTAssertNil(current.currentItem)
        XCTAssertEqual(current.rate, 0)
        playback.updateTime(55, from: current)
        XCTAssertEqual(playback.currentTime, 0)
        XCTAssertNil(playback.player)
    }
    #endif

    func testExternalSourceTextReloadAndLoopPreventionForMediaAndFileViewers() throws {
        let blobsURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-external-draft-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: blobsURL) }

        let bridge = try TypicaWorkspaceBridge(inMemoryBlobsDirectoryURL: blobsURL)

        let mediaItem = WorkspaceItem(
            id: "media-sync-1",
            kind: .audio,
            mimeType: "audio/mpeg",
            title: "Sync Audio",
            contentInline: "{\"notes\":\"Initial\",\"transcript\":\"[00:01] Intro\",\"url\":\"https://cdn.example.com/a.mp3\"}"
        )
        var mediaDraft = mediaItem.contentInline ?? ""
        let mediaVm = MediaPlayerViewModel(kind: .audio)
        let mediaSync = ViewerDraftSyncCoordinator()
        mediaVm.load(item: mediaItem, bridge: bridge, contentOverride: mediaDraft)
        mediaSync.recordLoadedBaseline(mediaVm.serializedContentInline())

        let initialCompactMediaDraft = mediaDraft
        mediaSync.pushModelDraft(mediaVm.serializedContentInline(), into: &mediaDraft)
        XCTAssertEqual(mediaDraft, initialCompactMediaDraft)

        mediaVm.notesText = "Local edit"
        mediaSync.pushModelDraft(mediaVm.serializedContentInline(), into: &mediaDraft)
        XCTAssertFalse(mediaSync.shouldReloadForSourceTextChange(mediaDraft))

        mediaDraft = "{\"notes\":\"Remote sync\",\"transcript\":\"[00:05] Synced\",\"url\":\"https://cdn.example.com/b.mp3\"}"
        XCTAssertTrue(mediaSync.shouldReloadForSourceTextChange(mediaDraft))
        mediaVm.load(item: mediaItem, bridge: bridge, contentOverride: mediaDraft)
        mediaSync.recordLoadedBaseline(mediaVm.serializedContentInline())
        XCTAssertEqual(mediaVm.notesText, "Remote sync")
        XCTAssertEqual(mediaVm.transcriptText, "[00:05] Synced")
        XCTAssertEqual(mediaVm.segments.first?.timestampSeconds, 5.0)
        XCTAssertEqual(mediaVm.sourceURL?.absoluteString, "https://cdn.example.com/b.mp3")

        mediaVm.notesText = "Pending local"
        mediaSync.pushModelDraft(mediaVm.serializedContentInline(), into: &mediaDraft)
        mediaDraft = "{\"notes\":\"Overwritten before onChange\"}"
        XCTAssertTrue(mediaSync.shouldReloadForSourceTextChange(mediaDraft))

        let csvData = Data("name,score\nAda,99\n".utf8)
        let fileItem = WorkspaceItem(
            id: "file-sync-1",
            kind: .file,
            mimeType: "text/csv",
            title: "report.csv",
            contentInline: "{\"filename\":\"report.csv\",\"notes\":\"V1\"}"
        )
        var fileDraft = fileItem.contentInline ?? ""
        let fileVm = FileViewerViewModel()
        let fileSync = ViewerDraftSyncCoordinator()
        fileVm.load(item: fileItem, cachedBlobData: csvData, contentOverride: fileDraft)
        fileSync.recordLoadedBaseline(fileVm.serializedContentInline())

        let initialCompactFileDraft = fileDraft
        fileSync.pushModelDraft(fileVm.serializedContentInline(), into: &fileDraft)
        XCTAssertEqual(fileDraft, initialCompactFileDraft)

        fileVm.notesText = "Local file note"
        fileSync.pushModelDraft(fileVm.serializedContentInline(), into: &fileDraft)
        XCTAssertFalse(fileSync.shouldReloadForSourceTextChange(fileDraft))

        fileDraft = "{\"filename\":\"report-v2.csv\",\"notes\":\"Synced file note\"}"
        XCTAssertTrue(fileSync.shouldReloadForSourceTextChange(fileDraft))
        fileVm.load(item: fileItem, cachedBlobData: csvData, contentOverride: fileDraft)
        fileSync.recordLoadedBaseline(fileVm.serializedContentInline())
        XCTAssertEqual(fileVm.filename, "report-v2.csv")
        XCTAssertEqual(fileVm.notesText, "Synced file note")

        _ = AVMediaPlayerView(
            item: mediaItem,
            sourceText: .constant(mediaDraft),
            bridge: bridge,
            theme: .fallbackLight
        )
        _ = FileViewerView(
            item: fileItem,
            sourceText: .constant(fileDraft),
            bridge: bridge,
            theme: .fallbackLight
        )
    }

    func testBlobBackedJsonlSourceModeIsReadOnlyAndReflectsBlobViewport() throws {
        let blobsURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-jsonl-blob-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: blobsURL) }

        let bridge = try TypicaWorkspaceBridge(inMemoryBlobsDirectoryURL: blobsURL)
        let blobLines = [
            "{\"id\":1,\"name\":\"alpha\"}",
            "{\"id\":2,\"name\":\"beta\"}",
            "{\"id\":3,\"name\":\"gamma\"}"
        ].joined(separator: "\n")
        let blobBytes = Data(blobLines.utf8)
        let sha = SHA256.hash(data: blobBytes).map { String(format: "%02x", $0) }.joined()
        try bridge.putCachedBlob(expectedSha256: sha, bytes: blobBytes, pinned: false)

        let blobItem = WorkspaceItem(
            id: "jsonl-blob-1",
            kind: .jsonl,
            mimeType: "application/x-ndjson",
            title: "events.jsonl",
            contentInline: "",
            blobSha256: sha
        )
        let cachedURL = try XCTUnwrap(
            BlobTempFileStore.writeCachedFile(
                data: blobBytes,
                itemId: blobItem.id,
                preferredExtension: "jsonl"
            )
        )
        defer { try? FileManager.default.removeItem(at: cachedURL) }

        let vm = JsonlViewerViewModel(pageSize: 2)
        vm.loadFile(path: cachedURL.path)
        XCTAssertTrue(vm.isFileBacked)
        XCTAssertFalse(vm.isSourceEditable)
        XCTAssertTrue(vm.viewportSourceText.contains("alpha"))
        XCTAssertTrue(vm.viewportSourceText.contains("beta"))
        XCTAssertFalse(vm.viewportSourceText.contains("gamma"))

        vm.nextPage()
        XCTAssertTrue(vm.viewportSourceText.contains("gamma"))
        XCTAssertFalse(vm.viewportSourceText.contains("alpha"))

        vm.loadInline("{\"id\":10}")
        XCTAssertFalse(vm.isFileBacked)
        XCTAssertTrue(vm.isSourceEditable)
        XCTAssertTrue(vm.viewportSourceText.contains("\"id\":10"))

        _ = JsonlViewerView(
            item: blobItem,
            sourceText: .constant(""),
            bridge: bridge,
            theme: .fallbackLight
        )
    }

    func testFileBackedJsonlAlignsNestedObjectHeadersWithFlattenedCells() throws {
        let lines = [
            "{\"id\":1,\"user\":{\"name\":\"Ada\",\"role\":\"admin\"},\"meta\":{\"region\":\"us\"}}",
            "{\"id\":2,\"user\":{\"name\":\"Bob\",\"role\":\"editor\"}}",
            "{\"id\":3,\"user\":{\"name\":\"Cara\"},\"meta\":{\"region\":\"eu\",\"tier\":\"pro\"}}"
        ].joined(separator: "\n")

        let tempURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-nested-\(UUID().uuidString).jsonl")
        defer { try? FileManager.default.removeItem(at: tempURL) }
        try lines.write(to: tempURL, atomically: true, encoding: .utf8)

        let vm = JsonlViewerViewModel(pageSize: 2)
        vm.loadFile(path: tempURL.path)
        XCTAssertNil(vm.errorMessage)
        XCTAssertEqual(vm.displayedColumns, ["id", "meta.region", "meta.tier", "user.name", "user.role"])
        XCTAssertEqual(vm.rows.count, 2)
        XCTAssertEqual(vm.rows[0].cells["id"], "1")
        XCTAssertEqual(vm.rows[0].cells["user.name"], "Ada")
        XCTAssertEqual(vm.rows[0].cells["user.role"], "admin")
        XCTAssertEqual(vm.rows[0].cells["meta.region"], "us")
        XCTAssertEqual(vm.rows[1].cells["user.name"], "Bob")
        XCTAssertEqual(vm.rows[1].cells["user.role"], "editor")

        for row in vm.rows {
            for key in row.cells.keys {
                XCTAssertTrue(vm.displayedColumns.contains(key))
            }
        }

        vm.nextPage()
        XCTAssertEqual(vm.rows.count, 1)
        XCTAssertEqual(vm.rows[0].cells["id"], "3")
        XCTAssertEqual(vm.rows[0].cells["user.name"], "Cara")
        XCTAssertEqual(vm.rows[0].cells["meta.region"], "eu")
        XCTAssertEqual(vm.rows[0].cells["meta.tier"], "pro")

        vm.applyFilter(field: "user.role", op: .eq, value: "admin", projectedFields: ["id", "user.name"])
        XCTAssertNil(vm.errorMessage)
        XCTAssertEqual(vm.matchedRows, 1)
        XCTAssertEqual(vm.displayedColumns, ["id", "user.name"])
        XCTAssertEqual(vm.rows.first?.cells["id"], "1")
        XCTAssertEqual(vm.rows.first?.cells["user.name"], "Ada")
    }

    func testMediaViewerPosterThumbnailFetchCacheAndNonBlockingColdStart() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_thumb_viewer")
        defer { server.stop() }

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-poster-viewer-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let dbURL = tempDir.appendingPathComponent("workspace.db", isDirectory: false)
        let blobsURL = tempDir.appendingPathComponent("blobs", isDirectory: true)
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        try bridge.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_thumb_viewer",
                deviceId: "apple-viewer"
            )
        )

        let videoBytes = Data("ftypmp42poster-video-bytes".utf8)
        let videoSha = SHA256.hash(data: videoBytes).map { String(format: "%02x", $0) }.joined()
        let posterPngBytes = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x01])
        server.putBlob(sha256: videoSha, bytes: videoBytes, mimeType: "video/mp4")
        server.putThumbnail(sha256: videoSha, bytes: posterPngBytes, mimeType: "image/png")

        _ = server.seedItem(
            id: "poster-video-1",
            kind: "video",
            mimeType: "video/mp4",
            title: "Poster Video",
            contentInline: "{\"notes\":\"Streamed video\"}",
            blobSha256: videoSha
        )
        _ = try bridge.pullNow()
        let videoCreated = try XCTUnwrap(try bridge.getItem(id: "poster-video-1"))
        try bridge.setLastOpenItemId(videoCreated.item.id)
        XCTAssertNil(try bridge.getCachedBlob(sha256: videoSha))

        let coldStart = try TypicaWorkspaceBridge.openAndColdStart(
            databaseURL: dbURL,
            blobsDirectoryURL: blobsURL,
            recentLimit: 20
        )
        try coldStart.bridge.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_thumb_viewer",
                deviceId: "apple-viewer"
            )
        )
        XCTAssertLessThan(coldStart.timing.elapsedMilliseconds, 80.0)
        XCTAssertEqual(server.requestCount(method: "GET", path: "/v1/blobs/\(videoSha)/thumb"), 0)
        XCTAssertEqual(server.requestCount(method: "GET", path: "/v1/blobs/\(videoSha)"), 0)

        let mediaVm = MediaPlayerViewModel(kind: .video)
        mediaVm.load(item: videoCreated.item, bridge: coldStart.bridge)
        XCTAssertNil(mediaVm.posterImageData)
        XCTAssertEqual(server.requestCount(method: "GET", path: "/v1/blobs/\(videoSha)/thumb"), 0)

        await mediaVm.loadPosterThumbnail(item: videoCreated.item, bridge: coldStart.bridge)
        XCTAssertEqual(mediaVm.posterImageData, posterPngBytes)
        XCTAssertFalse(mediaVm.isPosterFromLocalCache)
        XCTAssertEqual(server.requestCount(method: "GET", path: "/v1/blobs/\(videoSha)/thumb"), 1)

        let secondMediaVm = MediaPlayerViewModel(kind: .video)
        secondMediaVm.load(item: videoCreated.item, bridge: coldStart.bridge)
        await secondMediaVm.loadPosterThumbnail(item: videoCreated.item, bridge: coldStart.bridge)
        XCTAssertEqual(secondMediaVm.posterImageData, posterPngBytes)
        XCTAssertTrue(secondMediaVm.isPosterFromLocalCache)
        XCTAssertEqual(server.requestCount(method: "GET", path: "/v1/blobs/\(videoSha)/thumb"), 1)

        await mediaVm.fetchMediaBlob(item: videoCreated.item, bridge: coldStart.bridge)
        XCTAssertTrue(mediaVm.isUsingLocalCache)
        XCTAssertEqual(mediaVm.playbackURL?.isFileURL, true)
        XCTAssertEqual(server.requestCount(method: "GET", path: "/v1/blobs/\(videoSha)"), 1)

        let imageBytes = Data([0x89, 0x50, 0x4E, 0x47, 0xAA, 0xBB])
        let imageSha = SHA256.hash(data: imageBytes).map { String(format: "%02x", $0) }.joined()
        let imageThumbBytes = Data([0x52, 0x49, 0x46, 0x46, 0xCC, 0xDD])
        server.putBlob(sha256: imageSha, bytes: imageBytes, mimeType: "image/png")
        server.putThumbnail(sha256: imageSha, bytes: imageThumbBytes, mimeType: "image/webp")

        let imageItem = WorkspaceItem(
            id: "remote-image-thumb-1",
            kind: .image,
            mimeType: "image/png",
            title: "Remote Image",
            contentInline: "{\"caption\":\"Poster test\"}",
            blobSha256: imageSha
        )
        let imageVm = ImageViewerViewModel()
        imageVm.load(item: imageItem, cachedBlobData: nil)
        XCTAssertNil(imageVm.thumbnailData)
        XCTAssertEqual(server.requestCount(method: "GET", path: "/v1/blobs/\(imageSha)/thumb"), 0)

        await imageVm.loadThumbnail(item: imageItem, bridge: coldStart.bridge)
        XCTAssertEqual(imageVm.thumbnailData, imageThumbBytes)
        XCTAssertFalse(imageVm.isThumbnailFromLocalCache)
        XCTAssertEqual(server.requestCount(method: "GET", path: "/v1/blobs/\(imageSha)/thumb"), 1)

        await imageVm.fetchFullImage(item: imageItem, bridge: coldStart.bridge, pinned: false)
        XCTAssertEqual(imageVm.imageData, imageBytes)
        XCTAssertEqual(server.requestCount(method: "GET", path: "/v1/blobs/\(imageSha)"), 1)

        _ = AVMediaPlayerView(
            item: videoCreated.item,
            sourceText: .constant(videoCreated.item.contentInline ?? ""),
            bridge: coldStart.bridge,
            theme: .fallbackLight
        )
        _ = ImageViewerView(
            item: imageItem,
            sourceText: .constant(imageItem.contentInline ?? ""),
            bridge: coldStart.bridge,
            theme: .fallbackLight
        )
    }
}

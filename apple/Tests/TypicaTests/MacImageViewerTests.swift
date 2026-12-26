#if os(macOS)
import CryptoKit
import ImageIO
import SwiftUI
import XCTest
import TypicaCore
@testable import TypicaViewers

private struct PreviewObserver: ViewModifier {
    let model: ImageViewerViewModel
    let ready: () -> Void

    func body(content: Content) -> some View {
        content.onChange(of: model.preview?.size, initial: true) { _, size in
            if size != nil {
                ready()
            }
        }
    }
}

@MainActor
final class MacImageViewerTests: XCTestCase {
    private func photo(_ id: String, blob: String? = nil, locked: Bool = false, encrypted: Bool = false) -> WorkspaceItem {
        WorkspaceItem(
            id: id, kind: .image, mimeType: "image/png", title: "Photo",
            blobSha256: blob, encryptionMode: encrypted ? .e2eeV1 : .none, decryptionLocked: locked
        )
    }

    private func png(width: Int = 16, height: Int = 9) throws -> Data {
        let data = NSMutableData()
        let context = try XCTUnwrap(CGContext(
            data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ))
        let destination = try XCTUnwrap(CGImageDestinationCreateWithData(data, "public.png" as CFString, 1, nil))
        CGImageDestinationAddImage(destination, try XCTUnwrap(context.makeImage()), nil)
        XCTAssertTrue(CGImageDestinationFinalize(destination))
        return data as Data
    }

    func testColdStartRecoversClearedPreviewWithoutReselection() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let database = directory.appendingPathComponent("workspace.db")
        let blobs = directory.appendingPathComponent("blobs")
        let raw = #"{"caption":"Restored","extra":5}"#
        do {
            let bridge = try TypicaWorkspaceBridge(databaseURL: database, blobsDirectoryURL: blobs)
            let sha = try bridge.registerLocalBlob(mimeType: "image/png", bytes: png())
            let detail = try bridge.createItem(
                WorkspaceItemCreate(kind: .image, title: "Restored photo", contentInline: raw),
                blobSha256: sha,
                mimeType: "image/png"
            )
            try bridge.setLastOpenItemId(detail.item.id)
        }
        let cold = try TypicaWorkspaceBridge.openAndColdStart(databaseURL: database, blobsDirectoryURL: blobs)
        let item = try XCTUnwrap(cold.timing.snapshot.lastOpenItem?.item)
        let model = ImageViewerViewModel()
        let ready = expectation(description: "Cached image rendered after session reset")
        let draft = Binding<String>(get: { item.contentInline ?? "" }, set: { _ in XCTFail("Unexpected edit") })
        let viewer = MacImageViewer(
            item: item, sourceText: draft, bridge: cold.bridge, theme: .fallbackLight, model: model
        )
        var firstSession: UUID?
        let observer = PreviewObserver(model: model) {
            if firstSession == nil {
                firstSession = model.session
                model.clear()
            } else {
                ready.fulfill()
            }
        }
        let hosting = NSHostingView(rootView: viewer.modifier(observer))
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 700, height: 480),
            styleMask: .borderless, backing: .buffered, defer: true
        )
        window.contentView = hosting
        hosting.layoutSubtreeIfNeeded()
        wait(for: [ready], timeout: 3)
        XCTAssertTrue(model.matches(item))
        XCTAssertEqual(model.rawDraft, raw)
        XCTAssertEqual(model.preview?.size, CGSize(width: 16, height: 9))
        XCTAssertNotNil(firstSession)
        XCTAssertNotEqual(model.session, firstSession)
        let detached = expectation(description: "Viewer disappeared")
        withObservationTracking {
            _ = model.session
        } onChange: {
            detached.fulfill()
        }
        window.contentView = nil
        wait(for: [detached], timeout: 3)
        XCTAssertFalse(model.matches(item))
        XCTAssertNil(model.preview)
    }

    func testFitAndScrollExtentsAcrossReadingSizes() {
        for size in [CGSize(width: 1619, height: 971), CGSize(width: 540, height: 960)] {
            for space in [CGSize(width: 840, height: 560), CGSize(width: 290, height: 435), CGSize(width: 104, height: 74)] {
                let fit = ImageCanvasLayout(image: size, available: space, zoom: 1)
                XCTAssertGreaterThan(fit.viewport.height, 0)
                XCTAssertLessThanOrEqual(fit.viewport.height, space.height)
                XCTAssertEqual(fit.content, fit.viewport)
                XCTAssertEqual(fit.image.width / fit.image.height, size.width / size.height, accuracy: 0.0001)
                XCTAssertTrue(fit.image.width == space.width || fit.image.height == fit.viewport.height)
                let zoom = ImageCanvasLayout(image: size, available: space, zoom: 4)
                XCTAssertEqual(zoom.viewport, fit.viewport)
                XCTAssertEqual(zoom.image.width, fit.image.width * 4)
                XCTAssertEqual(zoom.image.height, fit.image.height * 4)
                XCTAssertEqual(zoom.content.width, max(zoom.image.width, fit.viewport.width))
                XCTAssertEqual(zoom.content.height, max(zoom.image.height, fit.viewport.height))
            }
        }
    }

    func testZoomAccumulatesAndMetadataEditsDoNotResetPreview() async throws {
        let bytes = try png()
        let model = ImageViewerViewModel()
        let a = photo("a")
        let raw = " {\"caption\":\"One\",\"alt_text\":\"Sky\",\"ocr\":\"Blue\",\"blob_url\":\"https://example.org/a\",\"extra\":{\"n\":5}} "
        model.load(item: a, cachedBlobData: nil, contentOverride: raw)
        let session = model.session
        await model.loadPreview(session: session) {
            await MacImageLoader.shared.decode(bytes)
        }
        let preview = try XCTUnwrap(model.preview)
        XCTAssertEqual(model.serializedContentInline(), raw)
        model.zoomIn()
        model.magnify(by: 2)
        model.magnify(by: 1.5)
        XCTAssertEqual(model.zoomScale, 3.75)
        let edited = try XCTUnwrap(model.edit(\.caption, value: "Two", session: session, source: raw))
        let result = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(edited.utf8)) as? [String: Any])
        XCTAssertEqual(result["extra"] as? [String: Int], ["n": 5])
        XCTAssertEqual(result["alt_text"] as? String, "Sky")
        XCTAssertEqual(result["ocr"] as? String, "Blue")
        XCTAssertEqual(result["caption"] as? String, "Two")
        XCTAssertEqual(result["blob_url"] as? String, "https://example.org/a")
        model.load(item: a, cachedBlobData: nil, contentOverride: edited)
        XCTAssertEqual(model.session, session)
        XCTAssertTrue(model.preview?.image === preview.image)
        XCTAssertEqual(model.zoomScale, 3.75)
        model.resetZoom()
        XCTAssertEqual(model.zoomScale, 1)
        model.load(item: photo("b"), cachedBlobData: nil, contentOverride: edited)
        XCTAssertNil(model.edit(\.altText, value: "Wrong", session: session, source: edited))
        XCTAssertNil(model.edit(\.ocrText, value: "Wrong", session: model.session, source: raw))
        XCTAssertEqual(model.serializedContentInline(), edited)
        XCTAssertNil(model.preview)
    }

    func testCaptionCanReturnToEmptyAndPlainTextIsNotRewrittenOnLoad() throws {
        let model = ImageViewerViewModel()
        for raw in ["", "Plain note", #"{"caption":"Old","alt_text":"Sky","ocr":"Blue","extra":true}"#] {
            model.load(item: photo("a"), cachedBlobData: nil, contentOverride: raw)
            let session = model.session
            let original = model.caption
            XCTAssertEqual(model.serializedContentInline(), raw)
            let one = try XCTUnwrap(model.edit(\.caption, value: "1", session: session, source: raw))
            let two = try XCTUnwrap(model.edit(\.caption, value: "12", session: session, source: one))
            let restored = try XCTUnwrap(model.edit(\.caption, value: original, session: session, source: two))
            XCTAssertEqual(restored, raw)
            let alt = try XCTUnwrap(model.edit(\.altText, value: "Morning", session: session, source: restored))
            let text = try XCTUnwrap(model.edit(\.ocrText, value: "Moon", session: session, source: alt))
            model.load(item: photo("a"), cachedBlobData: nil, contentOverride: text)
            XCTAssertEqual(model.caption, original)
            XCTAssertEqual(model.altText, "Morning")
            XCTAssertEqual(model.ocrText, "Moon")
        }
    }

    func testLegacyImageTextClearsWithoutRewritingNonStringPrimaryFields() throws {
        let model = ImageViewerViewModel()
        let raw = #"{"alt":null,"alt_text":"Sky","ocr_text":null,"ocr":"Blue","extra":5}"#
        model.load(item: photo("a"), cachedBlobData: nil, contentOverride: raw)
        XCTAssertEqual(model.altText, "Sky")
        XCTAssertEqual(model.ocrText, "Blue")
        XCTAssertEqual(model.serializedContentInline(), raw)
        let session = model.session
        let note = try XCTUnwrap(model.edit(\.caption, value: "Day", session: session, source: raw))
        let changed = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(note.utf8)) as? [String: Any])
        XCTAssertTrue(changed["alt"] is NSNull)
        XCTAssertTrue(changed["ocr_text"] is NSNull)
        XCTAssertEqual(changed["alt_text"] as? String, "Sky")
        XCTAssertEqual(changed["ocr"] as? String, "Blue")
        let alt = try XCTUnwrap(model.edit(\.altText, value: "", session: session, source: note))
        let cleared = try XCTUnwrap(model.edit(\.ocrText, value: "", session: session, source: alt))
        let result = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(cleared.utf8)) as? [String: Any])
        XCTAssertTrue(result["alt"] is NSNull)
        XCTAssertTrue(result["ocr_text"] is NSNull)
        XCTAssertEqual(result["alt_text"] as? String, "")
        XCTAssertEqual(result["ocr"] as? String, "")
        XCTAssertEqual(result["extra"] as? Int, 5)
        model.load(item: photo("a"), cachedBlobData: nil, contentOverride: cleared)
        XCTAssertEqual(model.altText, "")
        XCTAssertEqual(model.ocrText, "")
        XCTAssertEqual(model.caption, "Day")
    }

    func testImageTextPrefersEmptyPrimaryStringAndSkipsNonStringPrimary() throws {
        let model = ImageViewerViewModel()
        let raw = #"{"alt":"","alt_text":"Legacy","ocr_text":42,"ocr":"Blue"}"#
        model.load(item: photo("a"), cachedBlobData: nil, contentOverride: raw)
        XCTAssertEqual(model.altText, "")
        XCTAssertEqual(model.ocrText, "Blue")
        let session = model.session
        let alt = try XCTUnwrap(model.edit(\.altText, value: "Sky", session: session, source: raw))
        let text = try XCTUnwrap(model.edit(\.ocrText, value: "Red", session: session, source: alt))
        let result = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any])
        XCTAssertEqual(result["alt"] as? String, "Sky")
        XCTAssertEqual(result["alt_text"] as? String, "Legacy")
        XCTAssertEqual(result["ocr_text"] as? Int, 42)
        XCTAssertEqual(result["ocr"] as? String, "Red")
    }

    func testFailedFullDownloadPreservesThumbnail() async throws {
        let model = ImageViewerViewModel()
        let bytes = try png()
        model.load(item: photo("a", blob: "first"), cachedBlobData: nil)
        await model.loadPreview(session: model.session) {
            await MacImageLoader.shared.decode(bytes, thumbnail: true)
        }
        await model.loadPreview(session: model.session, download: true) { nil }
        XCTAssertTrue(model.downloadFailed)
        XCTAssertEqual(model.preview?.thumbnail, true)
        await model.loadPreview(session: model.session, download: true) {
            await MacImageLoader.shared.decode(bytes)
        }
        XCTAssertFalse(model.downloadFailed)
        XCTAssertEqual(model.preview?.thumbnail, false)
    }

    func testDelayedResultAndFailureCannotCrossItemsOrLock() async throws {
        let bytes = try png()
        let model = ImageViewerViewModel()
        let a = photo("a")
        let b = photo("b")
        model.load(item: a, cachedBlobData: nil)
        let first = model.session
        await model.loadPreview(session: first) {
            model.load(item: b, cachedBlobData: nil)
            return await MacImageLoader.shared.decode(bytes)
        }
        XCTAssertNil(model.preview)
        await model.loadPreview(session: model.session, download: true) {
            model.load(item: a, cachedBlobData: nil)
            return nil
        }
        XCTAssertFalse(model.downloadFailed)
        XCTAssertNotEqual(model.session, first)
        for locked in [photo("a", locked: true), photo("a", encrypted: true)] {
            model.load(item: a, cachedBlobData: nil, contentOverride: "Old")
            let active = model.session
            await model.loadPreview(session: active) {
                model.load(item: locked, cachedBlobData: bytes, contentOverride: "Private")
                return await MacImageLoader.shared.decode(bytes)
            }
            XCTAssertNil(model.preview)
            XCTAssertNil(model.imageData)
            if locked.decryptionLocked {
                XCTAssertEqual(model.caption, "")
            } else {
                XCTAssertEqual(model.caption, "Private")
                let note = model.edit(\.caption, value: "Revised", session: model.session, source: "Private")
                XCTAssertTrue(note?.contains("Revised") == true)
            }
            XCTAssertNil(model.edit(\.caption, value: "Wrong", session: active, source: "Old"))
            await model.loadPreview(session: model.session) {
                XCTFail("Locked previews cannot start")
                return nil
            }
        }
    }

    func testReplacedMediaAndLateDownloadAfterRelock() async throws {
        let bytes = try png()
        let model = ImageViewerViewModel()
        let a = photo("a", blob: "first")
        let replacement = photo("a", blob: "second")
        model.load(item: a, cachedBlobData: nil)
        await model.loadPreview(session: model.session) {
            model.load(item: replacement, cachedBlobData: nil)
            return await MacImageLoader.shared.decode(bytes)
        }
        XCTAssertNil(model.preview)
        let oldURL = "{\"url\":\"https://example.org/old\"}"
        let newURL = "{\"url\":\"https://example.org/updated\"}"
        model.load(item: a, cachedBlobData: nil, contentOverride: oldURL)
        await model.loadPreview(session: model.session) {
            model.load(item: a, cachedBlobData: nil, contentOverride: newURL)
            return await MacImageLoader.shared.decode(bytes)
        }
        XCTAssertNil(model.preview)
        await model.loadPreview(session: model.session, download: true) {
            model.load(item: self.photo("a", blob: "first", locked: true), cachedBlobData: nil)
            model.load(item: a, cachedBlobData: nil, contentOverride: newURL)
            return await MacImageLoader.shared.decode(bytes)
        }
        XCTAssertNil(model.preview)
        XCTAssertFalse(model.isFetchingFullImage)
    }

    func testCachePNGCorruptionMissingAndDownsampling() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let bridge = try TypicaWorkspaceBridge(inMemoryBlobsDirectoryURL: directory)
        let bytes = try png()
        let sha = SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined()
        try bridge.putCachedBlob(expectedSha256: sha, bytes: bytes)
        let loader = MacImageLoader.shared
        let cached = await loader.preview(sha: sha, bridge: bridge, url: nil)
        XCTAssertEqual(cached?.image.width, 16)
        XCTAssertEqual(cached?.image.height, 9)
        XCTAssertEqual(cached?.thumbnail, false)
        let corrupt = await loader.decode(bytes.prefix(16))
        XCTAssertNil(corrupt)
        let absent = await loader.preview(sha: nil, bridge: bridge, url: nil)
        XCTAssertNil(absent)
        let large = await loader.decode(try png(width: 8200, height: 8))
        XCTAssertLessThanOrEqual(try XCTUnwrap(large).image.width, 4096)
    }
}
#endif

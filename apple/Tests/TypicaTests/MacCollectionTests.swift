#if os(macOS)
import CryptoKit
import Foundation
import XCTest
@testable import TypicaCore
@testable import TypicaShareExtension
@testable import TypicaUI

@MainActor
final class MacCollectionTests: XCTestCase {
    private func withWorkspace(
        _ body: @MainActor (URL, TypicaWorkspaceStore, WorkspaceLayoutState, WorkspaceCommandDispatcher) async throws -> Void
    ) async throws {
        let base = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: base) }
        let locations = TypicaWorkspaceBridge.defaultStorageLocations(appGroupOrSupportBase: base)
        let bridge = try TypicaWorkspaceBridge(
            databaseURL: locations.databaseURL,
            blobsDirectoryURL: locations.blobsDirectoryURL
        )
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()
        let layout = WorkspaceLayoutState()
        let dispatcher = WorkspaceCommandDispatcher(store: store, layout: layout)
        try await body(base, store, layout, dispatcher)
    }

    private func assertSaveRejected(
        file: StaticString = #filePath,
        line: UInt = #line,
        _ save: @MainActor () async throws -> Void
    ) async {
        do {
            try await save()
            XCTFail("Expected collection to be rejected", file: file, line: line)
        } catch {
            return
        }
    }

    func testLinkUsesCurrentFolderAndExplicitTagsAndCommitsTheDraft() async throws {
        try await withWorkspace { _, store, layout, dispatcher in
            let folder = try store.createFolder(name: "Trial")
            dispatcher.selectFolder(folder.id)
            let note = try store.createItem(title: "Note", content: "Original")
            layout.editorContentDraft = "Edited"
            let session = try XCTUnwrap(dispatcher.beginCollection())
            XCTAssertEqual(session.folderId, folder.id)
            session.link = " https://example.org/reading "
            session.title = " Reading "
            session.tags = "trial, reading， 灵感,,， "
            session.linkNotes = "  Read again tomorrow.\n灵感  "
            let result = try await dispatcher.saveCollection(session)
            XCTAssertEqual(result.item.item.kind, .link)
            XCTAssertEqual(result.item.item.title, "Reading")
            XCTAssertEqual(result.item.item.folderId, folder.id)
            XCTAssertEqual(Set(result.item.tags.map(\.name)), ["trial", "reading", "灵感"])
            let content = try XCTUnwrap(result.item.item.contentInline)
            let link = try JSONDecoder().decode([String: String].self, from: Data(content.utf8))
            XCTAssertEqual(link["url"], "https://example.org/reading")
            XCTAssertEqual(link["notes"], session.linkNotes)
            XCTAssertEqual(try store.bridge.getItem(id: note.item.id)?.item.contentInline, "Edited")
            XCTAssertTrue(result.opened)
            XCTAssertEqual(store.syncStatus.outboxPending, try store.bridge.outboxPendingCount())
            XCTAssertEqual(layout.selectedItemId, result.item.item.id)
            await assertSaveRejected { _ = try await dispatcher.saveCollection(session) }
            XCTAssertEqual(store.items.count, 2)
        }
    }

    func testLinkPreviewUsesTheParsedHostAndRejectsInvalidLinks() {
        let session = MacCollectionSession(destination: .root)
        session.link = " https://lookalike.example@actual.example:8443/lookalike.example?q=secret "
        XCTAssertEqual(session.linkHost, "actual.example")
        for invalid in ["file:///tmp/file", "https://", "https://exa mple.org", "https://example.org/%zz",
                        "https://example.org%2fother.test"] {
            session.link = invalid
            XCTAssertNil(session.linkHost, invalid)
            XCTAssertThrowsError(try session.payloadForSave(), invalid)
        }
    }

    func testLinkPreviewAndPayloadPreserveInterpretedDestinations() throws {
        let session = MacCollectionSession(destination: .root)
        let longPath = String(repeating: "reading/", count: 80)
        let samples = [
            ("https://%65xample.org/", "example.org"),
            ("http://[fe80::1%25en0]/", "[fe80::1%en0]"),
            ("HTTPS://reader:reading@%65xample.org:8443/\(longPath)a%2Fb?q=%252f%26%3D#section", "example.org"),
            ("https://xn--bcher-kva.example/%E8%B3%87%E6%96%99?q=%E9%9B%AA", "xn--bcher-kva.example"),
            ("https://b%C3%BCcher.example/%E8%B3%87%E6%96%99?q=%E9%9B%AA", "bücher.example"),
        ]
        for (destination, host) in samples {
            session.link = " \(destination) "
            XCTAssertEqual(session.linkHost, host, destination)
            guard case .url(let url, _, _) = try? session.payloadForSave() else {
                XCTFail("Expected a link payload for \(destination)")
                continue
            }
            XCTAssertEqual(url.absoluteString, destination)
        }
    }

    func testLinkSavePreservesPreviewDestinationInTheWorkspace() async throws {
        try await withWorkspace { _, _, _, dispatcher in
            let samples = [
                ("https://%65xample.org/", "example.org", "https://%65xample.org/"),
                ("http://[fe80::1%25en0]/", "[fe80::1%en0]", "http://[fe80::1%25en0]/"),
                (
                    "https://bücher.example/資料%2F試讀?q=%252F雪",
                    "bücher.example",
                    "https://b%C3%BCcher.example/%E8%B3%87%E6%96%99%2F%E8%A9%A6%E8%AE%80?q=%252F%E9%9B%AA"
                ),
            ]
            for (input, host, destination) in samples {
                let session = try XCTUnwrap(dispatcher.beginCollection())
                session.link = input
                XCTAssertEqual(session.linkHost, host)
                let result = try await dispatcher.saveCollection(session)
                let content = try XCTUnwrap(result.item.item.contentInline)
                let link = try JSONDecoder().decode([String: String].self, from: Data(content.utf8))
                XCTAssertEqual(link["url"], destination)
            }
        }
    }

    func testLinkPreviewAndPayloadRejectInvalidAuthoritiesAndEscapes() {
        let session = MacCollectionSession(destination: .root)
        let samples = [
            "https://a%2Fb.example/",
            "https://a%5Cb.example/",
            "https://a%40b.example/",
            "https://a%3Ab.example/",
            "https://a%09b.example/",
            "https://a%00b.example/",
            "https://a%C2%A0b.example/",
            "https://a%252Fb.example/",
            "https://example.org:/",
            "https://example.org:0/",
            "https://example.org:65536/",
            "https://reader@other@actual.example/",
            "https://example..org/",
            "http://[not-an-ip]/",
            "http://[fe80::1%25]/",
            "http://[fe80::1%25en%2F0]/",
            "https://bücher.example/資料?q=%2",
        ]
        for destination in samples {
            session.link = destination
            XCTAssertNil(session.linkHost, destination)
            XCTAssertThrowsError(try session.payloadForSave(), destination)
        }
    }

    func testOlderReadCannotReplaceANewerConfirmedFile() async throws {
        try await withWorkspace { base, store, layout, dispatcher in
            let session = try XCTUnwrap(dispatcher.beginCollection())
            session.source = .file
            let older = ShareIngestionPayload.file(data: Data([1]), filename: "old.bin", mimeType: "application/octet-stream", notes: nil)
            let newer = ShareIngestionPayload.file(data: Data([2]), filename: "new.bin", mimeType: "application/octet-stream", notes: nil)
            await session.loadFile(base.appendingPathComponent("old.bin"), store: store, layout: layout) { _ in
                await session.loadFile(base.appendingPathComponent("new.bin"), store: store, layout: layout) { _ in newer }
                return older
            }
            XCTAssertEqual(session.filePayload, newer)
            let result = try await dispatcher.saveCollection(session)
            XCTAssertEqual(result.item.item.title, "new.bin")
        }
    }

    func testSwitchingSourcesRejectsThePendingReadAndRepeatedSave() async throws {
        try await withWorkspace { base, store, layout, dispatcher in
            let session = try XCTUnwrap(dispatcher.beginCollection())
            session.source = .file
            session.title = "Draft title"
            session.tags = "draft"
            await session.loadFile(base, store: store, layout: layout) { _ in
                XCTAssertTrue(session.isReadingFile)
                await self.assertSaveRejected { _ = try await dispatcher.saveCollection(session) }
                await self.assertSaveRejected { _ = try await dispatcher.saveCollection(session) }
                session.source = .link
                session.source = .file
                return .file(data: Data([1]), filename: "discard.bin", mimeType: "application/octet-stream", notes: nil)
            }
            XCTAssertNil(session.filePayload)
            XCTAssertEqual(session.title, "Draft title")
            XCTAssertEqual(session.tags, "draft")
            await assertSaveRejected { _ = try await dispatcher.saveCollection(session) }
            XCTAssertTrue(store.items.isEmpty)
        }
    }

    func testCancelledPickerCannotDeliverAFileOrSaveWhileOpen() async throws {
        try await withWorkspace { base, store, layout, dispatcher in
            let session = try XCTUnwrap(dispatcher.beginCollection())
            session.source = .file
            let original = ShareIngestionPayload.file(data: Data([1]), filename: "confirmed.bin", mimeType: "application/octet-stream", notes: nil)
            await session.loadFile(base, store: store, layout: layout) { _ in original }
            let picker = try XCTUnwrap(session.beginFilePicker(store: store, layout: layout))
            await assertSaveRejected { _ = try await dispatcher.saveCollection(session) }
            session.cancelFilePicker(picker)
            session.finishFilePicker(
                picker, result: .success([base.appendingPathComponent("unconfirmed.bin")]), store: store, layout: layout
            )
            XCTAssertNil(session.fileRead)
            XCTAssertEqual(session.filePayload, original)
            let saved = try await dispatcher.saveCollection(session)
            XCTAssertEqual(saved.item.item.title, "confirmed.bin")
        }
    }

    func testCancelledReadCannotInstallItsPayload() async throws {
        try await withWorkspace { base, store, layout, dispatcher in
            let session = try XCTUnwrap(dispatcher.beginCollection())
            session.source = .file
            var task: Task<Void, Never>?
            var finish: CheckedContinuation<Void, Never>?
            await withCheckedContinuation { started in
                task = Task { @MainActor in
                    await session.loadFile(base, store: store, layout: layout) { _ in
                        await withCheckedContinuation { continuation in
                            finish = continuation
                            started.resume()
                        }
                        return .file(data: Data([1]), filename: "discard.bin", mimeType: "application/octet-stream", notes: nil)
                    }
                }
            }
            let read = try XCTUnwrap(task)
            read.cancel()
            finish?.resume()
            await read.value
            XCTAssertFalse(session.isReadingFile)
            XCTAssertNil(session.filePayload)
            await assertSaveRejected { _ = try await dispatcher.saveCollection(session) }
        }
    }

    func testImageAndFileAreReadableFromReopenedWorkspaceAfterSourceRemoval() async throws {
        try await withWorkspace { base, store, layout, dispatcher in
            let longName = String(repeating: "long-name-", count: 20) + "资料.pdf"
            let samples: [(String, Data, ItemKind, String)] = [
                ("photo.png", try XCTUnwrap(Data(base64Encoded:
                    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScLbtAAAAABJRU5ErkJggg=="
                )), .image, "caption"),
                (longName, Data("%PDF-1.4\nSample".utf8), .file, "notes"),
                ("audio.mp3", Data([1, 2, 3]), .audio, "notes"),
                ("clip.mp4", Data([4, 5, 6]), .video, "notes"),
            ]
            for (filename, bytes, kind, noteKey) in samples {
                let source = base.appendingPathComponent(filename)
                try bytes.write(to: source)
                let session = try XCTUnwrap(dispatcher.beginCollection())
                session.source = .file
                await session.loadFile(source, store: store, layout: layout)
                let preview = try XCTUnwrap(session.confirmedFile)
                XCTAssertEqual(preview.filename, filename)
                XCTAssertEqual(preview.byteSize, bytes.count)
                XCTAssertTrue(preview.allowsNotes)
                if kind == .image {
                    XCTAssertNotNil(preview.thumbnail)
                }
                let note = "  A thought\n中文  "
                session.fileNotes = note
                session.source = .link
                session.linkNotes = "Link thought"
                session.source = .file
                let result = try await dispatcher.saveCollection(session)
                XCTAssertEqual(result.item.item.kind, kind)
                XCTAssertEqual(result.item.item.title, filename)
                try FileManager.default.removeItem(at: source)
                let reopened = try TypicaWorkspaceBridge(
                    databaseURL: XCTUnwrap(store.bridge.databaseURL),
                    blobsDirectoryURL: store.bridge.blobsDirectoryURL
                )
                let item = try XCTUnwrap(reopened.getItem(id: result.item.item.id))
                let content = try XCTUnwrap(item.item.contentInline)
                let metadata = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(content.utf8)) as? [String: Any])
                XCTAssertEqual(metadata[noteKey] as? String, note)
                let sha = try XCTUnwrap(item.item.blobSha256)
                XCTAssertEqual(try reopened.getCachedBlob(sha256: sha), bytes)
            }
            XCTAssertEqual(try ShareIngestionCoordinator.pendingStagedBlobs(containerBaseURL: base).count, 4)
        }
    }

    func testInlineTextStaysByteFaithfulAndDoesNotOfferNotes() async throws {
        try await withWorkspace { base, store, layout, dispatcher in
            let bytes = Data("\u{feff}  中文\r\nCafe\u{0301}\r\n  ".utf8)
            let source = base.appendingPathComponent("notes.txt")
            try bytes.write(to: source)
            let session = try XCTUnwrap(dispatcher.beginCollection())
            session.source = .file
            await session.loadFile(source, store: store, layout: layout)
            XCTAssertEqual(session.confirmedFile?.allowsNotes, false)
            session.fileNotes = "This thought must stay out of the file."
            let result = try await dispatcher.saveCollection(session)
            XCTAssertEqual(result.item.item.kind, .plaintext)
            XCTAssertNil(result.item.item.blobSha256)
            let content = try XCTUnwrap(result.item.item.contentInline)
            XCTAssertEqual(Data(content.utf8), bytes)

            let ingestion = try ShareIngestionCoordinator(bridge: store.bridge, containerBaseURL: base)
            let shared = try ingestion.ingest(.file(data: bytes, filename: "shared.txt", mimeType: "text/plain", notes: nil))
            let sharedContent = try XCTUnwrap(shared.item.item.contentInline)
            let expectedSharedContent = try XCTUnwrap(String(data: bytes, encoding: .utf8))
            XCTAssertEqual(Data(sharedContent.utf8), Data(expectedSharedContent.utf8))
        }
    }

    func testTextFormatsThatRequireAttachmentsKeepNotesAndBytes() async throws {
        try await withWorkspace { base, store, layout, dispatcher in
            let samples = [
                ("invalid.txt", Data([0xff, 0xfe])),
                ("large.md", Data(repeating: 0x61, count: 256 * 1024 + 1)),
            ]
            for (filename, bytes) in samples {
                let source = base.appendingPathComponent(filename)
                try bytes.write(to: source)
                let session = try XCTUnwrap(dispatcher.beginCollection())
                session.source = .file
                await session.loadFile(source, store: store, layout: layout)
                XCTAssertEqual(session.confirmedFile?.allowsNotes, true)
                session.fileNotes = "File note"
                let result = try await dispatcher.saveCollection(session)
                XCTAssertEqual(result.item.item.kind, .file)
                let content = try XCTUnwrap(result.item.item.contentInline)
                let metadata = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(content.utf8)) as? [String: Any])
                XCTAssertEqual(metadata["notes"] as? String, session.fileNotes)
                let sha = try XCTUnwrap(result.item.item.blobSha256)
                XCTAssertEqual(try store.bridge.getCachedBlob(sha256: sha), bytes)
            }
        }
    }

    func testChangingSourcesDuringPreparationRejectsThePreparedFile() async throws {
        try await withWorkspace { base, store, layout, dispatcher in
            let session = try XCTUnwrap(dispatcher.beginCollection())
            session.source = .file
            await session.loadFile(base, store: store, layout: layout) { _ in
                .file(data: Data([1]), filename: "confirmed.bin", mimeType: "application/octet-stream", notes: nil)
            }
            let pending = try store.bridge.outboxPendingCount()
            await assertSaveRejected {
                _ = try await dispatcher.saveCollection(session) { bridge, payload, title in
                    let prepared = try await WorkspaceCommandDispatcher.prepareCollection(
                        bridge: bridge, payload: payload, title: title
                    )
                    session.source = .link
                    session.link = "https://example.org"
                    return prepared
                }
            }
            XCTAssertTrue(store.items.isEmpty)
            XCTAssertEqual(try store.bridge.outboxPendingCount(), pending)
            XCTAssertTrue(try ShareIngestionCoordinator.pendingStagedBlobs(containerBaseURL: base).isEmpty)
            XCTAssertFalse(session.isSaved)
        }
    }

    func testInvalidInputAndDismissalLeaveNotesDraftAndOutboxIntact() async throws {
        try await withWorkspace { base, store, layout, dispatcher in
            let note = try store.createItem(title: "Note", content: "Original")
            let pending = try store.bridge.outboxPendingCount()
            layout.editorContentDraft = "Unsaved"
            let session = try XCTUnwrap(dispatcher.beginCollection())
            session.link = "file:///example"
            await assertSaveRejected { _ = try await dispatcher.saveCollection(session) }
            let stagedPath = base.appendingPathComponent("staged-blobs")
            try Data().write(to: stagedPath)
            session.link = "https://example.org"
            await assertSaveRejected { _ = try await dispatcher.saveCollection(session) }
            session.source = .file
            await session.loadFile(base, store: store, layout: layout)
            XCTAssertNotNil(session.fileError)
            await session.loadFile(base.appendingPathComponent("missing"), store: store, layout: layout)
            XCTAssertNotNil(session.fileError)
            await session.loadFile(base, store: store, layout: layout) { _ in
                layout.collectionSession = nil
                return .file(data: Data([1]), filename: "discard.bin", mimeType: "application/octet-stream", notes: nil)
            }
            XCTAssertNil(session.filePayload)
            await assertSaveRejected { _ = try await dispatcher.saveCollection(session) }
            XCTAssertEqual(layout.editorContentDraft, "Unsaved")
            XCTAssertTrue(layout.isEditorDraftDirty)
            XCTAssertEqual(layout.selectedItemId, note.item.id)
            XCTAssertEqual(try store.bridge.getItem(id: note.item.id)?.item.contentInline, "Original")
            XCTAssertEqual(try store.bridge.outboxPendingCount(), pending)
        }
    }

    func testLockDuringReadInvalidatesSessionAndVaultDescendantsAreRejected() async throws {
        try await withWorkspace { base, store, layout, dispatcher in
            try store.setLocalPin("2468")
            let vault = try store.createFolder(name: "Vault", isVault: true)
            let child = try store.createFolder(name: "Private", parentId: vault.id)
            dispatcher.selectFolder(child.id)
            let session = try XCTUnwrap(dispatcher.beginCollection())
            XCTAssertEqual(session.destination, .unspecified)
            session.link = "https://example.org"
            let pending = try store.bridge.outboxPendingCount()
            await assertSaveRejected { _ = try await dispatcher.saveCollection(session) }
            session.destination = .folder(child.id)
            await assertSaveRejected { _ = try await dispatcher.saveCollection(session) }
            session.source = .file
            await session.loadFile(base, store: store, layout: layout) { _ in
                try store.lockApp()
                XCTAssertNil(dispatcher.beginCollection())
                XCTAssertTrue(try store.unlockAppWithPin("2468"))
                return .file(data: Data([1]), filename: "discard.bin", mimeType: "application/octet-stream", notes: nil)
            }
            XCTAssertNil(session.filePayload)
            await assertSaveRejected { _ = try await dispatcher.saveCollection(session) }
            XCTAssertEqual(try store.bridge.outboxPendingCount(), pending)
            XCTAssertTrue(store.items.isEmpty)
        }
    }

    func testLockAndUnlockAfterPreparationRejectsCommitAndDuplicateSave() async throws {
        try await withWorkspace { base, store, layout, dispatcher in
            try store.setLocalPin("2468")
            let pending = try store.bridge.outboxPendingCount()
            let session = try XCTUnwrap(dispatcher.beginCollection())
            session.source = .file
            await session.loadFile(base, store: store, layout: layout) { _ in
                .file(data: Data([7, 8]), filename: "trial.bin", mimeType: "application/octet-stream", notes: nil)
            }

            await assertSaveRejected {
                _ = try await dispatcher.saveCollection(session) { bridge, payload, title in
                    let prepared = try await WorkspaceCommandDispatcher.prepareCollection(
                        bridge: bridge, payload: payload, title: title
                    )
                    await self.assertSaveRejected { _ = try await dispatcher.saveCollection(session) }
                    try store.lockApp()
                    XCTAssertTrue(try store.unlockAppWithPin("2468"))
                    return prepared
                }
            }
            XCTAssertTrue(store.items.isEmpty)
            XCTAssertEqual(try store.bridge.outboxPendingCount(), pending)
            XCTAssertTrue(try ShareIngestionCoordinator.pendingStagedBlobs(containerBaseURL: base).isEmpty)
        }
    }

    func testFolderRemovedDuringPreparationIsRejected() async throws {
        try await withWorkspace { base, store, layout, dispatcher in
            let folder = try store.createFolder(name: "Trial")
            dispatcher.selectFolder(folder.id)
            let session = try XCTUnwrap(dispatcher.beginCollection())
            session.source = .file
            await session.loadFile(base, store: store, layout: layout) { _ in
                .file(data: Data([7, 8]), filename: "trial.bin", mimeType: "application/octet-stream", notes: nil)
            }

            await assertSaveRejected {
                _ = try await dispatcher.saveCollection(session) { bridge, payload, title in
                    let prepared = try await WorkspaceCommandDispatcher.prepareCollection(
                        bridge: bridge, payload: payload, title: title
                    )
                    try store.deleteFolder(id: folder.id)
                    return prepared
                }
            }
            XCTAssertFalse(session.isSaved)
            XCTAssertTrue(store.items.isEmpty)
            XCTAssertTrue(try ShareIngestionCoordinator.pendingStagedBlobs(containerBaseURL: base).isEmpty)
        }
    }

    func testRejectedAttachmentLeavesExistingUploadManifestIntact() async throws {
        try await withWorkspace { base, store, _, _ in
            let ingestion = try ShareIngestionCoordinator(bridge: store.bridge, containerBaseURL: base)
            let payload = ShareIngestionPayload.file(
                data: Data([1, 2, 3]),
                filename: "trial.bin",
                mimeType: "application/octet-stream",
                notes: nil
            )
            let pending = try store.bridge.outboxPendingCount()
            XCTAssertThrowsError(try ingestion.ingest(payload, encrypt: true))
            XCTAssertEqual(try store.bridge.outboxPendingCount(), pending)
            XCTAssertTrue(try ingestion.pendingStagedBlobs().isEmpty)

            let accepted = try ingestion.ingest(payload)
            let manifest = try XCTUnwrap(accepted.stagedBlob)
            XCTAssertThrowsError(try ingestion.ingest(payload, encrypt: true))
            XCTAssertEqual(try ingestion.pendingStagedBlobs(), [manifest])
        }
    }

    func testManifestPublicationFailureKeepsOneLocalItemAndReportsTheError() async throws {
        try await withWorkspace { base, store, layout, dispatcher in
            let bytes = Data([4, 5, 6])
            let sha = SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined()
            let staging = base.appendingPathComponent("staged-blobs")
            try FileManager.default.createDirectory(
                at: staging.appendingPathComponent("\(sha).json"),
                withIntermediateDirectories: true
            )
            let session = try XCTUnwrap(dispatcher.beginCollection())
            session.source = .file
            await session.loadFile(base, store: store, layout: layout) { _ in
                .file(data: bytes, filename: "trial.bin", mimeType: "application/octet-stream", notes: nil)
            }

            let captured = try await dispatcher.saveCollection(session)
            XCTAssertTrue(session.isSaved)
            XCTAssertNotNil(captured.uploadStagingError)
            XCTAssertEqual(try store.bridge.getCachedBlob(sha256: sha), bytes)
            XCTAssertEqual(try store.bridge.getItem(id: captured.item.item.id), captured.item)
            await assertSaveRejected { _ = try await dispatcher.saveCollection(session) }
            XCTAssertEqual(store.items.count, 1)
        }
    }

    func testDraftConflictPreventsAutomaticSelection() async throws {
        try await withWorkspace { _, store, layout, dispatcher in
            let note = try store.createItem(title: "Note", content: "Original")
            layout.editorContentDraft = "Unsaved conflicting draft"
            _ = try store.bridge.patchItem(
                id: note.item.id,
                patch: WorkspaceItemPatch(contentInline: "External", baseRevision: note.item.revision)
            )
            let session = try XCTUnwrap(dispatcher.beginCollection())
            session.link = "https://example.org"
            let result = try await dispatcher.saveCollection(session)
            XCTAssertFalse(result.opened)
            XCTAssertEqual(layout.selectedItemId, note.item.id)
            XCTAssertEqual(store.selectedItemId, note.item.id)
            XCTAssertTrue(layout.isEditorDraftDirty)
            XCTAssertEqual(layout.editorContentDraft, "Unsaved conflicting draft")
            XCTAssertNotNil(try store.bridge.getItem(id: result.item.item.id))
        }
    }
}
#endif

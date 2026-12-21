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
            session.tags = "trial, reading"
            let result = try await dispatcher.saveCollection(session)
            XCTAssertEqual(result.item.item.kind, .link)
            XCTAssertEqual(result.item.item.title, "Reading")
            XCTAssertEqual(result.item.item.folderId, folder.id)
            XCTAssertEqual(Set(result.item.tags.map(\.name)), ["trial", "reading"])
            let content = try XCTUnwrap(result.item.item.contentInline)
            let link = try JSONDecoder().decode([String: String].self, from: Data(content.utf8))
            XCTAssertEqual(link["url"], "https://example.org/reading")
            XCTAssertEqual(try store.bridge.getItem(id: note.item.id)?.item.contentInline, "Edited")
            XCTAssertTrue(result.opened)
            XCTAssertEqual(store.syncStatus.outboxPending, try store.bridge.outboxPendingCount())
            XCTAssertEqual(layout.selectedItemId, result.item.item.id)
            await assertSaveRejected { _ = try await dispatcher.saveCollection(session) }
            XCTAssertEqual(store.items.count, 2)
        }
    }

    func testImageAndFileAreReadableFromReopenedWorkspaceAfterSourceRemoval() async throws {
        try await withWorkspace { base, store, layout, dispatcher in
            let samples: [(String, Data, ItemKind)] = [
                ("photo.png", try XCTUnwrap(Data(base64Encoded:
                    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScLbtAAAAABJRU5ErkJggg=="
                )), .image),
                ("document.pdf", Data("%PDF-1.4\nSample".utf8), .file),
            ]
            for (filename, bytes, kind) in samples {
                let source = base.appendingPathComponent(filename)
                try bytes.write(to: source)
                let session = try XCTUnwrap(dispatcher.beginCollection())
                session.source = .file
                await session.loadFile(source, store: store, layout: layout)
                let result = try await dispatcher.saveCollection(session)
                XCTAssertEqual(result.item.item.kind, kind)
                XCTAssertEqual(result.item.item.title, filename)
                try FileManager.default.removeItem(at: source)
                let reopened = try TypicaWorkspaceBridge(
                    databaseURL: XCTUnwrap(store.bridge.databaseURL),
                    blobsDirectoryURL: store.bridge.blobsDirectoryURL
                )
                let item = try XCTUnwrap(reopened.getItem(id: result.item.item.id))
                let sha = try XCTUnwrap(item.item.blobSha256)
                XCTAssertEqual(try reopened.getCachedBlob(sha256: sha), bytes)
            }
            XCTAssertEqual(try ShareIngestionCoordinator.pendingStagedBlobs(containerBaseURL: base).count, 2)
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

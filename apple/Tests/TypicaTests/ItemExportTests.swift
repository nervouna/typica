import Foundation
import SwiftUI
import UniformTypeIdentifiers
import XCTest
@testable import TypicaCore
@testable import TypicaEditor
@testable import TypicaUI

@MainActor
final class ItemExportTests: XCTestCase {
    private func makeWorkspace() throws -> (
        tempDir: URL,
        bridge: TypicaWorkspaceBridge,
        store: TypicaWorkspaceStore,
        layout: WorkspaceLayoutState,
        dispatcher: WorkspaceCommandDispatcher
    ) {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-export-tests-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        let dbURL = tempDir.appendingPathComponent("workspace.db", isDirectory: false)
        let blobsURL = tempDir.appendingPathComponent("blobs", isDirectory: true)
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()
        let layout = WorkspaceLayoutState(initialWidth: 1200)
        layout.bind(to: store)
        let dispatcher = WorkspaceCommandDispatcher(store: store, layout: layout)
        return (tempDir, bridge, store, layout, dispatcher)
    }

    func testBridgeAndStoreExportFormatsAndGuards() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        XCTAssertThrowsError(try ctx.store.exportSelectedItem(format: .markdown)) { error in
            guard case WorkspaceError.notFound = error else {
                return XCTFail("Expected notFound when no item is selected, got \(error)")
            }
        }

        let note = try ctx.store.createItem(
            title: "Export Note",
            content: "Hello **Typica** export.",
            kind: .markdown,
            tagNames: ["docs", "export"]
        )

        let mdExport = try ctx.bridge.exportItem(id: note.item.id, format: .markdown)
        XCTAssertEqual(mdExport.filename, "Export-Note.md")
        XCTAssertEqual(mdExport.mimeType, "text/markdown")
        XCTAssertEqual(String(data: mdExport.bytes, encoding: .utf8), mdExport.textPreview)
        XCTAssertTrue(mdExport.textPreview?.contains("Hello **Typica** export.") == true)

        let rawExport = try ctx.store.exportSelectedItem(format: .raw)
        XCTAssertEqual(rawExport.filename, "Export-Note.md")
        XCTAssertEqual(rawExport.mimeType, "text/markdown")
        XCTAssertEqual(String(data: rawExport.bytes, encoding: .utf8), "Hello **Typica** export.")
        XCTAssertEqual(rawExport.textPreview, "Hello **Typica** export.")

        let jsonExport = try ctx.store.exportSelectedItem(format: .json)
        XCTAssertEqual(jsonExport.filename, "Export-Note.json")
        XCTAssertEqual(jsonExport.mimeType, "application/json")
        let jsonObject = try JSONSerialization.jsonObject(with: jsonExport.bytes) as? [String: Any]
        XCTAssertEqual(jsonObject?["id"] as? String, note.item.id)
        XCTAssertEqual(jsonObject?["title"] as? String, "Export Note")
        XCTAssertEqual(jsonObject?["content_inline"] as? String, "Hello **Typica** export.")

        let pngData = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A])
        let pngSha = try ctx.bridge.registerLocalBlob(mimeType: "image/png", bytes: pngData)
        let imageItem = try ctx.bridge.createItem(
            WorkspaceItemCreate(kind: .image, title: "Diagram"),
            blobSha256: pngSha,
            mimeType: "image/png"
        )
        let rawImage = try ctx.store.exportItem(id: imageItem.item.id, format: .raw)
        XCTAssertEqual(rawImage.filename, "Diagram.png")
        XCTAssertEqual(rawImage.mimeType, "image/png")
        XCTAssertEqual(rawImage.bytes, pngData)
        XCTAssertNil(rawImage.textPreview)

        let missingSha = try ctx.bridge.registerLocalBlob(
            mimeType: "application/pdf",
            bytes: Data("uncached-pdf-bytes".utf8)
        )
        let missingBlobItem = try ctx.bridge.createItem(
            WorkspaceItemCreate(kind: .file, title: "Missing Blob"),
            blobSha256: missingSha,
            mimeType: "application/pdf"
        )
        try FileManager.default.removeItem(at: ctx.bridge.blobsDirectoryURL)
        try FileManager.default.createDirectory(at: ctx.bridge.blobsDirectoryURL, withIntermediateDirectories: true)
        XCTAssertThrowsError(try ctx.store.exportItem(id: missingBlobItem.item.id, format: .raw)) { error in
            guard case WorkspaceError.notFound = error else {
                return XCTFail("Expected notFound for missing local blob, got \(error)")
            }
        }
        XCTAssertNotNil(ctx.store.lastError)

        try ctx.store.setLocalPin("1234")
        try ctx.store.lockApp()
        XCTAssertThrowsError(try ctx.store.exportItem(id: note.item.id, format: .markdown)) { error in
            guard case WorkspaceError.auth = error else {
                return XCTFail("Expected auth error when app is locked, got \(error)")
            }
        }
        XCTAssertThrowsError(try ctx.store.exportSelectedItem(format: .json)) { error in
            guard case WorkspaceError.auth = error else {
                return XCTFail("Expected auth error for exportSelectedItem when app is locked, got \(error)")
            }
        }
    }

    func testItemExportCommandCommitsDirtyDraftBeforeOpeningExportSheet() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let note = try ctx.store.createItem(title: "Initial Title", content: "Initial Body")
        XCTAssertTrue(ctx.dispatcher.selectItem(note.item.id))

        ctx.layout.editorTitleDraft = "Edited Export Title"
        ctx.layout.editorContentDraft = "Edited Export Body"
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)
        XCTAssertFalse(ctx.layout.isExportSheetPresented)

        ctx.dispatcher.execute(commandId: "item.export")

        XCTAssertTrue(ctx.layout.isExportSheetPresented)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.title, "Edited Export Title")
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.contentInline, "Edited Export Body")

        let model = ItemExportSheetModel()
        model.selectedFormat = .raw
        let destination = ctx.tempDir.appendingPathComponent("exported-note.md", isDirectory: false)
        XCTAssertTrue(model.exportToURL(destination, itemId: note.item.id, store: ctx.store))
        XCTAssertNil(model.errorMessage)
        XCTAssertFalse(model.isVaultLockedError)
        XCTAssertNotNil(model.statusMessage)
        let written = try String(contentsOf: destination, encoding: .utf8)
        XCTAssertEqual(written, "Edited Export Body")
        XCTAssertEqual(ItemExportSheetModel.resolvedUTType(for: model.preparedExport!, format: .raw), UTType(filenameExtension: "md", conformingTo: .plainText) ?? .plainText)
        XCTAssertEqual(ItemExportSheetModel.resolvedUTType(for: model.preparedExport!, format: .json), .json)

        model.handleFileExporterResult(.success(destination))
        XCTAssertNil(model.errorMessage)
        XCTAssertEqual(model.statusMessage, "Exported \(destination.lastPathComponent).")
    }

    func testE2eeLockedVsUnlockedExportAndSheetErrorSurfacing() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        _ = try ctx.store.setupVault(passphrase: "vault-export-secret")
        let vaultFolder = try ctx.store.createFolder(name: "Private Vault", isVault: true)
        let secretNote = try ctx.store.createItem(
            title: "Secret Plan",
            content: "Top secret roadmap",
            folderId: vaultFolder.id,
            encrypt: true
        )
        XCTAssertTrue(ctx.dispatcher.selectItem(secretNote.item.id))

        ctx.store.lockVault()
        XCTAssertFalse(ctx.store.vaultUnlocked)

        XCTAssertThrowsError(try ctx.store.exportItem(id: secretNote.item.id, format: .markdown)) { error in
            guard case WorkspaceError.vaultLocked = error else {
                return XCTFail("Expected vaultLocked when exporting locked E2EE item, got \(error)")
            }
        }
        XCTAssertThrowsError(try ctx.store.exportSelectedItem(format: .raw)) { error in
            guard case WorkspaceError.vaultLocked = error else {
                return XCTFail("Expected vaultLocked when exporting selected locked item, got \(error)")
            }
        }

        let model = ItemExportSheetModel()
        XCTAssertNil(model.prepareExport(itemId: secretNote.item.id, store: ctx.store))
        XCTAssertTrue(model.isVaultLockedError)
        XCTAssertNotNil(model.errorMessage)

        if let lockedDetail = ctx.store.selectedItemDetail {
            let lockedSheet = ItemExportSheetView(
                item: lockedDetail.item,
                store: ctx.store,
                model: model
            )
            _ = lockedSheet.body
        }

        XCTAssertTrue(try ctx.store.unlockVault(passphrase: "vault-export-secret"))
        let unlockedMarkdown = try ctx.store.exportSelectedItem(format: .markdown)
        XCTAssertEqual(unlockedMarkdown.filename, "Secret-Plan.md")
        XCTAssertTrue(unlockedMarkdown.textPreview?.contains("Top secret roadmap") == true)

        let unlockedRaw = try ctx.store.exportSelectedItem(format: .raw)
        XCTAssertEqual(String(data: unlockedRaw.bytes, encoding: .utf8), "Top secret roadmap")

        let unlockedJson = try ctx.store.exportSelectedItem(format: .json)
        let parsedJson = try JSONSerialization.jsonObject(with: unlockedJson.bytes) as? [String: Any]
        XCTAssertEqual(parsedJson?["title"] as? String, "Secret Plan")
        XCTAssertEqual(parsedJson?["content_inline"] as? String, "Top secret roadmap")

        let destination = ctx.tempDir.appendingPathComponent("secret-plan.json", isDirectory: false)
        model.selectedFormat = .json
        XCTAssertTrue(model.exportToURL(destination, itemId: secretNote.item.id, store: ctx.store))
        XCTAssertFalse(model.isVaultLockedError)
        XCTAssertNil(model.errorMessage)
        let writtenJson = try Data(contentsOf: destination)
        let writtenObj = try JSONSerialization.jsonObject(with: writtenJson) as? [String: Any]
        XCTAssertEqual(writtenObj?["content_inline"] as? String, "Top secret roadmap")

        let missingSha = try ctx.bridge.registerLocalBlob(
            mimeType: "application/octet-stream",
            bytes: Data("missing-attachment-bytes".utf8)
        )
        let missingBlob = try ctx.bridge.createItem(
            WorkspaceItemCreate(kind: .file, title: "Missing Attachment"),
            blobSha256: missingSha,
            mimeType: "application/octet-stream"
        )
        try FileManager.default.removeItem(at: ctx.bridge.blobsDirectoryURL)
        try FileManager.default.createDirectory(at: ctx.bridge.blobsDirectoryURL, withIntermediateDirectories: true)
        model.selectedFormat = .raw
        XCTAssertNil(model.prepareExport(itemId: missingBlob.item.id, store: ctx.store))
        XCTAssertFalse(model.isVaultLockedError)
        XCTAssertNotNil(model.errorMessage)
    }

    func testItemExportBlockedDuringPendingRemoteKeymapApprovalAndAppLock() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_export_block")
        defer { server.stop() }

        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let coordinator = TypicaKeymapCoordinator(mode: .default)
        coordinator.bind(to: ctx.store)
        var dispatchedCommands: [String] = []
        let executor = TypicaCommandExecutor(onWorkspaceCommand: { dispatchedCommands.append($0) })
        let buffer = TestableTextBuffer(text: "")

        try ctx.store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_export_block",
                deviceId: "apple-export-block-test"
            )
        )

        let baselineOverrides = "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+s\",\"command\":\"item.save\"}]}"
        let savedBaseline = await ctx.store.saveKeymapOverrides(baselineOverrides)
        XCTAssertNotNil(savedBaseline)

        server.setConfig(
            key: "keymap.overrides",
            value: [
                "version": 1,
                "imeAutoSwitch": true,
                "disabled": [],
                "global": [
                    ["keys": "Ctrl+Alt+x", "command": "item.export"],
                ],
                "presets": [:],
            ],
            revision: 2,
            updatedAt: 2_000
        )

        await ctx.store.fetchRemoteKeymapConfig()
        XCTAssertNotNil(ctx.store.pendingRemoteKeymapOverrides)
        XCTAssertEqual(ctx.store.pendingRemoteKeymapOverrides?.sensitiveCommands, ["item.export"])

        let note = try ctx.store.createItem(title: "Guard Note", content: "Original")
        XCTAssertTrue(ctx.dispatcher.selectItem(note.item.id))
        ctx.layout.editorTitleDraft = "Uncommitted Draft"
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)

        let keyResult = try executor.handleKey(
            HardwareKeyInput(key: "x", ctrl: true, alt: true),
            hasMarkedText: false,
            coordinator: coordinator,
            target: buffer
        )
        XCTAssertFalse(keyResult.commands.contains("item.export"))
        XCTAssertFalse(dispatchedCommands.contains("item.export"))

        ctx.dispatcher.execute(commandId: "item.export")
        XCTAssertFalse(ctx.layout.isExportSheetPresented)
        XCTAssertNotNil(ctx.store.lastError)
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.title, "Guard Note")

        _ = try ctx.store.approvePendingRemoteKeymapOverrides()
        XCTAssertNil(ctx.store.pendingRemoteKeymapOverrides)

        ctx.dispatcher.execute(commandId: "item.export")
        XCTAssertTrue(ctx.layout.isExportSheetPresented)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.title, "Uncommitted Draft")

        try ctx.store.setLocalPin("4321")
        try ctx.store.lockApp()
        XCTAssertFalse(ctx.layout.isExportSheetPresented)
        ctx.dispatcher.execute(commandId: "item.export")
        XCTAssertFalse(ctx.layout.isExportSheetPresented)
    }
}

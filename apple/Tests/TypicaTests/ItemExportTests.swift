import Foundation
import SwiftUI
import UniformTypeIdentifiers
import XCTest
@testable import TypicaCore
@testable import TypicaEditor
@testable import TypicaUI

@MainActor
final class ItemExportTests: XCTestCase {
    private final class ExportExecutorGate: @unchecked Sendable {
        private let lock = NSLock()
        private var calls: [(id: String, format: WorkspaceExportFormat)] = []
        private var continuations: [String: CheckedContinuation<WorkspaceExportedItem, Error>] = [:]

        func recordCall(id: String, format: WorkspaceExportFormat) {
            lock.withLock {
                calls.append((id: id, format: format))
            }
        }

        func callCount() -> Int {
            lock.withLock {
                calls.count
            }
        }

        func recordedCalls() -> [(id: String, format: WorkspaceExportFormat)] {
            lock.withLock {
                calls
            }
        }

        func storeContinuation(key: String, _ cont: CheckedContinuation<WorkspaceExportedItem, Error>) {
            lock.withLock {
                continuations[key] = cont
            }
        }

        func hasContinuation(key: String) -> Bool {
            lock.withLock {
                continuations[key] != nil
            }
        }

        func resume(key: String, returning exported: WorkspaceExportedItem) {
            let cont = lock.withLock {
                continuations.removeValue(forKey: key)
            }
            cont?.resume(returning: exported)
        }

        func resume(key: String, throwing error: Error) {
            let cont = lock.withLock {
                continuations.removeValue(forKey: key)
            }
            cont?.resume(throwing: error)
        }
    }

    private func makeWorkspace(
        exportItemExecutor: (@Sendable (String, WorkspaceExportFormat) async throws -> WorkspaceExportedItem)? = nil
    ) throws -> (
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
        let store = TypicaWorkspaceStore(bridge: bridge, exportItemExecutor: exportItemExecutor)
        try store.bootstrapColdStart()
        let layout = WorkspaceLayoutState(initialWidth: 1200)
        layout.bind(to: store)
        let dispatcher = WorkspaceCommandDispatcher(store: store, layout: layout)
        return (tempDir, bridge, store, layout, dispatcher)
    }

    func testBridgeAndStoreExportFormatsAndGuards() async throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        do {
            _ = try await ctx.store.exportSelectedItemAsync(format: .markdown)
            XCTFail("Expected notFound when no item is selected")
        } catch let error as WorkspaceError {
            guard case .notFound = error else {
                return XCTFail("Expected notFound when no item is selected, got \(error)")
            }
        }

        let note = try ctx.store.createItem(
            title: "Export Note",
            content: "Hello **Typica** export.",
            kind: .markdown,
            tagNames: ["docs", "export"]
        )

        let mdExport = try await ctx.store.exportItemAsync(id: note.item.id, format: .markdown)
        XCTAssertEqual(mdExport.filename, "Export-Note.md")
        XCTAssertEqual(mdExport.mimeType, "text/markdown")
        XCTAssertEqual(String(data: mdExport.bytes, encoding: .utf8), mdExport.textPreview)
        XCTAssertTrue(mdExport.textPreview?.contains("Hello **Typica** export.") == true)

        let rawExport = try await ctx.store.exportSelectedItemAsync(format: .raw)
        XCTAssertEqual(rawExport.filename, "Export-Note.md")
        XCTAssertEqual(rawExport.mimeType, "text/markdown")
        XCTAssertEqual(String(data: rawExport.bytes, encoding: .utf8), "Hello **Typica** export.")
        XCTAssertEqual(rawExport.textPreview, "Hello **Typica** export.")

        let jsonExport = try await ctx.store.exportSelectedItemAsync(format: .json)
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
        let rawImage = try await ctx.store.exportItemAsync(id: imageItem.item.id, format: .raw)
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
        do {
            _ = try await ctx.store.exportItemAsync(id: missingBlobItem.item.id, format: .raw)
            XCTFail("Expected notFound for missing local blob")
        } catch let error as WorkspaceError {
            guard case .notFound = error else {
                return XCTFail("Expected notFound for missing local blob, got \(error)")
            }
        }
        XCTAssertNotNil(ctx.store.lastError)

        try ctx.store.setLocalPin("1234")
        try ctx.store.lockApp()
        do {
            _ = try await ctx.store.exportItemAsync(id: note.item.id, format: .markdown)
            XCTFail("Expected auth error when app is locked")
        } catch let error as WorkspaceError {
            guard case .auth = error else {
                return XCTFail("Expected auth error when app is locked, got \(error)")
            }
        }
        do {
            _ = try await ctx.store.exportSelectedItemAsync(format: .json)
            XCTFail("Expected auth error for exportSelectedItemAsync when app is locked")
        } catch let error as WorkspaceError {
            guard case .auth = error else {
                return XCTFail("Expected auth error for exportSelectedItemAsync when app is locked, got \(error)")
            }
        }
    }

    func testItemExportCommandCommitsDirtyDraftBeforeOpeningExportSheet() async throws {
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
        let wrote = await model.exportToURLAsync(destination, itemId: note.item.id, store: ctx.store)
        XCTAssertTrue(wrote)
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

    func testE2eeLockedVsUnlockedExportAndSheetErrorSurfacing() async throws {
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

        do {
            _ = try await ctx.store.exportItemAsync(id: secretNote.item.id, format: .markdown)
            XCTFail("Expected vaultLocked when exporting locked E2EE item")
        } catch let error as WorkspaceError {
            guard case .vaultLocked = error else {
                return XCTFail("Expected vaultLocked when exporting locked E2EE item, got \(error)")
            }
        }
        do {
            _ = try await ctx.store.exportSelectedItemAsync(format: .raw)
            XCTFail("Expected vaultLocked when exporting selected locked item")
        } catch let error as WorkspaceError {
            guard case .vaultLocked = error else {
                return XCTFail("Expected vaultLocked when exporting selected locked item, got \(error)")
            }
        }

        let model = ItemExportSheetModel()
        let lockedPrepared = await model.prepareExportAsync(itemId: secretNote.item.id, store: ctx.store)
        XCTAssertNil(lockedPrepared)
        XCTAssertTrue(model.isVaultLockedError)
        XCTAssertNotNil(model.errorMessage)
        XCTAssertFalse(model.isPreparing)

        if let lockedDetail = ctx.store.selectedItemDetail {
            let lockedSheet = ItemExportSheetView(
                item: lockedDetail.item,
                store: ctx.store,
                model: model
            )
            _ = lockedSheet.body
        }

        XCTAssertTrue(try ctx.store.unlockVault(passphrase: "vault-export-secret"))
        let unlockedMarkdown = try await ctx.store.exportSelectedItemAsync(format: .markdown)
        XCTAssertEqual(unlockedMarkdown.filename, "Secret-Plan.md")
        XCTAssertTrue(unlockedMarkdown.textPreview?.contains("Top secret roadmap") == true)

        let unlockedRaw = try await ctx.store.exportSelectedItemAsync(format: .raw)
        XCTAssertEqual(String(data: unlockedRaw.bytes, encoding: .utf8), "Top secret roadmap")

        let unlockedJson = try await ctx.store.exportSelectedItemAsync(format: .json)
        let parsedJson = try JSONSerialization.jsonObject(with: unlockedJson.bytes) as? [String: Any]
        XCTAssertEqual(parsedJson?["title"] as? String, "Secret Plan")
        XCTAssertEqual(parsedJson?["content_inline"] as? String, "Top secret roadmap")

        let destination = ctx.tempDir.appendingPathComponent("secret-plan.json", isDirectory: false)
        model.selectedFormat = .json
        let wroteUnlocked = await model.exportToURLAsync(destination, itemId: secretNote.item.id, store: ctx.store)
        XCTAssertTrue(wroteUnlocked)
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
        let missingPrepared = await model.prepareExportAsync(itemId: missingBlob.item.id, store: ctx.store)
        XCTAssertNil(missingPrepared)
        XCTAssertFalse(model.isVaultLockedError)
        XCTAssertNotNil(model.errorMessage)
        XCTAssertFalse(model.isPreparing)
    }

    func testAsyncExportPreparationReusesCachedPayloadAndIgnoresStaleAndCancelledTasks() async throws {
        let gate = ExportExecutorGate()
        let ctx = try makeWorkspace(
            exportItemExecutor: { id, format in
                gate.recordCall(id: id, format: format)
                let key = "\(id):\(format.rawValue)"
                return try await withCheckedThrowingContinuation { cont in
                    gate.storeContinuation(key: key, cont)
                }
            }
        )
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let note = try ctx.store.createItem(title: "Large Note", content: "Body")
        let model = ItemExportSheetModel()
        model.selectedFormat = .markdown

        let slowMarkdownTask = Task {
            await model.preparePreviewAsync(itemId: note.item.id, store: ctx.store)
        }
        for _ in 0..<40 {
            if gate.hasContinuation(key: "\(note.item.id):markdown") {
                break
            }
            await Task.yield()
        }
        XCTAssertTrue(model.isPreparing)
        XCTAssertNil(model.preparedExport)

        model.selectedFormat = .json
        let jsonTask = Task {
            await model.preparePreviewAsync(itemId: note.item.id, store: ctx.store)
        }
        for _ in 0..<40 {
            if gate.hasContinuation(key: "\(note.item.id):json") {
                break
            }
            await Task.yield()
        }
        XCTAssertTrue(model.isPreparing)

        let expectedJson = WorkspaceExportedItem(
            filename: "Large-Note.json",
            mimeType: "application/json",
            bytes: Data("{\"title\":\"Large Note\"}".utf8),
            textPreview: "{\"title\":\"Large Note\"}"
        )
        gate.resume(key: "\(note.item.id):json", returning: expectedJson)
        let jsonResult = await jsonTask.value
        XCTAssertEqual(jsonResult, expectedJson)
        XCTAssertFalse(model.isPreparing)
        XCTAssertEqual(model.preparedExport, expectedJson)
        XCTAssertEqual(model.exportContentType, .json)

        let staleMarkdown = WorkspaceExportedItem(
            filename: "Large-Note.md",
            mimeType: "text/markdown",
            bytes: Data("stale markdown".utf8),
            textPreview: "stale markdown"
        )
        gate.resume(key: "\(note.item.id):markdown", returning: staleMarkdown)
        let slowMarkdownResult = await slowMarkdownTask.value
        XCTAssertNil(slowMarkdownResult)
        XCTAssertEqual(model.preparedExport, expectedJson)
        XCTAssertEqual(model.exportContentType, .json)
        XCTAssertFalse(model.isPreparing)

        let callsBeforeBegin = gate.callCount()
        await model.beginExportAsync(itemId: note.item.id, store: ctx.store)
        XCTAssertTrue(model.isPresentingFileExporter)
        XCTAssertEqual(gate.callCount(), callsBeforeBegin)

        model.isPresentingFileExporter = false
        model.selectedFormat = .raw
        let cancelledTask = Task {
            await model.preparePreviewAsync(itemId: note.item.id, store: ctx.store)
        }
        for _ in 0..<40 {
            if gate.hasContinuation(key: "\(note.item.id):raw") {
                break
            }
            await Task.yield()
        }
        XCTAssertTrue(model.isPreparing)
        cancelledTask.cancel()
        gate.resume(
            key: "\(note.item.id):raw",
            returning: WorkspaceExportedItem(
                filename: "Large-Note.md",
                mimeType: "text/markdown",
                bytes: Data("cancelled".utf8),
                textPreview: "cancelled"
            )
        )
        let cancelledResult = await cancelledTask.value
        XCTAssertNil(cancelledResult)
        XCTAssertFalse(model.isPreparing)
        XCTAssertNil(model.errorMessage)
        XCTAssertNil(model.preparedExport)

        let expectedRaw = WorkspaceExportedItem(
            filename: "Large-Note.md",
            mimeType: "text/markdown",
            bytes: Data("Body".utf8),
            textPreview: "Body"
        )
        let beginTask = Task {
            await model.beginExportAsync(itemId: note.item.id, store: ctx.store)
        }
        for _ in 0..<40 {
            if gate.hasContinuation(key: "\(note.item.id):raw") {
                break
            }
            await Task.yield()
        }
        XCTAssertTrue(model.isPreparing)
        gate.resume(key: "\(note.item.id):raw", returning: expectedRaw)
        await beginTask.value
        XCTAssertFalse(model.isPreparing)
        XCTAssertTrue(model.isPresentingFileExporter)
        XCTAssertEqual(model.preparedExport, expectedRaw)
        XCTAssertEqual(gate.callCount(), callsBeforeBegin + 2)
    }

    func testInFlightExportRejectsMidFlightAppLockAndVaultLock() async throws {
        let gate = ExportExecutorGate()
        let ctx = try makeWorkspace(
            exportItemExecutor: { id, format in
                gate.recordCall(id: id, format: format)
                let key = "\(id):\(format.rawValue)"
                return try await withCheckedThrowingContinuation { cont in
                    gate.storeContinuation(key: key, cont)
                }
            }
        )
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        _ = try ctx.store.setupVault(passphrase: "inflight-vault-secret")
        let vaultFolder = try ctx.store.createFolder(name: "Vault Folder", isVault: true)
        let secretNote = try ctx.store.createItem(
            title: "Vault Item",
            content: "Secret",
            folderId: vaultFolder.id,
            encrypt: true
        )

        let model = ItemExportSheetModel()
        let vaultTask = Task {
            await model.preparePreviewAsync(itemId: secretNote.item.id, store: ctx.store)
        }
        for _ in 0..<40 {
            if gate.hasContinuation(key: "\(secretNote.item.id):markdown") {
                break
            }
            await Task.yield()
        }
        ctx.store.lockVault()
        gate.resume(
            key: "\(secretNote.item.id):markdown",
            returning: WorkspaceExportedItem(
                filename: "Vault-Item.md",
                mimeType: "text/markdown",
                bytes: Data("Secret".utf8),
                textPreview: "Secret"
            )
        )
        let lockedVaultResult = await vaultTask.value
        XCTAssertNil(lockedVaultResult)
        XCTAssertTrue(model.isVaultLockedError)
        XCTAssertNotNil(model.errorMessage)
        XCTAssertNil(model.preparedExport)
        XCTAssertFalse(model.isPreparing)

        XCTAssertTrue(try ctx.store.unlockVault(passphrase: "inflight-vault-secret"))
        let note = try ctx.store.createItem(title: "Public Item", content: "Body")
        model.selectedFormat = .json
        let appLockTask = Task {
            await model.preparePreviewAsync(itemId: note.item.id, store: ctx.store)
        }
        for _ in 0..<40 {
            if gate.hasContinuation(key: "\(note.item.id):json") {
                break
            }
            await Task.yield()
        }
        try ctx.store.setLocalPin("2468")
        try ctx.store.lockApp()
        gate.resume(
            key: "\(note.item.id):json",
            returning: WorkspaceExportedItem(
                filename: "Public-Item.json",
                mimeType: "application/json",
                bytes: Data("{}".utf8),
                textPreview: "{}"
            )
        )
        let appLockedResult = await appLockTask.value
        XCTAssertNil(appLockedResult)
        XCTAssertFalse(model.isVaultLockedError)
        XCTAssertNotNil(model.errorMessage)
        XCTAssertNil(model.preparedExport)
        XCTAssertFalse(model.isPreparing)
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

    func testRevisionChangeInvalidatesCachedPreparedExport() async throws {
        let gate = ExportExecutorGate()
        let gatedCtx = try makeWorkspace(
            exportItemExecutor: { id, format in
                gate.recordCall(id: id, format: format)
                let key = "\(id):\(format.rawValue):\(gate.callCount())"
                return try await withCheckedThrowingContinuation { cont in
                    gate.storeContinuation(key: key, cont)
                }
            }
        )
        defer { try? FileManager.default.removeItem(at: gatedCtx.tempDir) }

        let note = try gatedCtx.store.createItem(title: "Sync Note", content: "v1")
        let gatedModel = ItemExportSheetModel()
        gatedModel.selectedFormat = .raw

        let v1Export = WorkspaceExportedItem(
            filename: "Sync-Note.md",
            mimeType: "text/markdown",
            bytes: Data("v1".utf8),
            textPreview: "v1"
        )
        let firstPrepareTask = Task {
            await gatedModel.prepareExportAsync(itemId: note.item.id, store: gatedCtx.store)
        }
        for _ in 0..<40 {
            if gate.hasContinuation(key: "\(note.item.id):raw:1") {
                break
            }
            await Task.yield()
        }
        gate.resume(key: "\(note.item.id):raw:1", returning: v1Export)
        let firstPrepared = await firstPrepareTask.value
        XCTAssertEqual(firstPrepared, v1Export)
        XCTAssertEqual(gatedModel.preparedExport, v1Export)
        XCTAssertEqual(gate.callCount(), 1)

        await gatedModel.beginExportAsync(itemId: note.item.id, store: gatedCtx.store)
        XCTAssertTrue(gatedModel.isPresentingFileExporter)
        XCTAssertEqual(gate.callCount(), 1)

        gatedModel.isPresentingFileExporter = false
        let updated = try gatedCtx.store.updateSelectedItem(title: "Sync Note", content: "v2")
        XCTAssertEqual(updated?.item.revision, note.item.revision + 1)

        let v2Export = WorkspaceExportedItem(
            filename: "Sync-Note.md",
            mimeType: "text/markdown",
            bytes: Data("v2".utf8),
            textPreview: "v2"
        )
        let beginAfterRevisionTask = Task {
            await gatedModel.beginExportAsync(itemId: note.item.id, store: gatedCtx.store)
        }
        for _ in 0..<40 {
            if gate.hasContinuation(key: "\(note.item.id):raw:2") {
                break
            }
            await Task.yield()
        }
        XCTAssertEqual(gate.callCount(), 2)
        XCTAssertTrue(gatedModel.isPreparing)
        XCTAssertNil(gatedModel.preparedExport)
        gate.resume(key: "\(note.item.id):raw:2", returning: v2Export)
        await beginAfterRevisionTask.value
        XCTAssertTrue(gatedModel.isPresentingFileExporter)
        XCTAssertFalse(gatedModel.isPreparing)
        XCTAssertEqual(gatedModel.preparedExport, v2Export)
        XCTAssertEqual(gate.callCount(), 2)

        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_export_sync_rev")
        defer { server.stop() }
        let syncCtx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: syncCtx.tempDir) }
        try syncCtx.store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_export_sync_rev",
                deviceId: "apple-export-sync-rev-test"
            )
        )
        let syncedItemId = "01JEXPORTREVINVALIDATION01"
        _ = server.seedItem(
            id: syncedItemId,
            title: "Synced Export",
            contentInline: "Remote Revision 1",
            revision: 1
        )
        await syncCtx.store.triggerSync()
        XCTAssertTrue(syncCtx.dispatcher.selectItem(syncedItemId))

        let syncModel = ItemExportSheetModel()
        syncModel.selectedFormat = .raw
        let remoteV1 = await syncModel.prepareExportAsync(itemId: syncedItemId, store: syncCtx.store)
        XCTAssertEqual(String(data: remoteV1?.bytes ?? Data(), encoding: .utf8), "Remote Revision 1")

        _ = server.seedItem(
            id: syncedItemId,
            title: "Synced Export",
            contentInline: "Remote Revision 2",
            revision: 2
        )
        await syncCtx.store.triggerSync()
        XCTAssertEqual(syncCtx.store.selectedItemDetail?.item.revision, 2)

        await syncModel.beginExportAsync(itemId: syncedItemId, store: syncCtx.store)
        XCTAssertTrue(syncModel.isPresentingFileExporter)
        XCTAssertEqual(String(data: syncModel.preparedExport?.bytes ?? Data(), encoding: .utf8), "Remote Revision 2")

        let baseViewItem = WorkspaceItem(
            id: syncedItemId,
            kind: .markdown,
            mimeType: "text/markdown",
            title: "Synced Export",
            revision: 1,
            updatedAt: 1_000
        )
        let bumpedRevisionItem = WorkspaceItem(
            id: syncedItemId,
            kind: .markdown,
            mimeType: "text/markdown",
            title: "Synced Export",
            revision: 2,
            updatedAt: 1_000
        )
        let bumpedUpdatedAtItem = WorkspaceItem(
            id: syncedItemId,
            kind: .markdown,
            mimeType: "text/markdown",
            title: "Synced Export",
            revision: 1,
            updatedAt: 2_000
        )
        let baseSheet = ItemExportSheetView(item: baseViewItem, store: syncCtx.store, model: syncModel)
        let revSheet = ItemExportSheetView(item: bumpedRevisionItem, store: syncCtx.store, model: syncModel)
        let updatedAtSheet = ItemExportSheetView(item: bumpedUpdatedAtItem, store: syncCtx.store, model: syncModel)
        XCTAssertNotEqual(baseSheet.previewTaskID, revSheet.previewTaskID)
        XCTAssertNotEqual(baseSheet.previewTaskID, updatedAtSheet.previewTaskID)
        _ = revSheet.body
    }
}

import Foundation
import XCTest
@testable import TypicaCore
@testable import TypicaUI

@MainActor
final class DraftReconciliationAndVaultLockTests: XCTestCase {
    private func makeWorkspace() throws -> (
        tempDir: URL,
        bridge: TypicaWorkspaceBridge,
        store: TypicaWorkspaceStore,
        layout: WorkspaceLayoutState,
        dispatcher: WorkspaceCommandDispatcher
    ) {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-rework-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        let dbURL = tempDir.appendingPathComponent("workspace.db", isDirectory: false)
        let blobsURL = tempDir.appendingPathComponent("blobs", isDirectory: true)
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()
        let layout = WorkspaceLayoutState(initialWidth: 1200)
        let dispatcher = WorkspaceCommandDispatcher(store: store, layout: layout)
        return (tempDir, bridge, store, layout, dispatcher)
    }

    func testLockVaultCommandClearsSearchHitsAndRedactsVaultDraftsThenUnlockRestores() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        _ = try ctx.bridge.setupVault(passphrase: "correct horse battery staple")
        let vaultFolder = try ctx.store.createFolder(name: "Vault", isVault: true)
        let vaultItem = try ctx.store.createItem(
            title: "Vault Secret Title",
            content: "Top secret recovery key alpha",
            folderId: vaultFolder.id,
            encrypt: true
        )
        let publicItem = try ctx.store.createItem(
            title: "Public Alpha",
            content: "Unencrypted recovery notes",
            encrypt: false
        )

        XCTAssertTrue(ctx.dispatcher.selectItem(vaultItem.item.id))
        XCTAssertEqual(ctx.layout.editorTitleDraft, "Vault Secret Title")
        XCTAssertEqual(ctx.layout.editorContentDraft, "Top secret recovery key alpha")

        ctx.layout.editorTitleDraft = "Unsaved Vault Secret Edit"
        ctx.layout.editorContentDraft = "Unsaved Top Secret Body"
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)

        ctx.store.performSearch("recovery")
        XCTAssertTrue(ctx.store.searchHits.contains(where: { $0.itemId == vaultItem.item.id && $0.fromVault }))
        XCTAssertTrue(ctx.store.searchHits.contains(where: { $0.itemId == publicItem.item.id }))

        ctx.dispatcher.execute(commandId: "app.lock_vault")

        XCTAssertFalse(ctx.store.vaultUnlocked)
        XCTAssertTrue(ctx.store.searchHits.isEmpty)
        XCTAssertEqual(ctx.store.searchQuery, "")
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.decryptionLocked, true)
        XCTAssertNil(ctx.store.selectedItemDetail?.item.contentInline)
        XCTAssertEqual(ctx.layout.editorTitleDraft, "")
        XCTAssertEqual(ctx.layout.editorContentDraft, "")
        XCTAssertEqual(ctx.layout.editorCleanTitle, "")
        XCTAssertEqual(ctx.layout.editorCleanContent, "")
        XCTAssertTrue(ctx.layout.editorDraftLocked)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)

        XCTAssertTrue(try ctx.store.unlockVault(passphrase: "correct horse battery staple"))
        XCTAssertTrue(ctx.store.vaultUnlocked)
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.decryptionLocked, false)
        XCTAssertEqual(ctx.layout.editorTitleDraft, "Vault Secret Title")
        XCTAssertEqual(ctx.layout.editorContentDraft, "Top secret recovery key alpha")
        XCTAssertFalse(ctx.layout.editorDraftLocked)
        XCTAssertEqual(ctx.layout.editorDraftBaseRevision, vaultItem.item.revision)

        ctx.store.performSearch("recovery")
        XCTAssertFalse(ctx.store.searchHits.isEmpty)
        ctx.store.lockVault()
        XCTAssertTrue(ctx.store.searchHits.isEmpty)
        XCTAssertEqual(ctx.layout.editorTitleDraft, "")
        XCTAssertEqual(ctx.layout.editorContentDraft, "")
        XCTAssertTrue(ctx.layout.editorDraftLocked)
    }

    func testLockVaultPreservesDirtyPublicItemDraftWhileClearingSearchHits() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        _ = try ctx.bridge.setupVault(passphrase: "correct horse battery staple")
        let vaultFolder = try ctx.store.createFolder(name: "Vault", isVault: true)
        _ = try ctx.store.createItem(
            title: "Vault Item",
            content: "Secret needle",
            folderId: vaultFolder.id,
            encrypt: true
        )
        let publicItem = try ctx.store.createItem(
            title: "Public Item",
            content: "Public needle",
            encrypt: false
        )

        XCTAssertTrue(ctx.dispatcher.selectItem(publicItem.item.id))
        ctx.layout.editorTitleDraft = "Public Edited Title"
        ctx.layout.editorContentDraft = "Public Edited Body"

        ctx.store.performSearch("needle")
        XCTAssertFalse(ctx.store.searchHits.isEmpty)

        ctx.dispatcher.execute(commandId: "app.lock_vault")

        XCTAssertFalse(ctx.store.vaultUnlocked)
        XCTAssertTrue(ctx.store.searchHits.isEmpty)
        XCTAssertEqual(ctx.layout.editorTitleDraft, "Public Edited Title")
        XCTAssertEqual(ctx.layout.editorContentDraft, "Public Edited Body")
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)
        XCTAssertFalse(ctx.layout.editorDraftLocked)
    }

    func testNewNoteAndQuickCaptureCommitPendingEditsBeforeSwitchingSelection() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let first = try ctx.store.createItem(title: "First Note", content: "Original 1")
        ctx.layout.applyItemDetail(first)

        ctx.layout.editorTitleDraft = "First Note Edited"
        ctx.layout.editorContentDraft = "Saved via New Note"
        ctx.dispatcher.execute(commandId: "item.new")

        let reloadedFirst = try ctx.bridge.getItem(id: first.item.id)
        XCTAssertEqual(reloadedFirst?.item.title, "First Note Edited")
        XCTAssertEqual(reloadedFirst?.item.contentInline, "Saved via New Note")
        XCTAssertEqual(reloadedFirst?.item.revision, 2)

        let secondId = try XCTUnwrap(ctx.store.selectedItemId)
        XCTAssertNotEqual(secondId, first.item.id)
        XCTAssertEqual(ctx.layout.selectedItemId, secondId)
        XCTAssertEqual(ctx.layout.editorTitleDraft, "Untitled Note")
        XCTAssertEqual(ctx.layout.editorContentDraft, "")
        XCTAssertEqual(ctx.layout.editorDraftBaseRevision, 1)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)

        ctx.layout.editorTitleDraft = "Second Note Edited"
        ctx.layout.editorContentDraft = "Saved via Quick Capture"
        XCTAssertTrue(ctx.dispatcher.submitQuickCapture(text: "Quick Idea\nCaptured details"))

        let reloadedSecond = try ctx.bridge.getItem(id: secondId)
        XCTAssertEqual(reloadedSecond?.item.title, "Second Note Edited")
        XCTAssertEqual(reloadedSecond?.item.contentInline, "Saved via Quick Capture")
        XCTAssertEqual(reloadedSecond?.item.revision, 2)

        let thirdId = try XCTUnwrap(ctx.store.selectedItemId)
        XCTAssertNotEqual(thirdId, secondId)
        XCTAssertEqual(ctx.layout.selectedItemId, thirdId)
        XCTAssertEqual(ctx.layout.editorTitleDraft, "Quick Idea")
        XCTAssertEqual(ctx.layout.editorContentDraft, "Quick Idea\nCaptured details")
        XCTAssertEqual(ctx.layout.editorDraftBaseRevision, 1)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)
    }

    func testNewNoteQuickCaptureSelectAndPinTogglePreserveDirtyDraftOnRevisionConflict() async throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let noteA = try ctx.store.createItem(title: "Note A", content: "Content A1")
        let noteB = try ctx.store.createItem(title: "Note B", content: "Content B1")
        XCTAssertTrue(ctx.dispatcher.selectItem(noteA.item.id))
        XCTAssertEqual(ctx.layout.editorDraftBaseRevision, 1)

        ctx.layout.editorTitleDraft = "Local Pending Title"
        ctx.layout.editorContentDraft = "Local Pending Content"
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)

        let synced = try ctx.bridge.patchItem(
            id: noteA.item.id,
            patch: WorkspaceItemPatch(
                title: "Remote Synced Title",
                contentInline: "Remote Synced Content",
                baseRevision: 1
            )
        )
        XCTAssertEqual(synced.item.revision, 2)
        await ctx.store.refreshFromStorage()

        let countBefore = ctx.store.items.count

        ctx.dispatcher.execute(commandId: "item.new")
        XCTAssertEqual(ctx.store.items.count, countBefore)
        XCTAssertEqual(ctx.store.selectedItemId, noteA.item.id)
        XCTAssertEqual(ctx.layout.selectedItemId, noteA.item.id)
        XCTAssertEqual(ctx.layout.editorTitleDraft, "Local Pending Title")
        XCTAssertEqual(ctx.layout.editorContentDraft, "Local Pending Content")
        XCTAssertEqual(ctx.layout.editorDraftBaseRevision, 1)
        XCTAssertNotNil(ctx.store.lastError)

        ctx.store.lastError = nil
        XCTAssertFalse(ctx.dispatcher.submitQuickCapture(text: "Blocked Quick Capture"))
        XCTAssertEqual(ctx.store.items.count, countBefore)
        XCTAssertEqual(ctx.store.selectedItemId, noteA.item.id)
        XCTAssertEqual(ctx.layout.selectedItemId, noteA.item.id)
        XCTAssertEqual(ctx.layout.editorTitleDraft, "Local Pending Title")
        XCTAssertEqual(ctx.layout.editorContentDraft, "Local Pending Content")
        XCTAssertEqual(ctx.layout.editorDraftBaseRevision, 1)
        XCTAssertNotNil(ctx.store.lastError)

        ctx.store.lastError = nil
        XCTAssertFalse(ctx.dispatcher.selectItem(noteB.item.id))
        XCTAssertEqual(ctx.store.selectedItemId, noteA.item.id)
        XCTAssertEqual(ctx.layout.selectedItemId, noteA.item.id)
        XCTAssertEqual(ctx.layout.editorTitleDraft, "Local Pending Title")
        XCTAssertEqual(ctx.layout.editorContentDraft, "Local Pending Content")
        XCTAssertEqual(ctx.layout.editorDraftBaseRevision, 1)
        XCTAssertNotNil(ctx.store.lastError)

        ctx.store.lastError = nil
        ctx.dispatcher.execute(commandId: "item.pin_toggle")
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.pinned, false)
        XCTAssertEqual(ctx.layout.editorTitleDraft, "Local Pending Title")
        XCTAssertEqual(ctx.layout.editorContentDraft, "Local Pending Content")
        XCTAssertEqual(ctx.layout.editorDraftBaseRevision, 1)
        XCTAssertNotNil(ctx.store.lastError)

        let storedAfterAttempts = try ctx.bridge.getItem(id: noteA.item.id)
        XCTAssertEqual(storedAfterAttempts?.item.title, "Remote Synced Title")
        XCTAssertEqual(storedAfterAttempts?.item.contentInline, "Remote Synced Content")
        XCTAssertEqual(storedAfterAttempts?.item.revision, 2)
    }

    func testRefreshFromStorageReconcilesCleanDraftsAndRetainsBaseRevisionForDirtyDrafts() async throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let note = try ctx.store.createItem(title: "V1", content: "Body V1")
        ctx.layout.applyItemDetail(note)
        XCTAssertEqual(ctx.layout.editorDraftBaseRevision, 1)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)

        _ = try ctx.bridge.patchItem(
            id: note.item.id,
            patch: WorkspaceItemPatch(
                title: "V2 Synced",
                contentInline: "Body V2 Synced",
                baseRevision: 1
            )
        )
        await ctx.store.refreshFromStorage()

        XCTAssertEqual(ctx.store.selectedItemDetail?.item.revision, 2)
        XCTAssertEqual(ctx.layout.editorTitleDraft, "V2 Synced")
        XCTAssertEqual(ctx.layout.editorContentDraft, "Body V2 Synced")
        XCTAssertEqual(ctx.layout.editorDraftBaseRevision, 2)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)

        ctx.layout.editorTitleDraft = "V2 Local Dirty"
        ctx.layout.editorContentDraft = "Body V2 Local Dirty"
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)

        _ = try ctx.bridge.patchItem(
            id: note.item.id,
            patch: WorkspaceItemPatch(
                title: "V3 Synced",
                contentInline: "Body V3 Synced",
                baseRevision: 2
            )
        )
        await ctx.store.refreshFromStorage()

        XCTAssertEqual(ctx.store.selectedItemDetail?.item.revision, 3)
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.title, "V3 Synced")
        XCTAssertEqual(ctx.layout.editorTitleDraft, "V2 Local Dirty")
        XCTAssertEqual(ctx.layout.editorContentDraft, "Body V2 Local Dirty")
        XCTAssertEqual(ctx.layout.editorDraftBaseRevision, 2)
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)

        XCTAssertFalse(ctx.dispatcher.saveCurrentDraft())
        XCTAssertNotNil(ctx.store.lastError)
        XCTAssertEqual(ctx.layout.editorTitleDraft, "V2 Local Dirty")
        XCTAssertEqual(ctx.layout.editorContentDraft, "Body V2 Local Dirty")
        XCTAssertEqual(ctx.layout.editorDraftBaseRevision, 2)

        let stored = try ctx.bridge.getItem(id: note.item.id)
        XCTAssertEqual(stored?.item.revision, 3)
        XCTAssertEqual(stored?.item.title, "V3 Synced")
        XCTAssertEqual(stored?.item.contentInline, "Body V3 Synced")

        XCTAssertThrowsError(
            try ctx.store.updateSelectedItem(
                title: "Stale Direct Patch",
                content: "Should Conflict",
                baseRevision: 2
            )
        ) { error in
            guard case WorkspaceError.conflict = error else {
                return XCTFail("Expected WorkspaceError.conflict, got \(error)")
            }
        }
    }
}

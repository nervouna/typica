import Foundation
import XCTest
@testable import TypicaCore

final class TypicaBridgeTests: XCTestCase {
    private var tempRoot: URL!
    private var dbURL: URL!
    private var blobsURL: URL!

    override func setUpWithError() throws {
        tempRoot = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-bridge-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempRoot, withIntermediateDirectories: true)
        dbURL = tempRoot.appendingPathComponent("workspace.db", isDirectory: false)
        blobsURL = tempRoot.appendingPathComponent("blobs", isDirectory: true)
    }

    override func tearDownWithError() throws {
        if let tempRoot {
            try? FileManager.default.removeItem(at: tempRoot)
        }
    }

    func testFolderTagItemCrudAndBacklinksRoundTrip() throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)

        let notesFolder = try bridge.createFolder(name: "Research", parentId: nil, isVault: false)
        let subFolder = try bridge.createFolder(name: "Papers", parentId: notesFolder.id, isVault: false)
        let listedFolders = try bridge.listFolders(parentId: nil, includeDeleted: false)
        XCTAssertEqual(listedFolders.count, 2)
        XCTAssertTrue(listedFolders.contains(where: { $0.id == notesFolder.id && $0.name == "Research" }))
        XCTAssertTrue(listedFolders.contains(where: { $0.id == subFolder.id && $0.parentId == notesFolder.id }))

        let createdTag = try bridge.createTag(name: "ml/systems", color: "#2563EB")
        let tags = try bridge.listTags(query: "ml", includeDeleted: false)
        XCTAssertEqual(tags.map(\.id), [createdTag.id])

        let targetDetail = try bridge.createItem(
            WorkspaceItemCreate(
                kind: .markdown,
                title: "Target Note",
                contentInline: "Core architecture details.",
                folderId: notesFolder.id,
                tagNames: ["architecture"],
                pinned: true,
                encrypt: false
            )
        )
        XCTAssertEqual(targetDetail.item.title, "Target Note")
        XCTAssertTrue(targetDetail.item.pinned)
        XCTAssertEqual(targetDetail.tags.map(\.name), ["architecture"])

        let sourceDetail = try bridge.createItem(
            WorkspaceItemCreate(
                kind: .markdown,
                title: "Source Note",
                contentInline: "See [[\(targetDetail.item.id)|Target Note]] for more.",
                folderId: subFolder.id,
                tagNames: ["ml/systems"],
                pinned: false,
                encrypt: false
            )
        )
        XCTAssertEqual(sourceDetail.outgoingLinks.count, 1)
        XCTAssertEqual(sourceDetail.outgoingLinks.first?.item.id, targetDetail.item.id)

        let backlinks = try bridge.getBacklinks(itemId: targetDetail.item.id)
        XCTAssertEqual(backlinks.count, 1)
        XCTAssertEqual(backlinks.first?.item.id, sourceDetail.item.id)

        let fetched = try bridge.getItem(id: targetDetail.item.id)
        XCTAssertEqual(fetched?.item.id, targetDetail.item.id)

        let patched = try bridge.patchItem(
            id: targetDetail.item.id,
            patch: WorkspaceItemPatch(
                title: "Target Note Updated",
                contentInline: "Updated architecture details.",
                pinned: false,
                tagNames: ["architecture", "swift"],
                baseRevision: targetDetail.item.revision
            )
        )
        XCTAssertEqual(patched.item.title, "Target Note Updated")
        XCTAssertEqual(patched.item.revision, 2)
        XCTAssertFalse(patched.item.pinned)
        XCTAssertEqual(Set(patched.tags.map(\.name)), Set(["architecture", "swift"]))

        let filtered = try bridge.listItems(WorkspaceItemFilter(folderId: subFolder.id))
        XCTAssertEqual(filtered.map(\.id), [sourceDetail.item.id])

        try bridge.deleteItem(id: sourceDetail.item.id, permanent: false)
        let activeAfterDelete = try bridge.listItems(WorkspaceItemFilter(includeDeleted: false))
        XCTAssertFalse(activeAfterDelete.contains(where: { $0.id == sourceDetail.item.id }))

        try bridge.deleteFolder(id: subFolder.id, permanent: false)
        let activeFolders = try bridge.listFolders(parentId: nil, includeDeleted: false)
        XCTAssertEqual(activeFolders.map(\.id), [notesFolder.id])
    }

    func testRevisionsAndRestoreRoundTrip() throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let created = try bridge.createItem(
            WorkspaceItemCreate(
                kind: .plaintext,
                title: "Draft V1",
                contentInline: "Initial paragraph"
            )
        )
        let updated = try bridge.patchItem(
            id: created.item.id,
            patch: WorkspaceItemPatch(
                title: "Draft V2",
                contentInline: "Revised paragraph",
                baseRevision: created.item.revision
            )
        )
        let revisions = try bridge.listItemRevisions(itemId: created.item.id)
        XCTAssertEqual(revisions.count, 2)
        XCTAssertEqual(revisions.map(\.revision), [2, 1])

        let restored = try bridge.restoreItemRevision(itemId: created.item.id, revision: 1)
        XCTAssertEqual(restored.item.title, "Draft V1")
        XCTAssertEqual(restored.item.contentInline, "Initial paragraph")
        XCTAssertGreaterThan(restored.item.revision, updated.item.revision)
    }

    func testFts5AndE2eeVaultSearchAndLocking() throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        _ = try bridge.setupVault(passphrase: "correct horse battery staple")
        XCTAssertTrue(bridge.isVaultUnlocked())

        let vaultFolder = try bridge.createFolder(name: "Private Vault", parentId: nil, isVault: true)
        let plainItem = try bridge.createItem(
            WorkspaceItemCreate(
                kind: .markdown,
                title: "Public Espresso Recipe",
                contentInline: "Single origin typica extraction notes."
            )
        )
        let vaultItem = try bridge.createItem(
            WorkspaceItemCreate(
                kind: .markdown,
                title: "Secret Passphrase Backup",
                contentInline: "Single origin typica vault recovery memo.",
                folderId: vaultFolder.id,
                encrypt: true
            )
        )
        XCTAssertEqual(vaultItem.item.encryptionMode, .e2eeV1)
        XCTAssertFalse(vaultItem.item.decryptionLocked)

        let hitsUnlocked = try bridge.search(query: "typica")
        XCTAssertTrue(hitsUnlocked.contains(where: { $0.itemId == plainItem.item.id && !$0.fromVault }))
        XCTAssertTrue(hitsUnlocked.contains(where: { $0.itemId == vaultItem.item.id && $0.fromVault }))

        bridge.lockVault()
        XCTAssertFalse(bridge.isVaultUnlocked())

        let lockedDetail = try bridge.getItem(id: vaultItem.item.id)
        XCTAssertEqual(lockedDetail?.item.decryptionLocked, true)
        XCTAssertNil(lockedDetail?.item.contentInline)

        let hitsLocked = try bridge.search(query: "typica")
        XCTAssertTrue(hitsLocked.contains(where: { $0.itemId == plainItem.item.id }))
        XCTAssertFalse(hitsLocked.contains(where: { $0.itemId == vaultItem.item.id }))

        XCTAssertFalse(try bridge.unlockVault(passphrase: "wrong passphrase"))
        XCTAssertTrue(try bridge.unlockVault(passphrase: "correct horse battery staple"))

        let hitsRelocked = try bridge.search(query: "typica")
        XCTAssertTrue(hitsRelocked.contains(where: { $0.itemId == vaultItem.item.id && $0.fromVault }))
    }

    func testSyncOutboxAndOfflineTriggerStatus() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        _ = try bridge.createItem(
            WorkspaceItemCreate(
                kind: .markdown,
                title: "Offline Queued Note",
                contentInline: "Pending outbox sync."
            )
        )
        let pending = try bridge.outboxPendingCount()
        XCTAssertGreaterThanOrEqual(pending, 1)

        let store = await MainActor.run { TypicaWorkspaceStore(bridge: bridge) }
        try await MainActor.run {
            try store.bootstrapColdStart()
        }
        let initialOutbox = await MainActor.run { store.syncStatus.outboxPending }
        XCTAssertEqual(initialOutbox, pending)

        try await MainActor.run {
            try store.configureSync(
                WorkspaceSyncConfig(
                    baseUrl: "http://127.0.0.1:9",
                    bearerToken: "test-token",
                    deviceId: "mac-test"
                )
            )
        }
        await store.triggerSync()

        let finalStatus = await MainActor.run { store.syncStatus }
        XCTAssertTrue(finalStatus.isConfigured)
        XCTAssertFalse(finalStatus.isSyncing)
        XCTAssertNotNil(finalStatus.lastError)
        XCTAssertEqual(finalStatus.outboxPending, pending)
    }

    func testLastOpenItemAndWalPersistenceAcrossReopen() throws {
        let createdId: String
        do {
            let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
            let created = try bridge.createItem(
                WorkspaceItemCreate(
                    kind: .markdown,
                    title: "Persisted Note",
                    contentInline: "Saved in SQLite WAL."
                )
            )
            createdId = created.item.id
            try bridge.setLastOpenItemId(createdId)
            _ = try bridge.setConfig(key: "theme.active", valueJson: "\"dark\"")
            _ = try bridge.setConfig(key: "editor.keymap_mode", valueJson: "\"vim\"")
        }

        let reopened = try TypicaWorkspaceBridge.openAndColdStart(
            databaseURL: dbURL,
            blobsDirectoryURL: blobsURL
        )
        XCTAssertEqual(reopened.timing.snapshot.lastOpenItemId, createdId)
        XCTAssertEqual(reopened.timing.snapshot.lastOpenItem?.item.title, "Persisted Note")
        XCTAssertEqual(reopened.timing.snapshot.theme.id, "dark")
        XCTAssertEqual(reopened.timing.snapshot.keymapMode, .vim)
        XCTAssertEqual(try reopened.bridge.getConfig(key: "theme.active"), "\"dark\"")

        try reopened.bridge.setLocalPin("246810")
        XCTAssertFalse(try reopened.bridge.verifyLocalPin("000000"))
        XCTAssertTrue(try reopened.bridge.verifyLocalPin("246810"))

        let presets = TypicaWorkspaceBridge.builtinThemes()
        XCTAssertTrue(presets.contains(where: { $0.id == "light" }))
        XCTAssertTrue(presets.contains(where: { $0.id == "dark" }))
        XCTAssertEqual(try TypicaWorkspaceBridge.resolveTheme(id: "high-contrast").id, "high-contrast")
    }
}

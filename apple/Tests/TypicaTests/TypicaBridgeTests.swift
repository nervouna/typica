import CryptoKit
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

    func testFfiBlobUploadFetchAndThumbnailUploadFetchAndCacheRoundTrip() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_ffi_test")
        defer { server.stop() }

        let dir1 = tempRoot.appendingPathComponent("ws1", isDirectory: true)
        let dir2 = tempRoot.appendingPathComponent("ws2", isDirectory: true)
        let bridge1 = try TypicaWorkspaceBridge(
            databaseURL: dir1.appendingPathComponent("w1.db"),
            blobsDirectoryURL: dir1.appendingPathComponent("blobs")
        )
        let bridge2 = try TypicaWorkspaceBridge(
            databaseURL: dir2.appendingPathComponent("w2.db"),
            blobsDirectoryURL: dir2.appendingPathComponent("blobs")
        )

        let syncCfg = WorkspaceSyncConfig(
            baseUrl: server.baseURL,
            bearerToken: "pat_ffi_test",
            deviceId: "apple-test"
        )
        try bridge1.configureSync(syncCfg)
        try bridge2.configureSync(syncCfg)

        let mediaBytes = Data("typica-ffi-media-payload-2026".utf8)
        let sha = try bridge1.registerLocalBlob(mimeType: "image/jpeg", bytes: mediaBytes, pinned: false)
        try await bridge1.uploadBlobAsync(sha256: sha)
        XCTAssertEqual(server.storedBlob(sha256: sha), mediaBytes)

        let thumbBytes = Data([0x52, 0x49, 0x46, 0x46, 0x01, 0x02, 0x03, 0x04])
        try await bridge1.uploadBlobThumbnailAsync(sha256: sha, bytes: thumbBytes, mimeType: "image/webp")
        XCTAssertEqual(server.storedThumbnail(sha256: sha), thumbBytes)
        XCTAssertEqual(try bridge1.getCachedBlobThumbnail(sha256: sha), thumbBytes)

        XCTAssertNil(try bridge2.getCachedBlob(sha256: sha))
        XCTAssertNil(try bridge2.getCachedBlobThumbnail(sha256: sha))

        let fetchedBlob = try await bridge2.fetchBlobAsync(sha256: sha, pinned: true)
        XCTAssertEqual(fetchedBlob, mediaBytes)
        XCTAssertEqual(try bridge2.getCachedBlob(sha256: sha), mediaBytes)
        XCTAssertEqual(server.requestCount(method: "GET", path: "/v1/blobs/\(sha)"), 1)

        let cachedBlobAgain = try await bridge2.fetchBlobAsync(sha256: sha, pinned: true)
        XCTAssertEqual(cachedBlobAgain, mediaBytes)
        XCTAssertEqual(server.requestCount(method: "GET", path: "/v1/blobs/\(sha)"), 1)

        let fetchedThumb = try await bridge2.fetchBlobThumbnailAsync(sha256: sha)
        XCTAssertEqual(fetchedThumb, thumbBytes)
        XCTAssertEqual(try bridge2.getCachedBlobThumbnail(sha256: sha), thumbBytes)
        XCTAssertEqual(server.requestCount(method: "GET", path: "/v1/blobs/\(sha)/thumb"), 1)

        let loadedCached = try await bridge2.loadBlobThumbnailAsync(sha256: sha)
        XCTAssertEqual(loadedCached?.bytes, thumbBytes)
        XCTAssertEqual(loadedCached?.fromCache, true)
        XCTAssertEqual(server.requestCount(method: "GET", path: "/v1/blobs/\(sha)/thumb"), 1)

        let missingSha = SHA256.hash(data: Data("missing-thumb".utf8)).map { String(format: "%02x", $0) }.joined()
        let missingThumb = try await bridge2.fetchBlobThumbnailAsync(sha256: missingSha)
        XCTAssertNil(missingThumb)
    }

    func testFfiWatchSyncOnceReceivesWebSocketEventAndUpdatesStore() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_watch_test")
        defer { server.stop() }

        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = await MainActor.run { TypicaWorkspaceStore(bridge: bridge) }
        try await MainActor.run {
            try store.bootstrapColdStart()
            try store.configureSync(
                WorkspaceSyncConfig(
                    baseUrl: server.baseURL,
                    bearerToken: "pat_watch_test",
                    deviceId: "apple-watch-test"
                )
            )
        }

        let triggerTask = Task.detached {
            for _ in 0..<100 {
                if server.wsConnectionCount() >= 1 {
                    break
                }
                try await Task.sleep(nanoseconds: 20_000_000)
            }
            let seq = server.seedItem(
                id: "watch-synced-item-1",
                kind: "markdown",
                mimeType: "text/markdown",
                title: "Live WebSocket Note",
                contentInline: "Arrived via watchSyncOnce."
            )
            server.broadcastWsItemUpsert(seq: seq, itemId: "watch-synced-item-1")
        }

        let report = await store.watchSyncOnce(maxEvents: 1, timeoutSecs: 5, pullOnly: false)
        _ = try await triggerTask.value

        let unwrapped = try XCTUnwrap(report)
        XCTAssertEqual(unwrapped.eventsReceived, 1)
        XCTAssertGreaterThanOrEqual(unwrapped.pullsRun, 1)
        XCTAssertGreaterThanOrEqual(unwrapped.lastSyncedSeq, 1)
        XCTAssertEqual(unwrapped.stopReason, "max_events")

        let syncedItem = try bridge.getItem(id: "watch-synced-item-1")
        XCTAssertEqual(syncedItem?.item.title, "Live WebSocket Note")
        let storeContainsItem = await MainActor.run {
            store.items.contains(where: { $0.id == "watch-synced-item-1" })
        }
        XCTAssertTrue(storeContainsItem)

        let timeoutReport = try await bridge.watchSyncOnceAsync(maxEvents: 5, timeoutSecs: 1, pullOnly: true)
        XCTAssertEqual(timeoutReport.eventsReceived, 0)
        XCTAssertEqual(timeoutReport.stopReason, "timeout")
    }

    func testConfigAndGlobalAiPolicyBridgeSyncAndAsyncRoundTripAndConflict() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_cfg_bridge")
        defer { server.stop() }

        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        try bridge.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_cfg_bridge",
                deviceId: "apple-cfg-bridge"
            )
        )

        XCTAssertNil(try bridge.getCachedConfig(key: "theme.active"))
        XCTAssertTrue(try bridge.listCachedConfigs().isEmpty)

        let initialCachedAi = try bridge.getCachedAiGlobalEnabled()
        XCTAssertEqual(initialCachedAi.key, TypicaWorkspaceBridge.aiGlobalEnabledConfigKey)
        XCTAssertTrue(initialCachedAi.enabled)
        XCTAssertFalse(initialCachedAi.configured)
        XCTAssertNil(initialCachedAi.revision)

        let initialRemoteConfig = try bridge.getRemoteConfig(key: "theme.active")
        XCTAssertNil(initialRemoteConfig)

        let initialRemoteAi = try bridge.getAiGlobalEnabled()
        XCTAssertTrue(initialRemoteAi.enabled)
        XCTAssertFalse(initialRemoteAi.configured)
        XCTAssertNil(initialRemoteAi.revision)

        let createdRemote = try bridge.putRemoteConfig(
            key: "theme.active",
            valueJson: "\"dark\"",
            baseRevision: nil
        )
        XCTAssertEqual(createdRemote.key, "theme.active")
        XCTAssertEqual(createdRemote.valueJson, "\"dark\"")
        XCTAssertEqual(createdRemote.revision, 1)

        let fetchedAsync = try await bridge.getRemoteConfigAsync(key: "theme.active")
        XCTAssertEqual(fetchedAsync?.valueJson, "\"dark\"")
        XCTAssertEqual(fetchedAsync?.revision, 1)

        let cachedTheme = try await bridge.getCachedConfigAsync(key: "theme.active")
        XCTAssertEqual(cachedTheme?.revision, 1)
        let listedThemes = try await bridge.listCachedConfigsAsync(prefix: "theme.")
        XCTAssertEqual(listedThemes.map(\.key), ["theme.active"])

        do {
            _ = try await bridge.putRemoteConfigAsync(
                key: "theme.active",
                valueJson: "\"light\"",
                baseRevision: 99
            )
            XCTFail("Expected 409 conflict for stale baseRevision")
        } catch let error as WorkspaceError {
            guard case .conflict = error else {
                return XCTFail("Expected conflict error, got \(error)")
            }
        }

        let updatedRemote = try await bridge.putRemoteConfigAsync(
            key: "theme.active",
            valueJson: "\"high-contrast\"",
            baseRevision: 1
        )
        XCTAssertEqual(updatedRemote.revision, 2)
        XCTAssertEqual(updatedRemote.valueJson, "\"high-contrast\"")

        let disabledAi = try await bridge.setAiGlobalEnabledAsync(false, baseRevision: nil)
        XCTAssertFalse(disabledAi.enabled)
        XCTAssertTrue(disabledAi.configured)
        XCTAssertEqual(disabledAi.revision, 1)

        let fetchedAiAsync = try await bridge.getAiGlobalEnabledAsync()
        XCTAssertFalse(fetchedAiAsync.enabled)
        XCTAssertTrue(fetchedAiAsync.configured)
        XCTAssertEqual(fetchedAiAsync.revision, 1)

        let cachedAiAsync = try await bridge.getCachedAiGlobalEnabledAsync()
        XCTAssertFalse(cachedAiAsync.enabled)
        XCTAssertEqual(cachedAiAsync.revision, 1)

        do {
            _ = try bridge.setAiGlobalEnabled(true, baseRevision: 42)
            XCTFail("Expected 409 conflict for stale AI policy revision")
        } catch let error as WorkspaceError {
            guard case .conflict = error else {
                return XCTFail("Expected conflict error, got \(error)")
            }
        }

        let reenabledAi = try bridge.setAiGlobalEnabled(true, baseRevision: 1)
        XCTAssertTrue(reenabledAi.enabled)
        XCTAssertEqual(reenabledAi.revision, 2)

        let localDisabled = try bridge.setLocalAiGlobalEnabled(false, baseRevision: 2)
        XCTAssertFalse(localDisabled.enabled)
        XCTAssertEqual(localDisabled.revision, 3)

        let localReenabled = try await bridge.setLocalAiGlobalEnabledAsync(true, baseRevision: nil)
        XCTAssertTrue(localReenabled.enabled)
        XCTAssertEqual(localReenabled.revision, 4)
    }
}

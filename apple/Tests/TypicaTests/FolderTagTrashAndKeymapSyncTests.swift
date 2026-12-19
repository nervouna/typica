import Foundation
import SwiftUI
import XCTest
@testable import TypicaCore
@testable import TypicaEditor
@testable import TypicaSettings
@testable import TypicaUI

@MainActor
final class FolderTagTrashAndKeymapSyncTests: XCTestCase {
    private func makeWorkspace() throws -> (
        tempDir: URL,
        dbURL: URL,
        blobsURL: URL,
        bridge: TypicaWorkspaceBridge,
        store: TypicaWorkspaceStore,
        layout: WorkspaceLayoutState,
        dispatcher: WorkspaceCommandDispatcher
    ) {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-org-keymap-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        let dbURL = tempDir.appendingPathComponent("workspace.db", isDirectory: false)
        let blobsURL = tempDir.appendingPathComponent("blobs", isDirectory: true)
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()
        let layout = WorkspaceLayoutState(initialWidth: 1200)
        let dispatcher = WorkspaceCommandDispatcher(store: store, layout: layout)
        return (tempDir, dbURL, blobsURL, bridge, store, layout, dispatcher)
    }

    func testFolderUpdateMoveAiPolicyVaultIsolationAndDelete() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let root = try ctx.store.createFolder(name: "Root", parentId: nil, isVault: false)
        let child = try ctx.store.createFolder(name: "Notes", parentId: root.id, isVault: false)
        let secondParent = try ctx.store.createFolder(name: "Archive", parentId: nil, isVault: false)
        XCTAssertEqual(child.aiIndexPolicy, .inherit)

        let renamed = try ctx.store.updateFolder(
            id: child.id,
            patch: WorkspaceFolderPatch(
                name: "Research Notes",
                parentId: secondParent.id,
                icon: "book",
                sortOrder: 42,
                aiIndexPolicy: .enabled
            )
        )
        XCTAssertEqual(renamed.name, "Research Notes")
        XCTAssertEqual(renamed.parentId, secondParent.id)
        XCTAssertEqual(renamed.icon, "book")
        XCTAssertEqual(renamed.sortOrder, 42)
        XCTAssertEqual(renamed.aiIndexPolicy, .enabled)
        XCTAssertTrue(ctx.store.folders.contains(where: { $0.id == child.id && $0.name == "Research Notes" && $0.aiIndexPolicy == .enabled }))

        let cleared = try ctx.store.updateFolder(
            id: child.id,
            patch: WorkspaceFolderPatch(
                clearParent: true,
                clearIcon: true,
                aiIndexPolicy: .disabled
            )
        )
        XCTAssertNil(cleared.parentId)
        XCTAssertNil(cleared.icon)
        XCTAssertEqual(cleared.aiIndexPolicy, .disabled)

        let validParentsForRoot = ctx.store.validParentFolders(forFolderId: root.id)
        XCTAssertFalse(validParentsForRoot.contains(where: { $0.id == root.id }))

        _ = try ctx.store.setupVault(passphrase: "vault-pass-123")
        let vaultFolder = try ctx.store.createFolder(name: "Vault", parentId: nil, isVault: true)
        let plainParent = try ctx.store.createFolder(name: "PlainParent", parentId: nil, isVault: false)
        _ = try ctx.store.createItem(title: "Plain Note", content: "unencrypted", folderId: plainParent.id)

        XCTAssertThrowsError(
            try ctx.store.updateFolder(
                id: plainParent.id,
                patch: WorkspaceFolderPatch(parentId: vaultFolder.id)
            )
        ) { error in
            guard case WorkspaceError.invalidInput = error else {
                return XCTFail("Expected invalidInput for moving unencrypted items into vault, got \(error)")
            }
        }

        ctx.store.selectFolder(child.id)
        XCTAssertEqual(ctx.store.selectedFolderId, child.id)
        try ctx.store.deleteFolder(id: child.id, permanent: false)
        XCTAssertNil(ctx.store.selectedFolderId)
        XCTAssertFalse(ctx.store.folders.contains(where: { $0.id == child.id }))
        let deletedFolders = try ctx.bridge.listFolders(includeDeleted: true).filter { $0.deletedAt != nil }
        XCTAssertTrue(deletedFolders.contains(where: { $0.id == child.id }))

        try ctx.store.deleteFolder(id: child.id, permanent: true)
        let allFoldersAfterPurge = try ctx.bridge.listFolders(includeDeleted: true)
        XCTAssertFalse(allFoldersAfterPurge.contains(where: { $0.id == child.id }))
    }

    func testTagCreateDeleteAndItemTagAssignmentChips() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let alphaTag = try ctx.store.createTag(name: "alpha", color: "#2563EB")
        let betaTag = try ctx.store.createTag(name: "beta", color: "#15803D")
        XCTAssertEqual(Set(ctx.store.tags.map(\.name)), Set(["alpha", "beta"]))

        let note = try ctx.store.createItem(title: "Tagged Note", content: "Body", tagNames: ["alpha"])
        XCTAssertEqual(note.tags.map(\.name), ["alpha"])

        let afterAdd = try ctx.store.addTagToSelectedItem("beta")
        XCTAssertEqual(Set(afterAdd?.tags.map(\.name) ?? []), Set(["alpha", "beta"]))

        ctx.store.selectTag("beta")
        XCTAssertEqual(ctx.store.items.map(\.id), [note.item.id])

        let afterRemove = try ctx.store.removeTagFromSelectedItem("beta")
        XCTAssertEqual(afterRemove?.tags.map(\.name), ["alpha"])
        XCTAssertTrue(ctx.store.items.isEmpty)

        ctx.store.selectTag("alpha")
        XCTAssertEqual(ctx.store.selectedTagName, "alpha")
        try ctx.store.deleteTag(id: alphaTag.id, permanent: false)
        XCTAssertNil(ctx.store.selectedTagName)
        XCTAssertFalse(ctx.store.tags.contains(where: { $0.id == alphaTag.id }))
        let softDeletedTags = try ctx.bridge.listTags(includeDeleted: true).filter { $0.deletedAt != nil }
        XCTAssertTrue(softDeletedTags.contains(where: { $0.id == alphaTag.id }))
        let refreshedNote = try ctx.bridge.getItem(id: note.item.id)
        XCTAssertFalse(refreshedNote?.tags.contains(where: { $0.id == alphaTag.id }) ?? true)

        try ctx.store.deleteTag(id: betaTag.id, permanent: true)
        let allTagsAfterPurge = try ctx.bridge.listTags(includeDeleted: true)
        XCTAssertFalse(allTagsAfterPurge.contains(where: { $0.id == betaTag.id }))
    }

    func testTrashListingBeyond200ActiveItemsAndPermanentPurge() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let trashedOld = try ctx.bridge.createItem(
            WorkspaceItemCreate(title: "Old Trashed", contentInline: "trash 1")
        )
        let trashedSecond = try ctx.bridge.createItem(
            WorkspaceItemCreate(title: "Second Trashed", contentInline: "trash 2")
        )
        try ctx.bridge.deleteItem(id: trashedOld.item.id, permanent: false)
        try ctx.bridge.deleteItem(id: trashedSecond.item.id, permanent: false)

        for index in 0..<205 {
            _ = try ctx.bridge.createItem(
                WorkspaceItemCreate(title: "Active Note \(index)", contentInline: "active \(index)")
            )
        }

        let trashedFolder = try ctx.store.createFolder(name: "Old Folder")
        try ctx.store.deleteFolder(id: trashedFolder.id, permanent: false)
        let trashedTag = try ctx.store.createTag(name: "old-tag")
        try ctx.store.deleteTag(id: trashedTag.id, permanent: false)

        ctx.store.selectTrashFilter()
        XCTAssertTrue(ctx.store.trashOnlyFilter)
        XCTAssertEqual(
            Set(ctx.store.items.map(\.id)),
            Set([trashedOld.item.id, trashedSecond.item.id])
        )
        XCTAssertTrue(ctx.store.items.allSatisfy { $0.deletedAt != nil })
        XCTAssertTrue(ctx.store.deletedFolders.contains(where: { $0.id == trashedFolder.id }))
        XCTAssertTrue(ctx.store.deletedTags.contains(where: { $0.id == trashedTag.id }))

        try ctx.store.deleteItem(id: trashedOld.item.id, permanent: true)
        XCTAssertEqual(ctx.store.items.map(\.id), [trashedSecond.item.id])
        let allWithDeleted = try ctx.bridge.listItems(WorkspaceItemFilter(includeDeleted: true, limit: 300))
        XCTAssertFalse(allWithDeleted.contains(where: { $0.id == trashedOld.item.id }))

        try ctx.store.purgeTrash()
        XCTAssertTrue(ctx.store.items.isEmpty)
        XCTAssertTrue(ctx.store.deletedFolders.isEmpty)
        XCTAssertTrue(ctx.store.deletedTags.isEmpty)
        let remainingWithDeleted = try ctx.bridge.listItems(WorkspaceItemFilter(includeDeleted: true, limit: 300))
        XCTAssertFalse(remainingWithDeleted.contains(where: { $0.id == trashedSecond.item.id }))
    }

    func testSelectTrashClearsActiveSearch() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        _ = try ctx.store.createItem(title: "Searchable Alpha", content: "alpha body")
        let trashedNote = try ctx.store.createItem(title: "Deleted Beta", content: "beta body")
        try ctx.store.deleteItem(id: trashedNote.item.id, permanent: false)

        ctx.store.performSearch("Alpha")
        XCTAssertEqual(ctx.store.searchQuery, "Alpha")
        XCTAssertFalse(ctx.store.searchHits.isEmpty)

        ctx.store.selectTrashFilter()
        XCTAssertTrue(ctx.store.trashOnlyFilter)
        XCTAssertEqual(ctx.store.searchQuery, "")
        XCTAssertTrue(ctx.store.searchHits.isEmpty)
        XCTAssertFalse(ctx.store.isSearching)
        XCTAssertNil(ctx.store.searchUsedModeLabel)
        XCTAssertNil(ctx.store.searchNotice)
        XCTAssertEqual(ctx.store.items.map(\.id), [trashedNote.item.id])
    }

    func testRestoreTrashedItemSelectionAlignmentAndDraftPreservation() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let activeNote = try ctx.store.createItem(title: "Active Note", content: "Active body")
        let trashedNote = try ctx.store.createItem(title: "Trashed Note", content: "Trashed body")
        try ctx.store.deleteItem(id: trashedNote.item.id, permanent: false)

        XCTAssertTrue(ctx.dispatcher.selectItem(activeNote.item.id))
        ctx.layout.editorTitleDraft = "Unsaved Active Title"
        ctx.layout.editorContentDraft = "Unsaved Active Body"
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)

        ctx.store.selectTrashFilter()
        let restoredNonSelected = ctx.dispatcher.restoreTrashedItem(id: trashedNote.item.id)
        XCTAssertEqual(restoredNonSelected?.item.id, trashedNote.item.id)
        XCTAssertNil(restoredNonSelected?.item.deletedAt)
        XCTAssertEqual(ctx.store.selectedItemId, activeNote.item.id)
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.id, activeNote.item.id)
        XCTAssertEqual(ctx.layout.selectedItemId, activeNote.item.id)
        XCTAssertEqual(ctx.layout.editorTitleDraft, "Unsaved Active Title")
        XCTAssertEqual(ctx.layout.editorContentDraft, "Unsaved Active Body")
        XCTAssertTrue(ctx.dispatcher.saveCurrentDraft())
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.title, "Unsaved Active Title")
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.contentInline, "Unsaved Active Body")

        try ctx.store.deleteItem(id: trashedNote.item.id, permanent: false)
        XCTAssertTrue(ctx.dispatcher.selectItem(nil))
        XCTAssertNil(ctx.store.selectedItemId)
        XCTAssertNil(ctx.layout.selectedItemId)
        let restoredWhenUnselected = ctx.dispatcher.restoreTrashedItem(id: trashedNote.item.id)
        XCTAssertEqual(restoredWhenUnselected?.item.id, trashedNote.item.id)
        XCTAssertNil(restoredWhenUnselected?.item.deletedAt)
        XCTAssertNil(ctx.store.selectedItemId)
        XCTAssertNil(ctx.layout.selectedItemId)

        try ctx.store.deleteItem(id: trashedNote.item.id, permanent: false)
        ctx.store.selectTrashFilter()
        XCTAssertTrue(ctx.dispatcher.selectItem(trashedNote.item.id))
        XCTAssertNotNil(ctx.store.selectedItemDetail?.item.deletedAt)
        let restoredSelected = ctx.dispatcher.restoreTrashedItem(id: trashedNote.item.id)
        XCTAssertEqual(restoredSelected?.item.id, trashedNote.item.id)
        XCTAssertNil(restoredSelected?.item.deletedAt)
        XCTAssertEqual(ctx.store.selectedItemId, trashedNote.item.id)
        XCTAssertNil(ctx.store.selectedItemDetail?.item.deletedAt)
        XCTAssertEqual(ctx.layout.selectedItemId, trashedNote.item.id)
        XCTAssertEqual(ctx.layout.editorDraftBaseRevision, restoredSelected?.item.revision)
        XCTAssertTrue(ctx.dispatcher.saveCurrentDraft())
    }

    func testKeymapValidationSyncConflictOfflineFallbackAndLiveTranslatorApplication() async throws {
        let validOverrides = "{\"version\":1,\"imeAutoSwitch\":true,\"disabled\":[],\"global\":[{\"keys\":\"Ctrl+Alt+t\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"Typica\",\"url\":\"https://typica.dev\"}}],\"presets\":{\"default\":{\"bindings\":[]},\"vim\":{\"normal\":[]},\"emacs\":{\"bindings\":[]}}}"
        XCTAssertNoThrow(try TypicaWorkspaceBridge.validateKeymapOverridesJSON(validOverrides))
        XCTAssertThrowsError(try TypicaWorkspaceBridge.validateKeymapOverridesJSON("{not-json"))
        XCTAssertThrowsError(
            try TypicaWorkspaceBridge.validateKeymapOverridesJSON(
                "{\"version\":1,\"global\":[{\"keys\":\"Cmd+k\",\"command\":\"unknown.cmd\"}]}"
            )
        )

        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_keymap_sync")
        defer { server.stop() }

        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let coordinator = TypicaKeymapCoordinator(mode: .default)
        coordinator.bind(to: ctx.store)
        let buffer = TestableTextBuffer(text: "")
        let executor = TypicaCommandExecutor()

        try ctx.store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_keymap_sync",
                deviceId: "apple-keymap-test"
            )
        )

        let savedMode = await ctx.store.saveKeymapMode(.vim)
        XCTAssertEqual(savedMode, .vim)
        XCTAssertEqual(ctx.store.keymapMode, .vim)
        XCTAssertEqual(coordinator.keymapMode, .vim)
        XCTAssertFalse(ctx.store.keymapConfigIsCachedFallback)

        let savedOverrides = await ctx.store.saveKeymapOverrides(validOverrides)
        XCTAssertNotNil(savedOverrides)
        XCTAssertEqual(savedOverrides?.revision, 1)
        XCTAssertEqual(coordinator.overridesJson, ctx.store.keymapOverridesJson)

        let reqs = server.recordedConfigRequests()
        XCTAssertTrue(reqs.contains(where: { $0.method == "PUT" && $0.key == "keymap.mode" }))
        XCTAssertTrue(reqs.contains(where: { $0.method == "PUT" && $0.key == "keymap.overrides" }))

        _ = try executor.handleKey(
            HardwareKeyInput(key: "t", ctrl: true, alt: true),
            hasMarkedText: false,
            coordinator: coordinator,
            target: buffer
        )
        XCTAssertEqual(buffer.text, "[Typica](https://typica.dev)")

        server.setConfig(
            key: "keymap.overrides",
            value: [
                "version": 1,
                "imeAutoSwitch": true,
                "disabled": [],
                "global": [
                    [
                        "keys": "Ctrl+Alt+t",
                        "command": "editor.insert_link",
                        "args": ["text": "RemoteV2", "url": "https://example.org"]
                    ]
                ],
                "presets": [:]
            ],
            revision: 5,
            updatedAt: 5_000
        )

        let conflictResult = await ctx.store.saveKeymapOverrides(validOverrides, baseRevision: 1)
        XCTAssertNil(conflictResult)
        XCTAssertNotNil(ctx.store.keymapConfigConflict)
        XCTAssertNotNil(ctx.store.keymapConfigError)

        await ctx.store.fetchRemoteKeymapConfig()
        XCTAssertNil(ctx.store.keymapConfigConflict)
        XCTAssertEqual(ctx.store.keymapOverridesEntry?.revision, 5)
        XCTAssertEqual(coordinator.overridesJson, ctx.store.keymapOverridesJson)

        buffer.text = ""
        buffer.selectedUTF16Range = NSRange(location: 0, length: 0)
        _ = try executor.handleKey(
            HardwareKeyInput(key: "t", ctrl: true, alt: true),
            hasMarkedText: false,
            coordinator: coordinator,
            target: buffer
        )
        XCTAssertEqual(buffer.text, "[RemoteV2](https://example.org)")

        ctx.store.clearSyncConfiguration()
        await ctx.store.fetchRemoteKeymapConfig()
        XCTAssertTrue(ctx.store.keymapConfigIsCachedFallback)
        XCTAssertEqual(ctx.store.keymapMode, .vim)
        XCTAssertEqual(coordinator.keymapMode, .vim)

        let reopenedBridge = try TypicaWorkspaceBridge(databaseURL: ctx.dbURL, blobsDirectoryURL: ctx.blobsURL)
        let reopenedStore = TypicaWorkspaceStore(bridge: reopenedBridge)
        try reopenedStore.bootstrapColdStart()
        XCTAssertEqual(reopenedStore.keymapMode, .vim)
        XCTAssertNotNil(reopenedStore.keymapOverridesJson)

        let startupCoordinator = TypicaKeymapCoordinator(mode: .default)
        startupCoordinator.bind(to: reopenedStore)
        XCTAssertEqual(startupCoordinator.keymapMode, .vim)
        buffer.text = ""
        buffer.selectedUTF16Range = NSRange(location: 0, length: 0)
        _ = try executor.handleKey(
            HardwareKeyInput(key: "t", ctrl: true, alt: true),
            hasMarkedText: false,
            coordinator: startupCoordinator,
            target: buffer
        )
        XCTAssertEqual(buffer.text, "[RemoteV2](https://example.org)")

        try reopenedStore.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_keymap_sync",
                deviceId: "apple-keymap-test-2"
            )
        )
        server.setConfig(key: "keymap.mode", value: "emacs", revision: 6, updatedAt: 6_000)
        server.setConfig(
            key: "keymap.overrides",
            value: [
                "version": 1,
                "imeAutoSwitch": true,
                "disabled": [],
                "global": [
                    [
                        "keys": "Ctrl+Alt+u",
                        "command": "editor.insert_link",
                        "args": ["text": "Pulled", "url": "https://synced.example"]
                    ]
                ],
                "presets": [:]
            ],
            revision: 6,
            updatedAt: 6_000
        )

        await reopenedStore.triggerSync()
        XCTAssertEqual(reopenedStore.keymapMode, .emacs)
        XCTAssertEqual(startupCoordinator.keymapMode, .emacs)

        buffer.text = ""
        buffer.selectedUTF16Range = NSRange(location: 0, length: 0)
        _ = try executor.handleKey(
            HardwareKeyInput(key: "u", ctrl: true, alt: true),
            hasMarkedText: false,
            coordinator: startupCoordinator,
            target: buffer
        )
        XCTAssertEqual(buffer.text, "[Pulled](https://synced.example)")
    }

    func testThemeStudioKeymapSettingsValidationAndPersistence() async throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let vm = ThemeStudioViewModel(store: ctx.store)
        vm.keymapOverridesDraft = "{bad json"
        XCTAssertFalse(vm.validateKeymapOverridesDraft())
        XCTAssertNotNil(vm.keymapOverridesValidationError)

        let savedInvalid = await vm.saveKeymapOverrides()
        XCTAssertFalse(savedInvalid)
        XCTAssertNil(ctx.store.keymapOverridesJson)

        vm.keymapOverridesDraft = "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+y\",\"command\":\"nav.quick_open\"}]}"
        XCTAssertTrue(vm.validateKeymapOverridesDraft())
        XCTAssertNil(vm.keymapOverridesValidationError)

        let savedValid = await vm.saveKeymapOverrides()
        XCTAssertTrue(savedValid)
        XCTAssertNotNil(ctx.store.keymapOverridesJson)

        await vm.saveKeymapMode(.emacs)
        XCTAssertEqual(ctx.store.keymapMode, .emacs)
        XCTAssertEqual(vm.keymapMode, .emacs)

        let settingsView = ThemeStudioView(store: ctx.store)
        _ = settingsView.body
        let workspaceView = TypicaWorkspaceView(store: ctx.store, layout: ctx.layout)
        _ = workspaceView.body
    }

    func testWatchSyncOnceAndTextKit2CoordinatorApplyKeymapOverridesLiveAndRespectAppLock() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_keymap_watch")
        defer { server.stop() }

        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        try ctx.store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_keymap_watch",
                deviceId: "apple-watch-keymap"
            )
        )

        let liveCoordinator = TypicaKeymapCoordinator(mode: .default)
        liveCoordinator.bind(to: ctx.store)

        #if canImport(AppKit)
        let container = TypicaTextKit2View.makePlatformContainer(
            initialText: "",
            theme: ctx.store.activeTheme,
            keymapMode: ctx.store.keymapMode,
            keymapOverridesJson: ctx.store.keymapOverridesJson,
            keymapCoordinator: liveCoordinator
        )
        let targetView = container.textView
        #else
        let targetView = TestableTextBuffer(text: "")
        #endif

        let triggerTask = Task.detached {
            for _ in 0..<100 {
                if server.wsConnectionCount() >= 1 {
                    break
                }
                try await Task.sleep(nanoseconds: 20_000_000)
            }
            server.setConfig(key: "keymap.mode", value: "vim", revision: 1, updatedAt: 10_000)
            let overridesSeq = server.setConfig(
                key: "keymap.overrides",
                value: [
                    "version": 1,
                    "imeAutoSwitch": true,
                    "disabled": [],
                    "global": [
                        [
                            "keys": "Ctrl+Alt+w",
                            "command": "editor.insert_link",
                            "args": ["text": "Watched", "url": "https://watch.typica.dev"]
                        ]
                    ],
                    "presets": [:]
                ],
                revision: 1,
                updatedAt: 10_001
            )
            server.broadcastWsConfigUpsert(seq: overridesSeq, key: "keymap.overrides")
        }

        let report = await ctx.store.watchSyncOnce(maxEvents: 1, timeoutSecs: 5, pullOnly: true)
        _ = try await triggerTask.value
        XCTAssertEqual(report?.eventsReceived, 1)
        XCTAssertEqual(ctx.store.keymapMode, .vim)
        XCTAssertEqual(liveCoordinator.keymapMode, .vim)
        XCTAssertNotNil(liveCoordinator.overridesJson)

        let executor = TypicaCommandExecutor()
        _ = try executor.handleKey(
            HardwareKeyInput(key: "w", ctrl: true, alt: true),
            hasMarkedText: false,
            coordinator: liveCoordinator,
            target: targetView
        )
        XCTAssertEqual(targetView.bufferText, "[Watched](https://watch.typica.dev)")

        let folder = try ctx.store.createFolder(name: "LockedFolder")
        let tag = try ctx.store.createTag(name: "locked-tag")
        _ = try ctx.store.createItem(title: "LockedItem", content: "body", folderId: folder.id)
        try ctx.store.setLocalPin("9876")
        try ctx.store.lockApp()
        XCTAssertTrue(ctx.store.isAppLocked)

        XCTAssertThrowsError(try ctx.store.updateFolder(id: folder.id, patch: WorkspaceFolderPatch(name: "No")))
        XCTAssertThrowsError(try ctx.store.deleteFolder(id: folder.id, permanent: false))
        XCTAssertThrowsError(try ctx.store.deleteTag(id: tag.id, permanent: false))
        XCTAssertThrowsError(try ctx.store.purgeTrash())
        XCTAssertThrowsError(try ctx.store.setKeymapMode(.default))
        let lockedModeSave = await ctx.store.saveKeymapMode(.default)
        XCTAssertNil(lockedModeSave)
        let lockedOverridesSave = await ctx.store.saveKeymapOverrides("{\"version\":1}")
        XCTAssertNil(lockedOverridesSave)
    }

    func testEmptyTagSubmissionPreservesDirtyEditorDrafts() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let created = try ctx.store.createItem(
            title: "Original Title",
            content: "Original Body",
            tagNames: ["initial"]
        )
        XCTAssertTrue(ctx.dispatcher.selectItem(created.item.id))
        guard let detail = ctx.store.selectedItemDetail else {
            return XCTFail("Expected selectedItemDetail after selecting created item")
        }

        ctx.layout.editorTitleDraft = "Unsaved Title Draft"
        ctx.layout.editorContentDraft = "Unsaved Body Draft"
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)

        for emptyInput in ["", "   ", "\n\t  "] {
            let added = TypicaWorkspaceView.addTagToSelectedItem(
                emptyInput,
                detail: detail,
                store: ctx.store,
                layout: ctx.layout
            )
            XCTAssertFalse(added)
            XCTAssertTrue(ctx.layout.isEditorDraftDirty)
            XCTAssertEqual(ctx.layout.editorTitleDraft, "Unsaved Title Draft")
            XCTAssertEqual(ctx.layout.editorContentDraft, "Unsaved Body Draft")
            XCTAssertEqual(ctx.layout.editorDraftBaseRevision, created.item.revision)
            XCTAssertEqual(ctx.store.selectedItemDetail?.item.revision, created.item.revision)
            XCTAssertEqual(ctx.store.selectedItemDetail?.item.title, "Original Title")
            XCTAssertEqual(ctx.store.selectedItemDetail?.item.contentInline, "Original Body")
            XCTAssertEqual(ctx.store.selectedItemDetail?.tags.map(\.name), ["initial"])
        }

        let validAdded = TypicaWorkspaceView.addTagToSelectedItem(
            "  follow-up  ",
            detail: detail,
            store: ctx.store,
            layout: ctx.layout
        )
        XCTAssertTrue(validAdded)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)
        XCTAssertEqual(ctx.layout.editorTitleDraft, "Unsaved Title Draft")
        XCTAssertEqual(ctx.layout.editorContentDraft, "Unsaved Body Draft")
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.title, "Unsaved Title Draft")
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.contentInline, "Unsaved Body Draft")
        XCTAssertEqual(
            Set(ctx.store.selectedItemDetail?.tags.map(\.name) ?? []),
            Set(["initial", "follow-up"])
        )
    }

    func testRemoteSensitiveKeymapOverridesRequireLocalApprovalAndPreservePriorOverrides() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_remote_keymap_approval")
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
                bearerToken: "pat_remote_keymap_approval",
                deviceId: "apple-approval-test"
            )
        )

        let localBaselineJson = "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+b\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"Local\",\"url\":\"https://local.example\"}},{\"keys\":\"Ctrl+Alt+s\",\"command\":\"item.save\"}]}"
        let savedLocal = await ctx.store.saveKeymapOverrides(localBaselineJson)
        XCTAssertNotNil(savedLocal)
        XCTAssertNil(ctx.store.pendingRemoteKeymapOverrides)
        XCTAssertEqual(ctx.store.keymapOverridesJson, savedLocal?.valueJson)
        XCTAssertTrue(ctx.store.isActiveKeymapOverridesLocallyApproved)
        XCTAssertEqual(coordinator.overridesJson, ctx.store.keymapOverridesJson)

        _ = try executor.handleKey(
            HardwareKeyInput(key: "s", ctrl: true, alt: true),
            hasMarkedText: false,
            coordinator: coordinator,
            target: buffer
        )
        XCTAssertTrue(dispatchedCommands.contains("item.save"))

        server.setConfig(
            key: "keymap.overrides",
            value: [
                "version": 1,
                "imeAutoSwitch": true,
                "disabled": [],
                "global": [
                    ["keys": "Ctrl+Alt+d", "command": "item.delete"],
                    ["keys": "Ctrl+Alt+l", "command": "app.lock_vault"],
                ],
                "presets": [:]
            ],
            revision: 5,
            updatedAt: 5_000
        )

        await ctx.store.fetchRemoteKeymapConfig()
        XCTAssertEqual(ctx.store.keymapOverridesEntry?.revision, 5)
        XCTAssertEqual(ctx.store.pendingRemoteKeymapOverrides?.revision, 5)
        XCTAssertEqual(
            ctx.store.pendingRemoteKeymapOverrides?.sensitiveCommands,
            ["item.delete", "app.lock_vault"]
        )
        XCTAssertEqual(ctx.store.keymapOverridesJson, savedLocal?.valueJson)
        XCTAssertEqual(coordinator.overridesJson, savedLocal?.valueJson)

        dispatchedCommands.removeAll()
        let unapprovedRemoteResult = try executor.handleKey(
            HardwareKeyInput(key: "d", ctrl: true, alt: true),
            hasMarkedText: false,
            coordinator: coordinator,
            target: buffer
        )
        XCTAssertFalse(unapprovedRemoteResult.commands.contains("item.delete"))
        XCTAssertFalse(dispatchedCommands.contains("item.delete"))

        buffer.text = ""
        buffer.selectedUTF16Range = NSRange(location: 0, length: 0)
        _ = try executor.handleKey(
            HardwareKeyInput(key: "b", ctrl: true, alt: true),
            hasMarkedText: false,
            coordinator: coordinator,
            target: buffer
        )
        XCTAssertEqual(buffer.text, "[Local](https://local.example)")

        let reopenedBridge = try TypicaWorkspaceBridge(databaseURL: ctx.dbURL, blobsDirectoryURL: ctx.blobsURL)
        let reopenedStore = TypicaWorkspaceStore(bridge: reopenedBridge)
        try reopenedStore.bootstrapColdStart()
        try reopenedStore.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_remote_keymap_approval",
                deviceId: "apple-approval-test"
            )
        )
        XCTAssertEqual(reopenedStore.pendingRemoteKeymapOverrides?.revision, 5)
        XCTAssertEqual(
            reopenedStore.pendingRemoteKeymapOverrides?.sensitiveCommands,
            ["item.delete", "app.lock_vault"]
        )
        XCTAssertEqual(reopenedStore.keymapOverridesJson, savedLocal?.valueJson)

        let rejected = reopenedStore.rejectPendingRemoteKeymapOverrides()
        XCTAssertEqual(rejected?.revision, 5)
        XCTAssertNil(reopenedStore.pendingRemoteKeymapOverrides)
        XCTAssertEqual(reopenedStore.keymapOverridesJson, savedLocal?.valueJson)

        await reopenedStore.fetchRemoteKeymapConfig()
        XCTAssertNil(reopenedStore.pendingRemoteKeymapOverrides)
        XCTAssertEqual(reopenedStore.keymapOverridesJson, savedLocal?.valueJson)

        server.setConfig(
            key: "keymap.overrides",
            value: [
                "version": 1,
                "imeAutoSwitch": true,
                "disabled": [],
                "global": [
                    ["keys": "Ctrl+Alt+r", "command": "sync.trigger"],
                ],
                "presets": [:]
            ],
            revision: 6,
            updatedAt: 6_000
        )

        let reopenedCoordinator = TypicaKeymapCoordinator(mode: .default)
        reopenedCoordinator.bind(to: reopenedStore)

        await reopenedStore.triggerSync()
        XCTAssertEqual(reopenedStore.pendingRemoteKeymapOverrides?.revision, 6)
        XCTAssertEqual(reopenedStore.pendingRemoteKeymapOverrides?.sensitiveCommands, ["sync.trigger"])
        XCTAssertEqual(reopenedStore.keymapOverridesJson, savedLocal?.valueJson)
        XCTAssertEqual(reopenedCoordinator.overridesJson, savedLocal?.valueJson)

        let vm = ThemeStudioViewModel(store: reopenedStore)
        XCTAssertEqual(vm.pendingRemoteKeymapOverrides?.revision, 6)
        let settingsView = ThemeStudioView(store: reopenedStore)
        _ = settingsView.body
        let workspaceView = TypicaWorkspaceView(store: reopenedStore, layout: ctx.layout)
        _ = workspaceView.body

        XCTAssertTrue(vm.approvePendingRemoteKeymapOverrides())
        XCTAssertNil(reopenedStore.pendingRemoteKeymapOverrides)
        XCTAssertNotNil(reopenedStore.keymapOverridesJson)
        XCTAssertNotEqual(reopenedStore.keymapOverridesJson, savedLocal?.valueJson)
        XCTAssertTrue(reopenedStore.isActiveKeymapOverridesLocallyApproved)
        XCTAssertEqual(reopenedCoordinator.overridesJson, reopenedStore.keymapOverridesJson)

        dispatchedCommands.removeAll()
        let approvedTrigger = try executor.handleKey(
            HardwareKeyInput(key: "r", ctrl: true, alt: true),
            hasMarkedText: false,
            coordinator: reopenedCoordinator,
            target: buffer
        )
        XCTAssertEqual(approvedTrigger.commands, ["sync.trigger"])
        XCTAssertTrue(dispatchedCommands.contains("sync.trigger"))

        let persistedBridge = try TypicaWorkspaceBridge(databaseURL: ctx.dbURL, blobsDirectoryURL: ctx.blobsURL)
        let persistedStore = TypicaWorkspaceStore(bridge: persistedBridge)
        try persistedStore.bootstrapColdStart()
        XCTAssertNil(persistedStore.pendingRemoteKeymapOverrides)
        XCTAssertEqual(persistedStore.keymapOverridesJson, reopenedStore.keymapOverridesJson)
        XCTAssertTrue(persistedStore.isActiveKeymapOverridesLocallyApproved)

        try persistedStore.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_remote_keymap_approval",
                deviceId: "apple-approval-test-watch"
            )
        )
        let watchTrigger = Task.detached {
            for _ in 0..<100 {
                if server.wsConnectionCount() >= 1 {
                    break
                }
                try await Task.sleep(nanoseconds: 20_000_000)
            }
            let watchSeq = server.setConfig(
                key: "keymap.overrides",
                value: [
                    "version": 1,
                    "imeAutoSwitch": true,
                    "disabled": [],
                    "global": [
                        ["keys": "Ctrl+Alt+x", "command": "item.export"],
                    ],
                    "presets": [:]
                ],
                revision: 7,
                updatedAt: 7_000
            )
            server.broadcastWsConfigUpsert(seq: watchSeq, key: "keymap.overrides")
        }
        let watchReport = await persistedStore.watchSyncOnce(maxEvents: 1, timeoutSecs: 5, pullOnly: true)
        _ = try await watchTrigger.value
        XCTAssertEqual(watchReport?.eventsReceived, 1)
        XCTAssertEqual(persistedStore.pendingRemoteKeymapOverrides?.revision, 7)
        XCTAssertEqual(persistedStore.pendingRemoteKeymapOverrides?.sensitiveCommands, ["item.export"])
        XCTAssertEqual(persistedStore.keymapOverridesJson, reopenedStore.keymapOverridesJson)

        let persistedVm = ThemeStudioViewModel(store: persistedStore)
        persistedVm.keymapOverridesDraft = "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+n\",\"command\":\"item.new\"}]}"
        let savedLocalBypass = await persistedVm.saveKeymapOverrides()
        XCTAssertTrue(savedLocalBypass)
        XCTAssertNil(persistedStore.pendingRemoteKeymapOverrides)
        XCTAssertTrue(persistedStore.isActiveKeymapOverridesLocallyApproved)
        XCTAssertTrue(persistedStore.keymapOverridesJson?.contains("item.new") == true)
    }
}

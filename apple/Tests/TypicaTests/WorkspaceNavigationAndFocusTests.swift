import Foundation
import XCTest
@testable import TypicaCore
@testable import TypicaEditor
@testable import TypicaFFI
@testable import TypicaUI

@MainActor
final class WorkspaceNavigationAndFocusTests: XCTestCase {
    private func makeWorkspace(initialWidth: Double = 1200) throws -> (
        tempDir: URL,
        bridge: TypicaWorkspaceBridge,
        store: TypicaWorkspaceStore,
        layout: WorkspaceLayoutState,
        dispatcher: WorkspaceCommandDispatcher
    ) {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-nav-focus-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        let dbURL = tempDir.appendingPathComponent("workspace.db", isDirectory: false)
        let blobsURL = tempDir.appendingPathComponent("blobs", isDirectory: true)
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()
        let layout = WorkspaceLayoutState(initialWidth: initialWidth)
        layout.bind(to: store)
        let dispatcher = WorkspaceCommandDispatcher(store: store, layout: layout)
        return (tempDir, bridge, store, layout, dispatcher)
    }

    func testPaneFocusCommandsRestoreVisibilityAndPreserveDirtyDraft() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let note = try ctx.store.createItem(title: "Focus Note", content: "Initial body")
        XCTAssertTrue(ctx.dispatcher.selectItem(note.item.id))

        ctx.layout.editorContentDraft = "Unsaved dirty body"
        ctx.layout.toggleSidebar()
        XCTAssertEqual(ctx.layout.splitVisibility, .detailOnly)
        XCTAssertFalse(ctx.layout.isInspectorPresented)

        ctx.layout.openCommandPalette()
        let token0 = ctx.layout.focusRequestToken
        ctx.dispatcher.execute(commandId: "nav.focus_sidebar")
        XCTAssertEqual(ctx.layout.focusedPane, .sidebar)
        XCTAssertEqual(ctx.layout.splitVisibility, .all)
        XCTAssertFalse(ctx.layout.isEditorFocused)
        XCTAssertFalse(ctx.layout.isSearchFocused)
        XCTAssertFalse(ctx.layout.isCommandPalettePresented)
        XCTAssertGreaterThan(ctx.layout.focusRequestToken, token0)
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)
        XCTAssertEqual(ctx.layout.editorContentDraft, "Unsaved dirty body")

        ctx.layout.toggleSidebar()
        XCTAssertEqual(ctx.layout.splitVisibility, .detailOnly)

        ctx.dispatcher.execute(commandId: "nav.focus_list")
        XCTAssertEqual(ctx.layout.focusedPane, .list)
        XCTAssertEqual(ctx.layout.splitVisibility, .all)
        XCTAssertFalse(ctx.layout.isEditorFocused)
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)

        ctx.dispatcher.execute(commandId: "nav.focus_inspector")
        XCTAssertEqual(ctx.layout.focusedPane, .inspector)
        XCTAssertTrue(ctx.layout.isInspectorPresented)
        XCTAssertFalse(ctx.layout.isEditorFocused)
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)

        ctx.dispatcher.execute(commandId: "nav.focus_editor")
        XCTAssertEqual(ctx.layout.focusedPane, .editor)
        XCTAssertTrue(ctx.layout.isEditorFocused)
        XCTAssertFalse(ctx.layout.isSearchFocused)
        XCTAssertEqual(ctx.layout.editorContentDraft, "Unsaved dirty body")
    }

    func testPaneFocusInCompactModeUpdatesNavigationRoutesAndRespectsVaultLock() throws {
        let ctx = try makeWorkspace(initialWidth: 390)
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }
        ctx.layout.updateContainerMetrics(width: 390, isCompactSizeClass: true)

        _ = try ctx.bridge.setupVault(passphrase: "correct horse battery staple")
        let folder = try ctx.store.createFolder(name: "Compact Vault", isVault: true)
        let secret = try ctx.store.createItem(
            title: "Secret",
            content: "Top secret",
            folderId: folder.id,
            encrypt: true
        )
        ctx.dispatcher.selectFolder(folder.id)
        XCTAssertTrue(ctx.dispatcher.selectItem(secret.item.id))

        ctx.dispatcher.execute(commandId: "nav.focus_sidebar")
        XCTAssertEqual(ctx.layout.focusedPane, .sidebar)
        XCTAssertEqual(ctx.layout.compactPath, [])

        ctx.dispatcher.execute(commandId: "nav.focus_list")
        XCTAssertEqual(ctx.layout.focusedPane, .list)
        XCTAssertEqual(ctx.layout.compactPath, [.folder(folder.id)])

        ctx.dispatcher.execute(commandId: "nav.focus_editor")
        XCTAssertEqual(ctx.layout.focusedPane, .editor)
        XCTAssertTrue(ctx.layout.isEditorFocused)
        XCTAssertEqual(ctx.layout.compactPath.last, .item(secret.item.id))

        ctx.dispatcher.execute(commandId: "app.lock_vault")
        ctx.dispatcher.execute(commandId: "nav.focus_editor")
        XCTAssertEqual(ctx.layout.focusedPane, .editor)
        XCTAssertFalse(ctx.layout.isEditorFocused)
        XCTAssertTrue(ctx.layout.editorDraftLocked)
    }

    func testBackAndForwardHistoryAvoidsConsecutiveDuplicatesAndCommitsDirtyDrafts() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let itemA = try ctx.store.createItem(title: "Alpha", content: "Body A")
        let itemB = try ctx.store.createItem(title: "Beta", content: "Body B")
        XCTAssertTrue(ctx.dispatcher.selectItem(itemB.item.id))
        let itemC = try ctx.store.createItem(title: "Gamma", content: "Body C")

        XCTAssertEqual(ctx.layout.navigationBackStack, [itemA.item.id, itemB.item.id])
        XCTAssertEqual(ctx.layout.navigationForwardStack, [])
        XCTAssertTrue(ctx.layout.canNavigateBack)
        XCTAssertFalse(ctx.layout.canNavigateForward)

        ctx.layout.editorContentDraft = "Body C edited"
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)

        ctx.dispatcher.execute(commandId: "nav.back")
        XCTAssertEqual(ctx.layout.selectedItemId, itemB.item.id)
        XCTAssertEqual(ctx.store.selectedItemId, itemB.item.id)
        XCTAssertEqual(ctx.layout.navigationBackStack, [itemA.item.id])
        XCTAssertEqual(ctx.layout.navigationForwardStack, [itemC.item.id])
        XCTAssertEqual(try ctx.bridge.getItem(id: itemC.item.id)?.item.contentInline, "Body C edited")

        ctx.dispatcher.execute(commandId: "nav.back")
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.navigationBackStack, [])
        XCTAssertEqual(ctx.layout.navigationForwardStack, [itemC.item.id, itemB.item.id])
        XCTAssertFalse(ctx.layout.canNavigateBack)
        XCTAssertTrue(ctx.layout.canNavigateForward)

        ctx.dispatcher.execute(commandId: "nav.back")
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.navigationForwardStack, [itemC.item.id, itemB.item.id])

        ctx.dispatcher.execute(commandId: "nav.forward")
        XCTAssertEqual(ctx.layout.selectedItemId, itemB.item.id)
        XCTAssertEqual(ctx.layout.navigationBackStack, [itemA.item.id])
        XCTAssertEqual(ctx.layout.navigationForwardStack, [itemC.item.id])

        let itemD = try ctx.store.createItem(title: "Delta", content: "Body D")
        XCTAssertEqual(ctx.layout.navigationBackStack, [itemA.item.id, itemB.item.id])
        XCTAssertEqual(ctx.layout.navigationForwardStack, [])

        try ctx.bridge.deleteItem(id: itemB.item.id, permanent: true)
        ctx.dispatcher.execute(commandId: "nav.back")
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.navigationBackStack, [])
        XCTAssertEqual(ctx.layout.navigationForwardStack, [itemD.item.id])
    }

    func testTabCyclingAndClosingHandlesNeighborsDirtyDraftsAndEmacsAliases() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let itemA = try ctx.store.createItem(title: "Tab A", content: "Content A")
        let itemB = try ctx.store.createItem(title: "Tab B", content: "Content B")
        let itemC = try ctx.store.createItem(title: "Tab C", content: "Content C")

        XCTAssertTrue(ctx.dispatcher.selectItem(itemA.item.id))
        XCTAssertTrue(ctx.dispatcher.selectItem(itemB.item.id))
        XCTAssertTrue(ctx.dispatcher.selectItem(itemC.item.id))
        XCTAssertTrue(ctx.dispatcher.selectItem(itemA.item.id))

        XCTAssertEqual(ctx.layout.openTabItemIds, [itemA.item.id, itemB.item.id, itemC.item.id])
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)

        ctx.layout.editorContentDraft = "Content A updated"
        ctx.dispatcher.execute(commandId: "nav.next_tab")
        XCTAssertEqual(ctx.layout.selectedItemId, itemB.item.id)
        XCTAssertEqual(try ctx.bridge.getItem(id: itemA.item.id)?.item.contentInline, "Content A updated")

        ctx.dispatcher.execute(commandId: "emacs.switch_buffer")
        XCTAssertEqual(ctx.layout.selectedItemId, itemC.item.id)

        ctx.dispatcher.execute(commandId: "nav.next_tab")
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)

        ctx.dispatcher.execute(commandId: "nav.prev_tab")
        XCTAssertEqual(ctx.layout.selectedItemId, itemC.item.id)

        ctx.dispatcher.execute(commandId: "nav.prev_tab")
        XCTAssertEqual(ctx.layout.selectedItemId, itemB.item.id)

        ctx.layout.editorContentDraft = "Content B updated"
        ctx.dispatcher.execute(commandId: "nav.close_tab")
        XCTAssertEqual(ctx.layout.openTabItemIds, [itemA.item.id, itemC.item.id])
        XCTAssertEqual(ctx.layout.selectedItemId, itemC.item.id)
        XCTAssertEqual(try ctx.bridge.getItem(id: itemB.item.id)?.item.contentInline, "Content B updated")

        ctx.dispatcher.execute(commandId: "emacs.kill_buffer")
        XCTAssertEqual(ctx.layout.openTabItemIds, [itemA.item.id])
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)

        ctx.dispatcher.execute(commandId: "nav.close_tab")
        XCTAssertEqual(ctx.layout.openTabItemIds, [])
        XCTAssertNil(ctx.layout.selectedItemId)
        XCTAssertNil(ctx.store.selectedItemId)
        XCTAssertEqual(ctx.layout.editorContentDraft, "")

        ctx.dispatcher.execute(commandId: "nav.close_tab")
        XCTAssertNil(ctx.layout.selectedItemId)
    }

    func testEditorExecutorRoutesEmacsBufferAndCloseTabCommandsAndAppLockBlocksAll() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let itemA = try ctx.store.createItem(title: "One", content: "1")
        let itemB = try ctx.store.createItem(title: "Two", content: "2")
        XCTAssertTrue(ctx.dispatcher.selectItem(itemA.item.id))
        XCTAssertTrue(ctx.dispatcher.selectItem(itemB.item.id))

        let executor = TypicaCommandExecutor(onWorkspaceCommand: { commandId in
            ctx.dispatcher.execute(commandId: commandId)
        })
        let buffer = TestableTextBuffer(text: "hello")

        executor.execute(
            FfiCommandInvocation(
                commandId: "emacs.switch_buffer",
                count: 1,
                register: nil,
                operator: nil,
                target: nil,
                charArg: nil,
                textArg: nil,
                argsJson: nil
            ),
            on: buffer,
            keymapMode: .emacs
        )
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)

        executor.execute(
            FfiCommandInvocation(
                commandId: "emacs.kill_buffer",
                count: 1,
                register: nil,
                operator: nil,
                target: nil,
                charArg: nil,
                textArg: nil,
                argsJson: nil
            ),
            on: buffer,
            keymapMode: .emacs
        )
        XCTAssertEqual(ctx.layout.openTabItemIds, [itemB.item.id])
        XCTAssertEqual(ctx.layout.selectedItemId, itemB.item.id)

        let commandIds = Set(ctx.store.commands.map(\.id))
        let expectedIds = [
            "nav.focus_sidebar",
            "nav.focus_list",
            "nav.focus_editor",
            "nav.focus_inspector",
            "nav.back",
            "nav.forward",
            "nav.next_tab",
            "nav.prev_tab",
            "nav.close_tab",
            "emacs.switch_buffer",
            "emacs.kill_buffer",
        ]
        for id in expectedIds {
            XCTAssertTrue(commandIds.contains(id))
            XCTAssertFalse(CommandPaletteFilter.filter(commands: ctx.store.commands, query: id).isEmpty)
        }

        try ctx.store.setLocalPin("1234")
        ctx.dispatcher.execute(commandId: "app.lock_app")
        XCTAssertTrue(ctx.store.isAppLocked)
        XCTAssertEqual(ctx.layout.openTabItemIds, [])
        XCTAssertEqual(ctx.layout.navigationBackStack, [])
        XCTAssertEqual(ctx.layout.navigationForwardStack, [])
        XCTAssertNil(ctx.layout.focusedPane)

        for id in expectedIds {
            ctx.dispatcher.execute(commandId: id)
        }
        XCTAssertNil(ctx.layout.focusedPane)
        XCTAssertFalse(ctx.layout.isInspectorPresented)
        XCTAssertNil(ctx.layout.selectedItemId)
    }

    func testNavigationAndTabClosePreserveDirtyDraftWhenCommitFails() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let itemA = try ctx.store.createItem(title: "First", content: "One")
        let itemB = try ctx.store.createItem(title: "Second", content: "Two")

        ctx.layout.editorContentDraft = "Unsaved conflict edit"
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)

        _ = try ctx.bridge.patchItem(
            id: itemB.item.id,
            patch: WorkspaceItemPatch(contentInline: "External update", baseRevision: itemB.item.revision)
        )

        ctx.dispatcher.execute(commandId: "nav.back")
        XCTAssertEqual(ctx.layout.selectedItemId, itemB.item.id)
        XCTAssertEqual(ctx.layout.editorContentDraft, "Unsaved conflict edit")
        XCTAssertEqual(ctx.layout.navigationBackStack, [itemA.item.id])
        XCTAssertEqual(ctx.layout.navigationForwardStack, [])
        XCTAssertNotNil(ctx.store.lastError)

        ctx.store.lastError = nil
        ctx.dispatcher.execute(commandId: "nav.next_tab")
        XCTAssertEqual(ctx.layout.selectedItemId, itemB.item.id)
        XCTAssertEqual(ctx.layout.openTabItemIds, [itemA.item.id, itemB.item.id])
        XCTAssertEqual(ctx.layout.navigationBackStack, [itemA.item.id])
        XCTAssertEqual(ctx.layout.editorContentDraft, "Unsaved conflict edit")
        XCTAssertNotNil(ctx.store.lastError)

        ctx.store.lastError = nil
        ctx.dispatcher.execute(commandId: "nav.close_tab")
        XCTAssertEqual(ctx.layout.selectedItemId, itemB.item.id)
        XCTAssertEqual(ctx.layout.openTabItemIds, [itemA.item.id, itemB.item.id])
        XCTAssertEqual(ctx.layout.editorContentDraft, "Unsaved conflict edit")
        XCTAssertNotNil(ctx.store.lastError)
    }

    func testWorkspaceViewRendersWithOpenTabsHistoryAndFocusedPane() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        _ = try ctx.store.createItem(title: "Note One", content: "First")
        _ = try ctx.store.createItem(title: "Note Two", content: "Second")
        ctx.dispatcher.execute(commandId: "nav.focus_inspector")

        let view = TypicaWorkspaceView(store: ctx.store, layout: ctx.layout)
        _ = view.body
        XCTAssertEqual(ctx.layout.openTabItemIds.count, 2)
        XCTAssertTrue(ctx.layout.canNavigateBack)
        XCTAssertEqual(ctx.layout.focusedPane, .inspector)
    }

    func testDeletionPathsPruneTabsAndStaleTabSelectionIsRejected() async throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let itemA = try ctx.store.createItem(title: "Alpha", content: "Body A")
        let itemB = try ctx.store.createItem(title: "Beta", content: "Body B")
        let itemC = try ctx.store.createItem(title: "Gamma", content: "Body C")
        let itemD = try ctx.store.createItem(title: "Delta", content: "Body D")
        let itemE = try ctx.store.createItem(title: "Epsilon", content: "Body E")

        XCTAssertTrue(ctx.dispatcher.selectTab(itemA.item.id))
        XCTAssertTrue(ctx.dispatcher.selectTab(itemB.item.id))
        XCTAssertTrue(ctx.dispatcher.selectTab(itemC.item.id))
        XCTAssertTrue(ctx.dispatcher.selectTab(itemD.item.id))
        XCTAssertEqual(
            ctx.layout.openTabItemIds,
            [itemA.item.id, itemB.item.id, itemC.item.id, itemD.item.id, itemE.item.id]
        )

        try ctx.store.deleteItem(id: itemB.item.id, permanent: false)
        XCTAssertFalse(ctx.layout.openTabItemIds.contains(itemB.item.id))
        XCTAssertFalse(ctx.layout.navigationBackStack.contains(itemB.item.id))
        XCTAssertEqual(ctx.layout.selectedItemId, itemD.item.id)
        XCTAssertEqual(ctx.store.selectedItemId, itemD.item.id)

        ctx.layout.editorContentDraft = "Delta unsaved edit"

        try ctx.bridge.deleteItem(id: itemC.item.id, permanent: true)
        XCTAssertFalse(ctx.dispatcher.selectTab(itemC.item.id))
        XCTAssertFalse(ctx.layout.openTabItemIds.contains(itemC.item.id))
        XCTAssertFalse(ctx.layout.navigationBackStack.contains(itemC.item.id))
        XCTAssertEqual(ctx.store.selectedItemId, itemD.item.id)
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.id, itemD.item.id)
        XCTAssertEqual(ctx.layout.selectedItemId, itemD.item.id)
        XCTAssertEqual(ctx.layout.editorContentDraft, "Delta unsaved edit")

        try ctx.bridge.deleteItem(id: itemA.item.id, permanent: false)
        XCTAssertFalse(ctx.dispatcher.selectTab(itemA.item.id))
        XCTAssertFalse(ctx.layout.openTabItemIds.contains(itemA.item.id))
        XCTAssertFalse(ctx.layout.navigationBackStack.contains(itemA.item.id))
        XCTAssertEqual(ctx.store.selectedItemId, itemD.item.id)
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.id, itemD.item.id)
        XCTAssertEqual(ctx.layout.selectedItemId, itemD.item.id)
        XCTAssertEqual(ctx.layout.editorContentDraft, "Delta unsaved edit")

        XCTAssertTrue(ctx.dispatcher.selectTab(itemE.item.id))
        XCTAssertEqual(ctx.layout.selectedItemId, itemE.item.id)
        XCTAssertEqual(try ctx.bridge.getItem(id: itemD.item.id)?.item.contentInline, "Delta unsaved edit")

        XCTAssertTrue(ctx.dispatcher.deleteItem(id: itemE.item.id, permanent: false))
        XCTAssertFalse(ctx.layout.openTabItemIds.contains(itemE.item.id))
        XCTAssertFalse(ctx.layout.navigationBackStack.contains(itemE.item.id))
        XCTAssertNil(ctx.layout.selectedItemId)
        XCTAssertNil(ctx.store.selectedItemId)

        ctx.store.selectTrashFilter()
        XCTAssertTrue(ctx.dispatcher.selectTab(itemA.item.id))
        XCTAssertTrue(ctx.layout.openTabItemIds.contains(itemA.item.id))
        ctx.store.selectFolder(nil)
        XCTAssertFalse(ctx.layout.openTabItemIds.contains(itemA.item.id))
        XCTAssertNil(ctx.layout.selectedItemId)

        XCTAssertTrue(ctx.dispatcher.selectTab(itemD.item.id))
        let extra = try ctx.store.createItem(title: "Zeta", content: "Body Z")
        XCTAssertTrue(ctx.dispatcher.selectTab(itemD.item.id))
        try ctx.bridge.deleteItem(id: extra.item.id, permanent: false)
        await ctx.store.refreshFromStorage()
        XCTAssertFalse(ctx.layout.openTabItemIds.contains(extra.item.id))
        XCTAssertFalse(ctx.layout.navigationBackStack.contains(extra.item.id))

        ctx.store.selectTrashFilter()
        XCTAssertTrue(ctx.dispatcher.selectTab(itemA.item.id))
        try ctx.store.purgeTrash()
        XCTAssertFalse(ctx.layout.openTabItemIds.contains(itemA.item.id))
        XCTAssertNil(ctx.layout.selectedItemId)
    }

    func testTabTitlesPreservedAcrossFolderTagPinnedAndTrashFilterChanges() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        _ = try ctx.bridge.setupVault(passphrase: "correct horse battery staple")
        let workFolder = try ctx.store.createFolder(name: "Work")
        let personalFolder = try ctx.store.createFolder(name: "Personal")
        let vaultFolder = try ctx.store.createFolder(name: "Secret Vault", isVault: true)

        let note1 = try ctx.store.createItem(
            title: "Architecture Spec",
            content: "Spec body",
            folderId: workFolder.id,
            tagNames: ["design"],
            pinned: true
        )
        let note2 = try ctx.store.createItem(
            title: "   ",
            content: "Blank title body",
            folderId: workFolder.id
        )
        let note3 = try ctx.store.createItem(
            title: "Grocery List",
            content: "Milk",
            folderId: personalFolder.id
        )
        let secretNote = try ctx.store.createItem(
            title: "Vault Key",
            content: "Secret",
            folderId: vaultFolder.id,
            encrypt: true
        )

        XCTAssertTrue(ctx.dispatcher.selectTab(note1.item.id))
        XCTAssertTrue(ctx.dispatcher.selectTab(note2.item.id))
        XCTAssertTrue(ctx.dispatcher.selectTab(secretNote.item.id))
        XCTAssertTrue(ctx.dispatcher.selectTab(note3.item.id))

        let view = TypicaWorkspaceView(store: ctx.store, layout: ctx.layout)

        ctx.dispatcher.selectFolder(personalFolder.id)
        XCTAssertEqual(ctx.store.items.map(\.id), [note3.item.id])
        XCTAssertEqual(view.tabTitle(for: note1.item.id), "Architecture Spec")
        XCTAssertEqual(ctx.layout.tabTitle(for: note1.item.id, store: ctx.store), "Architecture Spec")
        XCTAssertEqual(view.tabTitle(for: note2.item.id), "Untitled")
        XCTAssertEqual(view.tabTitle(for: secretNote.item.id), "Vault Key")
        XCTAssertEqual(view.tabTitle(for: note3.item.id), "Grocery List")

        ctx.store.selectTag("design")
        XCTAssertEqual(ctx.store.items.map(\.id), [note1.item.id])
        XCTAssertEqual(view.tabTitle(for: note2.item.id), "Untitled")
        XCTAssertEqual(view.tabTitle(for: note3.item.id), "Grocery List")

        ctx.store.selectPinnedFilter()
        XCTAssertEqual(view.tabTitle(for: note1.item.id), "Architecture Spec")
        XCTAssertEqual(view.tabTitle(for: note2.item.id), "Untitled")
        XCTAssertEqual(view.tabTitle(for: note3.item.id), "Grocery List")

        ctx.store.selectTrashFilter()
        XCTAssertTrue(ctx.store.items.isEmpty)
        XCTAssertEqual(view.tabTitle(for: note1.item.id), "Architecture Spec")
        XCTAssertEqual(view.tabTitle(for: note2.item.id), "Untitled")
        XCTAssertEqual(view.tabTitle(for: note3.item.id), "Grocery List")

        ctx.dispatcher.selectFolder(workFolder.id)
        XCTAssertTrue(ctx.dispatcher.selectTab(note1.item.id))
        ctx.layout.editorTitleDraft = "Updated Spec"
        XCTAssertTrue(ctx.dispatcher.saveCurrentDraft())
        ctx.dispatcher.selectFolder(personalFolder.id)
        XCTAssertTrue(ctx.dispatcher.selectTab(note3.item.id))
        XCTAssertEqual(view.tabTitle(for: note1.item.id), "Updated Spec")

        ctx.dispatcher.execute(commandId: "app.lock_vault")
        XCTAssertNotEqual(view.tabTitle(for: secretNote.item.id), "Vault Key")
        XCTAssertTrue(try ctx.store.unlockVault(passphrase: "correct horse battery staple"))
        XCTAssertEqual(view.tabTitle(for: secretNote.item.id), "Vault Key")
    }

    func testSelectingItemFromEmptyWorkspaceClearsStaleForwardHistory() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let itemA = try ctx.store.createItem(title: "Alpha", content: "Body A")
        let itemB = try ctx.store.createItem(title: "Beta", content: "Body B")
        let itemC = try ctx.store.createItem(title: "Gamma", content: "Body C")

        XCTAssertTrue(ctx.dispatcher.selectItem(itemA.item.id))
        XCTAssertTrue(ctx.dispatcher.selectItem(itemB.item.id))

        ctx.dispatcher.execute(commandId: "nav.back")
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.navigationForwardStack, [itemB.item.id])
        XCTAssertTrue(ctx.layout.canNavigateForward)

        XCTAssertTrue(ctx.dispatcher.closeTab(itemId: itemC.item.id))
        XCTAssertTrue(ctx.dispatcher.closeTab(itemId: itemB.item.id))
        XCTAssertEqual(ctx.layout.openTabItemIds, [itemA.item.id])

        ctx.dispatcher.execute(commandId: "nav.close_tab")
        XCTAssertEqual(ctx.layout.openTabItemIds, [])
        XCTAssertNil(ctx.layout.selectedItemId)
        XCTAssertNil(ctx.store.selectedItemId)
        XCTAssertEqual(ctx.layout.navigationForwardStack, [itemB.item.id])
        XCTAssertTrue(ctx.layout.canNavigateForward)

        XCTAssertTrue(ctx.dispatcher.selectItem(itemC.item.id))
        XCTAssertEqual(ctx.layout.selectedItemId, itemC.item.id)
        XCTAssertEqual(ctx.layout.navigationForwardStack, [])
        XCTAssertFalse(ctx.layout.canNavigateForward)
    }
}

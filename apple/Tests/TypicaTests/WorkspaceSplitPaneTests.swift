import Foundation
import SwiftUI
import XCTest
@testable import TypicaCore
@testable import TypicaEditor
@testable import TypicaFFI
@testable import TypicaUI

@MainActor
final class WorkspaceSplitPaneTests: XCTestCase {
    private func makeWorkspace(initialWidth: Double = 1200) throws -> (
        tempDir: URL,
        bridge: TypicaWorkspaceBridge,
        store: TypicaWorkspaceStore,
        layout: WorkspaceLayoutState,
        dispatcher: WorkspaceCommandDispatcher
    ) {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-split-pane-\(UUID().uuidString)", isDirectory: true)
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

    func testSplitBelowAndRightTransitionsAndCollapse() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        XCTAssertEqual(ctx.layout.splitOrientation, .none)
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertNil(ctx.layout.primaryPaneItemId)
        XCTAssertNil(ctx.layout.secondaryPaneItemId)
        XCTAssertFalse(ctx.layout.isSplitActive)

        ctx.dispatcher.execute(commandId: "emacs.split_window_below")
        XCTAssertEqual(ctx.layout.splitOrientation, .vertical)
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertNil(ctx.layout.primaryPaneItemId)
        XCTAssertNil(ctx.layout.secondaryPaneItemId)
        XCTAssertTrue(ctx.layout.isSplitActive)

        ctx.dispatcher.execute(commandId: "emacs.delete_other_windows")
        XCTAssertEqual(ctx.layout.splitOrientation, .none)
        XCTAssertFalse(ctx.layout.isSplitActive)

        let itemA = try ctx.store.createItem(title: "Alpha", content: "Body A")
        XCTAssertTrue(ctx.dispatcher.selectItem(itemA.item.id))

        ctx.dispatcher.execute(commandId: "emacs.split_window_below")
        XCTAssertEqual(ctx.layout.splitOrientation, .vertical)
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertEqual(ctx.layout.primaryPaneItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.secondaryPaneItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.focusedPane, .editor)

        ctx.dispatcher.execute(commandId: "emacs.split_window_right")
        XCTAssertEqual(ctx.layout.splitOrientation, .horizontal)
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertEqual(ctx.layout.primaryPaneItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.secondaryPaneItemId, itemA.item.id)

        ctx.dispatcher.execute(commandId: "emacs.delete_other_windows")
        XCTAssertEqual(ctx.layout.splitOrientation, .none)
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.primaryPaneItemId, itemA.item.id)
        XCTAssertNil(ctx.layout.secondaryPaneItemId)
    }

    func testOtherWindowSwitchesActivePaneWithSharedAndDistinctItems() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let itemA = try ctx.store.createItem(title: "Alpha", content: "Body A")
        let itemB = try ctx.store.createItem(title: "Beta", content: "Body B")
        XCTAssertTrue(ctx.dispatcher.selectItem(itemA.item.id))

        ctx.dispatcher.execute(commandId: "emacs.split_window_right")
        XCTAssertEqual(ctx.layout.splitOrientation, .horizontal)
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertEqual(ctx.layout.primaryPaneItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.secondaryPaneItemId, itemA.item.id)

        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 1)
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)
        XCTAssertEqual(ctx.store.selectedItemId, itemA.item.id)

        XCTAssertTrue(ctx.dispatcher.selectItem(itemB.item.id))
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 1)
        XCTAssertEqual(ctx.layout.selectedItemId, itemB.item.id)
        XCTAssertEqual(ctx.store.selectedItemId, itemB.item.id)
        XCTAssertEqual(ctx.layout.primaryPaneItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.secondaryPaneItemId, itemB.item.id)

        ctx.layout.editorContentDraft = "Body B edited in secondary pane"
        let backBefore = ctx.layout.navigationBackStack
        let forwardBefore = ctx.layout.navigationForwardStack

        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)
        XCTAssertEqual(ctx.store.selectedItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.primaryPaneItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.secondaryPaneItemId, itemB.item.id)
        XCTAssertEqual(try ctx.bridge.getItem(id: itemB.item.id)?.item.contentInline, "Body B edited in secondary pane")
        XCTAssertEqual(ctx.layout.navigationBackStack, backBefore)
        XCTAssertEqual(ctx.layout.navigationForwardStack, forwardBefore)

        ctx.dispatcher.execute(commandId: "emacs.split_window_below")
        XCTAssertEqual(ctx.layout.splitOrientation, .vertical)
        XCTAssertEqual(ctx.layout.primaryPaneItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.secondaryPaneItemId, itemB.item.id)

        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 1)
        XCTAssertEqual(ctx.layout.selectedItemId, itemB.item.id)

        ctx.dispatcher.execute(commandId: "emacs.delete_other_windows")
        XCTAssertEqual(ctx.layout.splitOrientation, .none)
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertEqual(ctx.layout.selectedItemId, itemB.item.id)
        XCTAssertEqual(ctx.store.selectedItemId, itemB.item.id)
        XCTAssertEqual(ctx.layout.primaryPaneItemId, itemB.item.id)
        XCTAssertNil(ctx.layout.secondaryPaneItemId)

        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertEqual(ctx.layout.selectedItemId, itemB.item.id)
    }

    func testFocusAndCloseSpecificSplitPanes() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let itemA = try ctx.store.createItem(title: "Alpha", content: "Body A")
        let itemB = try ctx.store.createItem(title: "Beta", content: "Body B")
        XCTAssertTrue(ctx.dispatcher.selectItem(itemA.item.id))
        XCTAssertTrue(ctx.dispatcher.splitWindowRight())
        XCTAssertTrue(ctx.dispatcher.focusSplitPane(index: 1))
        XCTAssertTrue(ctx.dispatcher.selectItem(itemB.item.id))
        XCTAssertTrue(ctx.dispatcher.focusSplitPane(index: 0))
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)

        XCTAssertTrue(ctx.dispatcher.closeSplitPane(index: 0))
        XCTAssertEqual(ctx.layout.splitOrientation, .none)
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertEqual(ctx.layout.selectedItemId, itemB.item.id)
        XCTAssertEqual(ctx.store.selectedItemId, itemB.item.id)
        XCTAssertEqual(ctx.layout.primaryPaneItemId, itemB.item.id)
        XCTAssertNil(ctx.layout.secondaryPaneItemId)
    }

    func testSplitAndOtherWindowAndDeleteOtherWindowsCommitDirtyDraftAndGuardConflicts() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let itemA = try ctx.store.createItem(title: "Alpha", content: "Initial A")
        let itemB = try ctx.store.createItem(title: "Beta", content: "Initial B")
        XCTAssertTrue(ctx.dispatcher.selectItem(itemA.item.id))

        ctx.layout.editorContentDraft = "Dirty A before split below"
        ctx.dispatcher.execute(commandId: "emacs.split_window_below")
        XCTAssertEqual(ctx.layout.splitOrientation, .vertical)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)
        XCTAssertEqual(try ctx.bridge.getItem(id: itemA.item.id)?.item.contentInline, "Dirty A before split below")

        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertTrue(ctx.dispatcher.selectItem(itemB.item.id))
        ctx.layout.editorContentDraft = "Dirty B before split right"
        ctx.dispatcher.execute(commandId: "emacs.split_window_right")
        XCTAssertEqual(ctx.layout.splitOrientation, .horizontal)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)
        XCTAssertEqual(try ctx.bridge.getItem(id: itemB.item.id)?.item.contentInline, "Dirty B before split right")

        ctx.layout.editorContentDraft = "Dirty B before collapse"
        ctx.dispatcher.execute(commandId: "emacs.delete_other_windows")
        XCTAssertEqual(ctx.layout.splitOrientation, .none)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)
        XCTAssertEqual(try ctx.bridge.getItem(id: itemB.item.id)?.item.contentInline, "Dirty B before collapse")

        ctx.layout.editorContentDraft = "Conflicting unsplit draft"
        let baseRevBeforeConflict = try XCTUnwrap(ctx.layout.editorDraftBaseRevision)
        _ = try ctx.bridge.patchItem(
            id: itemB.item.id,
            patch: WorkspaceItemPatch(contentInline: "External server edit", baseRevision: baseRevBeforeConflict)
        )

        ctx.store.lastError = nil
        ctx.dispatcher.execute(commandId: "emacs.split_window_below")
        XCTAssertEqual(ctx.layout.splitOrientation, .none)
        XCTAssertEqual(ctx.layout.editorContentDraft, "Conflicting unsplit draft")
        XCTAssertEqual(ctx.layout.editorDraftBaseRevision, baseRevBeforeConflict)
        XCTAssertNotNil(ctx.store.lastError)

        ctx.store.lastError = nil
        ctx.dispatcher.execute(commandId: "emacs.split_window_right")
        XCTAssertEqual(ctx.layout.splitOrientation, .none)
        XCTAssertEqual(ctx.layout.editorContentDraft, "Conflicting unsplit draft")
        XCTAssertEqual(ctx.layout.editorDraftBaseRevision, baseRevBeforeConflict)
        XCTAssertNotNil(ctx.store.lastError)

        let reloadedB = try XCTUnwrap(try ctx.bridge.getItem(id: itemB.item.id))
        ctx.store.selectItem(itemB.item.id)
        ctx.layout.applyItemDetail(reloadedB)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)

        ctx.dispatcher.execute(commandId: "emacs.split_window_right")
        XCTAssertEqual(ctx.layout.splitOrientation, .horizontal)
        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertTrue(ctx.dispatcher.selectItem(itemA.item.id))
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 1)

        ctx.layout.editorContentDraft = "Conflicting split draft"
        let splitRev = try XCTUnwrap(ctx.layout.editorDraftBaseRevision)
        _ = try ctx.bridge.patchItem(
            id: itemA.item.id,
            patch: WorkspaceItemPatch(contentInline: "External A edit", baseRevision: splitRev)
        )

        for commandId in [
            "emacs.split_window_below",
            "emacs.split_window_right",
            "emacs.other_window",
            "emacs.delete_other_windows",
        ] {
            ctx.store.lastError = nil
            ctx.dispatcher.execute(commandId: commandId)
            XCTAssertEqual(ctx.layout.splitOrientation, .horizontal)
            XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 1)
            XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)
            XCTAssertEqual(ctx.layout.editorContentDraft, "Conflicting split draft")
            XCTAssertEqual(ctx.layout.editorDraftBaseRevision, splitRev)
            XCTAssertNotNil(ctx.store.lastError)
        }
    }

    func testItemDeletionAndTabClosePruneSplitPanes() async throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let itemA = try ctx.store.createItem(title: "Alpha", content: "A")
        let itemB = try ctx.store.createItem(title: "Beta", content: "B")
        let itemC = try ctx.store.createItem(title: "Gamma", content: "C")

        XCTAssertTrue(ctx.dispatcher.selectItem(itemA.item.id))
        ctx.dispatcher.execute(commandId: "emacs.split_window_right")
        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertTrue(ctx.dispatcher.selectItem(itemB.item.id))
        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertEqual(ctx.layout.primaryPaneItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.secondaryPaneItemId, itemB.item.id)

        try ctx.store.deleteItem(id: itemB.item.id, permanent: false)
        XCTAssertNil(ctx.layout.secondaryPaneItemId)
        XCTAssertEqual(ctx.layout.primaryPaneItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)

        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertTrue(ctx.dispatcher.selectItem(itemC.item.id))
        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertEqual(ctx.layout.secondaryPaneItemId, itemC.item.id)

        try ctx.bridge.deleteItem(id: itemC.item.id, permanent: true)
        await ctx.store.refreshFromStorage()
        XCTAssertNil(ctx.layout.secondaryPaneItemId)
        XCTAssertEqual(ctx.layout.primaryPaneItemId, itemA.item.id)

        ctx.dispatcher.execute(commandId: "emacs.other_window")
        let itemD = try ctx.store.createItem(title: "Delta", content: "D")
        XCTAssertTrue(ctx.dispatcher.selectItem(itemD.item.id))
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 1)

        try ctx.store.deleteItem(id: itemD.item.id, permanent: false)
        XCTAssertNil(ctx.layout.secondaryPaneItemId)
        XCTAssertNil(ctx.layout.selectedItemId)
        XCTAssertEqual(ctx.layout.primaryPaneItemId, itemA.item.id)

        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)

        let itemE = try ctx.store.createItem(title: "Epsilon", content: "E")
        XCTAssertTrue(ctx.dispatcher.selectItem(itemE.item.id))
        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertTrue(ctx.dispatcher.selectItem(itemA.item.id))
        XCTAssertEqual(ctx.layout.primaryPaneItemId, itemE.item.id)
        XCTAssertEqual(ctx.layout.secondaryPaneItemId, itemA.item.id)
        XCTAssertTrue(ctx.dispatcher.closeTab(itemId: itemE.item.id))
        XCTAssertNil(ctx.layout.primaryPaneItemId)
        XCTAssertEqual(ctx.layout.secondaryPaneItemId, itemA.item.id)
    }

    func testCommandPaletteExecutorAndAppVaultLockGuards() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let commandIds = Set(ctx.store.commands.map(\.id))
        let splitCommands = [
            "emacs.split_window_below",
            "emacs.split_window_right",
            "emacs.delete_other_windows",
            "emacs.other_window",
        ]
        for id in splitCommands {
            XCTAssertTrue(commandIds.contains(id))
            XCTAssertFalse(CommandPaletteFilter.filter(commands: ctx.store.commands, query: id).isEmpty)
        }

        _ = try ctx.bridge.setupVault(passphrase: "correct horse battery staple")
        let vaultFolder = try ctx.store.createFolder(name: "Vault", isVault: true)
        let secret = try ctx.store.createItem(
            title: "Vault Secret",
            content: "Top secret split body",
            folderId: vaultFolder.id,
            encrypt: true
        )
        let publicNote = try ctx.store.createItem(
            title: "Public Note",
            content: "Public split body",
            encrypt: false
        )

        let executor = TypicaCommandExecutor(onWorkspaceCommand: { commandId in
            ctx.dispatcher.execute(commandId: commandId)
        })
        let buffer = TestableTextBuffer(text: "hello")

        XCTAssertTrue(ctx.dispatcher.selectItem(secret.item.id))
        ctx.layout.openCommandPalette()
        executor.execute(
            FfiCommandInvocation(
                commandId: "emacs.split_window_right",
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
        XCTAssertEqual(ctx.layout.splitOrientation, .horizontal)
        XCTAssertFalse(ctx.layout.isCommandPalettePresented)

        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertTrue(ctx.dispatcher.selectItem(publicNote.item.id))
        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertEqual(ctx.layout.selectedItemId, secret.item.id)

        ctx.dispatcher.execute(commandId: "app.lock_vault")
        XCTAssertFalse(ctx.store.vaultUnlocked)
        XCTAssertTrue(ctx.layout.editorDraftLocked)
        XCTAssertEqual(ctx.layout.editorTitleDraft, "")
        XCTAssertEqual(ctx.layout.editorContentDraft, "")
        XCTAssertFalse(ctx.layout.isEditorFocused)
        XCTAssertNotEqual(ctx.layout.tabTitlesByItemId[secret.item.id], "Vault Secret")

        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 1)
        XCTAssertEqual(ctx.layout.selectedItemId, publicNote.item.id)
        XCTAssertFalse(ctx.layout.editorDraftLocked)
        XCTAssertEqual(ctx.layout.editorContentDraft, "Public split body")

        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertTrue(ctx.layout.editorDraftLocked)
        XCTAssertEqual(ctx.layout.editorContentDraft, "")

        XCTAssertTrue(try ctx.store.unlockVault(passphrase: "correct horse battery staple"))
        XCTAssertFalse(ctx.layout.editorDraftLocked)
        XCTAssertEqual(ctx.layout.editorTitleDraft, "Vault Secret")
        XCTAssertEqual(ctx.layout.editorContentDraft, "Top secret split body")

        let view = TypicaWorkspaceView(store: ctx.store, layout: ctx.layout)
        _ = view.body
        ctx.dispatcher.execute(commandId: "emacs.split_window_below")
        _ = view.body

        try ctx.store.setLocalPin("1234")
        ctx.dispatcher.execute(commandId: "app.lock_app")
        XCTAssertTrue(ctx.store.isAppLocked)
        XCTAssertEqual(ctx.layout.splitOrientation, .none)
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertNil(ctx.layout.primaryPaneItemId)
        XCTAssertNil(ctx.layout.secondaryPaneItemId)

        for id in splitCommands {
            ctx.dispatcher.execute(commandId: id)
            XCTAssertEqual(ctx.layout.splitOrientation, .none)
            XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
            XCTAssertNil(ctx.layout.primaryPaneItemId)
            XCTAssertNil(ctx.layout.secondaryPaneItemId)
        }
    }

    func testSplitPanePreservesSelectionAndScrollAcrossFocusSwitchesAndCollapse() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let itemA = try ctx.store.createItem(
            title: "Alpha",
            content: String(repeating: "Alpha line\n", count: 80)
        )
        let itemB = try ctx.store.createItem(
            title: "Beta",
            content: String(repeating: "Beta line\n", count: 80)
        )
        XCTAssertTrue(ctx.dispatcher.selectItem(itemA.item.id))

        ctx.layout.editorSelectionStart = 42
        ctx.layout.editorSelectionLength = 5
        ctx.layout.editorScrollOffset = 310.5
        ctx.layout.editorSplitPreviewScrollOffset = 72.25

        ctx.dispatcher.execute(commandId: "emacs.split_window_right")
        XCTAssertEqual(ctx.layout.splitOrientation, .horizontal)
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertEqual(
            ctx.layout.splitPaneEditorState(for: 0),
            SplitPaneEditorState(
                itemId: itemA.item.id,
                selectionStart: 42,
                selectionLength: 5,
                scrollOffset: 310.5,
                splitPreviewScrollOffset: 72.25
            )
        )
        XCTAssertEqual(
            ctx.layout.splitPaneEditorState(for: 1),
            SplitPaneEditorState(
                itemId: itemA.item.id,
                selectionStart: 42,
                selectionLength: 5,
                scrollOffset: 310.5,
                splitPreviewScrollOffset: 72.25
            )
        )

        ctx.layout.editorSelectionStart = 120
        ctx.layout.editorSelectionLength = 8
        ctx.layout.editorScrollOffset = 540.0
        ctx.layout.editorSplitPreviewScrollOffset = 140.0

        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 1)
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.editorSelectionStart, 42)
        XCTAssertEqual(ctx.layout.editorSelectionLength, 5)
        XCTAssertEqual(ctx.layout.editorScrollOffset, 310.5)
        XCTAssertEqual(ctx.layout.editorSplitPreviewScrollOffset, 72.25)

        ctx.layout.editorSelectionStart = 18
        ctx.layout.editorSelectionLength = 3
        ctx.layout.editorScrollOffset = 95.0
        ctx.layout.editorSplitPreviewScrollOffset = 24.5

        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 0)
        XCTAssertEqual(ctx.layout.editorSelectionStart, 120)
        XCTAssertEqual(ctx.layout.editorSelectionLength, 8)
        XCTAssertEqual(ctx.layout.editorScrollOffset, 540.0)
        XCTAssertEqual(ctx.layout.editorSplitPreviewScrollOffset, 140.0)
        XCTAssertEqual(ctx.layout.splitPaneEditorState(for: 1).selectionStart, 18)
        XCTAssertEqual(ctx.layout.splitPaneEditorState(for: 1).selectionLength, 3)
        XCTAssertEqual(ctx.layout.splitPaneEditorState(for: 1).scrollOffset, 95.0)
        XCTAssertEqual(ctx.layout.splitPaneEditorState(for: 1).splitPreviewScrollOffset, 24.5)

        XCTAssertTrue(ctx.dispatcher.focusSplitPane(index: 1))
        XCTAssertTrue(ctx.dispatcher.selectItem(itemB.item.id))
        XCTAssertEqual(ctx.layout.editorSelectionStart, 0)
        XCTAssertEqual(ctx.layout.editorSelectionLength, 0)
        XCTAssertEqual(ctx.layout.editorScrollOffset, 0)
        XCTAssertEqual(ctx.layout.editorSplitPreviewScrollOffset, 0)
        XCTAssertEqual(ctx.layout.splitPaneEditorState(for: 0).selectionStart, 120)
        XCTAssertEqual(ctx.layout.splitPaneEditorState(for: 0).scrollOffset, 540.0)

        ctx.layout.editorSelectionStart = 250
        ctx.layout.editorSelectionLength = 11
        ctx.layout.editorScrollOffset = 780.25
        ctx.layout.editorSplitPreviewScrollOffset = 215.75

        XCTAssertTrue(ctx.dispatcher.focusSplitPane(index: 0))
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.editorSelectionStart, 120)
        XCTAssertEqual(ctx.layout.editorSelectionLength, 8)
        XCTAssertEqual(ctx.layout.editorScrollOffset, 540.0)
        XCTAssertEqual(ctx.layout.editorSplitPreviewScrollOffset, 140.0)

        ctx.layout.updateSplitPaneEditorState(
            paneIndex: 1,
            selectionStart: 260,
            selectionLength: 4,
            scrollOffset: 805.5,
            splitPreviewScrollOffset: 225.0
        )
        XCTAssertEqual(ctx.layout.editorSelectionStart, 120)
        XCTAssertEqual(ctx.layout.editorScrollOffset, 540.0)

        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertEqual(ctx.layout.activeSplitPaneIndex, 1)
        XCTAssertEqual(ctx.layout.selectedItemId, itemB.item.id)
        XCTAssertEqual(ctx.layout.editorSelectionStart, 260)
        XCTAssertEqual(ctx.layout.editorSelectionLength, 4)
        XCTAssertEqual(ctx.layout.editorScrollOffset, 805.5)
        XCTAssertEqual(ctx.layout.editorSplitPreviewScrollOffset, 225.0)

        XCTAssertTrue(ctx.dispatcher.focusSplitPane(index: 0))
        XCTAssertTrue(ctx.dispatcher.closeSplitPane(index: 0))
        XCTAssertEqual(ctx.layout.splitOrientation, .none)
        XCTAssertEqual(ctx.layout.selectedItemId, itemB.item.id)
        XCTAssertEqual(ctx.layout.editorSelectionStart, 260)
        XCTAssertEqual(ctx.layout.editorSelectionLength, 4)
        XCTAssertEqual(ctx.layout.editorScrollOffset, 805.5)
        XCTAssertEqual(ctx.layout.editorSplitPreviewScrollOffset, 225.0)
        XCTAssertEqual(ctx.layout.secondaryPaneEditorState, SplitPaneEditorState())

        XCTAssertTrue(ctx.dispatcher.splitWindowBelow())
        ctx.layout.editorSelectionStart = 310
        ctx.layout.editorSelectionLength = 6
        ctx.layout.editorScrollOffset = 920.0
        ctx.layout.editorSplitPreviewScrollOffset = 300.0
        ctx.dispatcher.execute(commandId: "emacs.other_window")
        XCTAssertTrue(ctx.dispatcher.selectItem(itemA.item.id))
        ctx.layout.editorSelectionStart = 64
        ctx.layout.editorSelectionLength = 2
        ctx.layout.editorScrollOffset = 188.0
        ctx.layout.editorSplitPreviewScrollOffset = 44.0

        ctx.dispatcher.execute(commandId: "emacs.delete_other_windows")
        XCTAssertEqual(ctx.layout.splitOrientation, .none)
        XCTAssertEqual(ctx.layout.selectedItemId, itemA.item.id)
        XCTAssertEqual(ctx.layout.editorSelectionStart, 64)
        XCTAssertEqual(ctx.layout.editorSelectionLength, 2)
        XCTAssertEqual(ctx.layout.editorScrollOffset, 188.0)
        XCTAssertEqual(ctx.layout.editorSplitPreviewScrollOffset, 44.0)
        XCTAssertEqual(ctx.layout.secondaryPaneEditorState, SplitPaneEditorState())
    }
}

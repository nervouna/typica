import Foundation
import SwiftUI
import XCTest
@testable import TypicaAuth
@testable import TypicaCore
@testable import TypicaSettings
@testable import TypicaUI

@MainActor
final class AdaptiveLayoutTests: XCTestCase {
    func testAdaptiveLayoutTransitionsPreserveSelectionScrollAndFocus() {
        let layout = WorkspaceLayoutState(initialWidth: 1280)
        XCTAssertEqual(layout.mode, .regular)
        XCTAssertEqual(layout.splitVisibility, .all)

        layout.selectFolder("folder-1")
        layout.selectItem("item-42", title: "Note 42", content: "Paragraph content")
        layout.editorSelectionStart = 5
        layout.editorSelectionLength = 4
        layout.editorScrollOffset = 184.5
        layout.isEditorFocused = true
        layout.isInspectorPresented = true

        layout.updateContainerMetrics(width: 720, isCompactSizeClass: false)
        XCTAssertEqual(layout.mode, .medium)
        XCTAssertEqual(layout.splitVisibility, .doubleColumn)
        XCTAssertEqual(layout.selectedFolderId, "folder-1")
        XCTAssertEqual(layout.selectedItemId, "item-42")
        XCTAssertEqual(layout.editorSelectionStart, 5)
        XCTAssertEqual(layout.editorSelectionLength, 4)
        XCTAssertEqual(layout.editorScrollOffset, 184.5)
        XCTAssertTrue(layout.isEditorFocused)
        XCTAssertTrue(layout.isInspectorPresented)

        layout.updateContainerMetrics(width: 390, isCompactSizeClass: true)
        XCTAssertEqual(layout.mode, .compact)
        XCTAssertEqual(layout.selectedFolderId, "folder-1")
        XCTAssertEqual(layout.selectedItemId, "item-42")
        XCTAssertEqual(layout.compactPath.last, .item("item-42"))
        XCTAssertEqual(layout.editorSelectionStart, 5)
        XCTAssertEqual(layout.editorSelectionLength, 4)
        XCTAssertEqual(layout.editorScrollOffset, 184.5)
        XCTAssertTrue(layout.isEditorFocused)

        layout.updateContainerMetrics(width: 760, isCompactSizeClass: false)
        XCTAssertEqual(layout.mode, .medium)
        XCTAssertEqual(layout.splitVisibility, .doubleColumn)
        XCTAssertEqual(layout.selectedItemId, "item-42")
        XCTAssertEqual(layout.editorScrollOffset, 184.5)

        layout.updateContainerMetrics(width: 1180, isCompactSizeClass: false)
        XCTAssertEqual(layout.mode, .regular)
        XCTAssertEqual(layout.splitVisibility, .all)
        XCTAssertEqual(layout.selectedItemId, "item-42")
        XCTAssertEqual(layout.editorSelectionStart, 5)
        XCTAssertEqual(layout.editorSelectionLength, 4)
        XCTAssertEqual(layout.editorScrollOffset, 184.5)
        XCTAssertTrue(layout.isEditorFocused)
        XCTAssertTrue(layout.isInspectorPresented)

        layout.toggleSidebar()
        XCTAssertEqual(layout.splitVisibility, .detailOnly)
        layout.toggleSidebar()
        XCTAssertEqual(layout.splitVisibility, .all)
    }

    func testQuickCaptureCreatesItemAndSelectsIt() throws {
        let blobsURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-quick-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: blobsURL) }

        let bridge = try TypicaWorkspaceBridge(inMemoryBlobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let layout = WorkspaceLayoutState(initialWidth: 390)
        layout.updateContainerMetrics(width: 390, isCompactSizeClass: true)

        let created = try store.createQuickCapture(text: "Quick Idea\nRemember to benchmark WAL.")
        layout.selectItem(
            created.item.id,
            title: created.item.title,
            content: created.item.contentInline ?? ""
        )

        XCTAssertEqual(created.item.title, "Quick Idea")
        XCTAssertEqual(store.selectedItemId, created.item.id)
        XCTAssertEqual(layout.selectedItemId, created.item.id)
        XCTAssertEqual(layout.compactPath.last, .item(created.item.id))
    }

    func testIOSAndIPadOSBreakpointsAndFoldableWidthTransitions() {
        let layout = WorkspaceLayoutState(initialWidth: 0)
        XCTAssertEqual(layout.mode, .regular)
        XCTAssertEqual(layout.splitVisibility, .all)

        layout.updateContainerMetrics(width: 0, isCompactSizeClass: true)
        XCTAssertEqual(layout.mode, .compact)

        layout.updateContainerMetrics(width: 390, isCompactSizeClass: true)
        XCTAssertEqual(layout.mode, .compact)
        XCTAssertEqual(layout.splitVisibility, .all)

        layout.updateContainerMetrics(width: 680, isCompactSizeClass: true)
        XCTAssertEqual(layout.mode, .compact)

        layout.updateContainerMetrics(width: 720, isCompactSizeClass: false)
        XCTAssertEqual(layout.mode, .medium)
        XCTAssertEqual(layout.splitVisibility, .doubleColumn)

        layout.updateContainerMetrics(width: 507, isCompactSizeClass: true)
        XCTAssertEqual(layout.mode, .compact)

        layout.updateContainerMetrics(width: 678, isCompactSizeClass: false)
        XCTAssertEqual(layout.mode, .medium)
        XCTAssertEqual(layout.splitVisibility, .doubleColumn)

        layout.updateContainerMetrics(width: 1024, isCompactSizeClass: false)
        XCTAssertEqual(layout.mode, .regular)
        XCTAssertEqual(layout.splitVisibility, .all)

        layout.toggleSidebar()
        XCTAssertEqual(layout.splitVisibility, .detailOnly)
        layout.updateContainerMetrics(width: 720, isCompactSizeClass: false)
        XCTAssertEqual(layout.mode, .medium)
        XCTAssertEqual(layout.splitVisibility, .detailOnly)
        layout.toggleSidebar()
        XCTAssertEqual(layout.splitVisibility, .doubleColumn)
    }

    func testCompactModeFolderAndItemRouteReplacesActiveItemWithoutStackDuplicates() throws {
        let blobsURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-compact-nav-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: blobsURL) }

        let bridge = try TypicaWorkspaceBridge(inMemoryBlobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let folderA = try store.createFolder(name: "iPad Notes")
        let note1 = try store.createItem(title: "First Note", content: "One", folderId: folderA.id)
        let note2 = try store.createItem(title: "Second Note", content: "Two", folderId: folderA.id)

        let layout = WorkspaceLayoutState(initialWidth: 390)
        layout.updateContainerMetrics(width: 390, isCompactSizeClass: true)
        let dispatcher = WorkspaceCommandDispatcher(store: store, layout: layout)

        dispatcher.selectFolder(folderA.id)
        XCTAssertEqual(layout.compactPath, [.folder(folderA.id)])

        XCTAssertTrue(dispatcher.selectItem(note1.item.id))
        XCTAssertEqual(layout.compactPath, [.folder(folderA.id), .item(note1.item.id)])

        layout.editorContentDraft = "One updated"
        XCTAssertTrue(dispatcher.selectItem(note2.item.id))
        XCTAssertEqual(layout.compactPath, [.folder(folderA.id), .item(note2.item.id)])
        XCTAssertEqual(try bridge.getItem(id: note1.item.id)?.item.contentInline, "One updated")
    }

    func testWorkspaceAuthAndThemeViewsConstructAcrossCompactMediumAndRegularModes() throws {
        let blobsURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-views-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: blobsURL) }

        let bridge = try TypicaWorkspaceBridge(inMemoryBlobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()
        _ = try store.createItem(title: "Sample", content: "# Hello iOS")

        let suiteName = "typica-views-suite-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suiteName)!
        defer { defaults.removePersistentDomain(forName: suiteName) }
        let authStore = TypicaAuthStore(
            workspaceStore: store,
            keychain: InMemoryKeychainStore(),
            settingsDefaults: defaults
        )

        for width in [390.0, 740.0, 1180.0] {
            let layout = WorkspaceLayoutState(initialWidth: width)
            layout.updateContainerMetrics(width: width, isCompactSizeClass: width < 600)
            let workspaceView = TypicaWorkspaceView(
                store: store,
                layout: layout,
                authStore: authStore
            )
            _ = workspaceView.body
        }

        let authView = TypicaAuthView(workspaceStore: store, authStore: authStore)
        _ = authView.body

        let studioView = ThemeStudioView(store: store)
        _ = studioView.body

        let lockView = DeviceLockGateView(workspaceStore: store, authStore: authStore)
        _ = lockView.body
    }
}

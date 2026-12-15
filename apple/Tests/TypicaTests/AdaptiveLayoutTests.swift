import Foundation
import XCTest
@testable import TypicaCore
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
}

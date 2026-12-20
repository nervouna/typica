import Foundation
import XCTest
@testable import TypicaCore
@testable import TypicaUI

final class CommandPaletteTests: XCTestCase {
    func testListKeymapCommandsIncludesCanonicalCommands() {
        let commands = TypicaWorkspaceBridge.listCommands()
        let ids = Set(commands.map(\.id))
        XCTAssertTrue(ids.contains("nav.command_palette"))
        XCTAssertTrue(ids.contains("nav.toggle_sidebar"))
        XCTAssertTrue(ids.contains("nav.toggle_inspector"))
        XCTAssertTrue(ids.contains("item.new"))
        XCTAssertTrue(ids.contains("sync.trigger"))
        XCTAssertTrue(ids.contains("editor.toggle_preview"))
        XCTAssertTrue(ids.contains("vim.enter_normal"))
        XCTAssertTrue(ids.contains("emacs.kill_line"))
        XCTAssertTrue(ids.contains("emacs.isearch_forward"))
        XCTAssertTrue(ids.contains("emacs.isearch_backward"))
        XCTAssertTrue(ids.contains("emacs.find_file"))
        XCTAssertTrue(ids.contains("vim.search_forward"))
        XCTAssertTrue(ids.contains("vim.search_backward"))
        XCTAssertTrue(ids.contains("vim.search_next"))
        XCTAssertTrue(ids.contains("vim.search_prev"))
    }

    func testCommandPaletteFilteringAndRanking() {
        let commands = TypicaWorkspaceBridge.listCommands()

        let allMatches = CommandPaletteFilter.filter(commands: commands, query: "   ")
        XCTAssertEqual(allMatches.count, commands.count)

        let isearchMatches = CommandPaletteFilter.filter(commands: commands, query: "isearch")
        XCTAssertTrue(isearchMatches.contains(where: { $0.id == "emacs.isearch_forward" }))
        XCTAssertTrue(isearchMatches.contains(where: { $0.id == "emacs.isearch_backward" }))

        let findFileMatches = CommandPaletteFilter.filter(commands: commands, query: "emacs.find_file")
        XCTAssertEqual(findFileMatches.first?.id, "emacs.find_file")

        for vimSearchId in [
            "vim.search_forward",
            "vim.search_backward",
            "vim.search_next",
            "vim.search_prev",
        ] {
            let matches = CommandPaletteFilter.filter(commands: commands, query: vimSearchId)
            XCTAssertEqual(matches.first?.id, vimSearchId)
        }

        let sidebarMatches = CommandPaletteFilter.filter(commands: commands, query: "toggle sidebar")
        XCTAssertEqual(sidebarMatches.first?.id, "nav.toggle_sidebar")

        let syncMatches = CommandPaletteFilter.filter(commands: commands, query: "sync.trigger")
        XCTAssertEqual(syncMatches.first?.id, "sync.trigger")

        let fuzzyMatches = CommandPaletteFilter.filter(commands: commands, query: "tglinsp")
        XCTAssertTrue(fuzzyMatches.contains(where: { $0.id == "nav.toggle_inspector" }))

        let categoryMatches = CommandPaletteFilter.filter(commands: commands, query: "vim")
        XCTAssertFalse(categoryMatches.isEmpty)
        XCTAssertTrue(categoryMatches.contains(where: { $0.category == "vim" }))

        let none = CommandPaletteFilter.filter(commands: commands, query: "nonexistent_command_xyz")
        XCTAssertTrue(none.isEmpty)
    }

    @MainActor
    func testCommandPaletteExecutionDispatchesActions() throws {
        let blobsURL = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-cmd-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: blobsURL) }

        let bridge = try TypicaWorkspaceBridge(inMemoryBlobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let layout = WorkspaceLayoutState(initialWidth: 1200)
        layout.openCommandPalette()
        XCTAssertTrue(layout.isCommandPalettePresented)

        let dispatcher = WorkspaceCommandDispatcher(store: store, layout: layout)
        dispatcher.execute(commandId: "nav.toggle_inspector")
        XCTAssertTrue(layout.isInspectorPresented)
        XCTAssertFalse(layout.isCommandPalettePresented)

        let initialCount = store.items.count
        dispatcher.execute(commandId: "item.new")
        XCTAssertEqual(store.items.count, initialCount + 1)
        XCTAssertNotNil(store.selectedItemId)
        XCTAssertEqual(layout.selectedItemId, store.selectedItemId)
    }
}

import Foundation
import XCTest
@testable import TypicaCore
@testable import TypicaUI

@MainActor
final class WorkspaceStoreFilterSearchTests: XCTestCase {
    private func makeWorkspace() throws -> (
        tempDir: URL,
        bridge: TypicaWorkspaceBridge,
        store: TypicaWorkspaceStore,
        layout: WorkspaceLayoutState,
        dispatcher: WorkspaceCommandDispatcher
    ) {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-filter-search-\(UUID().uuidString)", isDirectory: true)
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

    func testTagAndPinnedFiltersSyncLayoutAndCreateInRoot() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let folderA = try ctx.store.createFolder(name: "Folder A")
        ctx.dispatcher.selectFolder(folderA.id)
        XCTAssertEqual(ctx.store.selectedFolderId, folderA.id)
        XCTAssertEqual(ctx.layout.selectedFolderId, folderA.id)

        ctx.store.selectTag("work")
        XCTAssertNil(ctx.store.selectedFolderId)
        XCTAssertNil(ctx.layout.selectedFolderId)

        ctx.dispatcher.execute(commandId: "item.new")
        let taggedNote = try XCTUnwrap(ctx.store.selectedItemDetail)
        XCTAssertNil(taggedNote.item.folderId)
        XCTAssertTrue(taggedNote.tags.contains(where: { $0.name == "work" }))

        XCTAssertTrue(ctx.dispatcher.submitQuickCapture(text: "Tagged Capture\nDetails"))
        let taggedCapture = try XCTUnwrap(ctx.store.selectedItemDetail)
        XCTAssertNil(taggedCapture.item.folderId)
        XCTAssertTrue(taggedCapture.tags.contains(where: { $0.name == "work" }))

        ctx.layout.selectFolder(folderA.id)
        ctx.dispatcher.execute(commandId: "item.new")
        XCTAssertNil(ctx.store.selectedItemDetail?.item.folderId)
        XCTAssertTrue(ctx.dispatcher.submitQuickCapture(text: "Authoritative Root Capture"))
        XCTAssertNil(ctx.store.selectedItemDetail?.item.folderId)

        ctx.dispatcher.selectFolder(folderA.id)
        XCTAssertEqual(ctx.store.selectedFolderId, folderA.id)
        XCTAssertEqual(ctx.layout.selectedFolderId, folderA.id)

        ctx.dispatcher.execute(commandId: "item.new")
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.folderId, folderA.id)
        XCTAssertTrue(ctx.dispatcher.submitQuickCapture(text: "Folder A Capture"))
        XCTAssertEqual(ctx.store.selectedItemDetail?.item.folderId, folderA.id)

        ctx.store.selectPinnedFilter()
        XCTAssertNil(ctx.store.selectedFolderId)
        XCTAssertNil(ctx.layout.selectedFolderId)

        ctx.dispatcher.execute(commandId: "item.new")
        XCTAssertNil(ctx.store.selectedItemDetail?.item.folderId)
        XCTAssertTrue(ctx.dispatcher.submitQuickCapture(text: "Pinned Filter Capture"))
        XCTAssertNil(ctx.store.selectedItemDetail?.item.folderId)
    }

    func testSelectFolderRefreshesActiveSearchHits() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let folderA = try ctx.store.createFolder(name: "Alpha")
        let folderB = try ctx.store.createFolder(name: "Beta")

        let itemA = try ctx.store.createItem(
            title: "Alpha Nebula",
            content: "nebula observation in alpha",
            folderId: folderA.id
        )
        let itemB = try ctx.store.createItem(
            title: "Beta Nebula",
            content: "nebula observation in beta",
            folderId: folderB.id
        )
        let itemRoot = try ctx.store.createItem(
            title: "Root Nebula",
            content: "nebula observation at root",
            folderId: nil
        )

        ctx.store.selectFolder(folderA.id)
        ctx.store.performSearch("nebula")
        XCTAssertEqual(ctx.store.searchHits.map(\.itemId), [itemA.item.id])

        ctx.store.selectFolder(folderB.id)
        XCTAssertEqual(ctx.store.searchQuery, "nebula")
        XCTAssertEqual(ctx.store.searchHits.map(\.itemId), [itemB.item.id])

        ctx.store.selectFolder(nil)
        XCTAssertEqual(
            Set(ctx.store.searchHits.map(\.itemId)),
            Set([itemA.item.id, itemB.item.id, itemRoot.item.id])
        )

        ctx.store.performSearch("   ")
        ctx.store.selectFolder(folderA.id)
        XCTAssertTrue(ctx.store.searchHits.isEmpty)
    }

    func testSelectTagFindsTaggedItemsBeyondFirst200UnfilteredRowsAndCapsAt200() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        var beyondTagIds: [String] = []
        for index in 0..<5 {
            let detail = try ctx.bridge.createItem(
                WorkspaceItemCreate(
                    title: "Beyond Target \(index)",
                    contentInline: "Tagged item \(index)",
                    tagNames: ["beyond"],
                    pinned: false
                )
            )
            beyondTagIds.append(detail.item.id)
        }

        for index in 0..<205 {
            _ = try ctx.bridge.createItem(
                WorkspaceItemCreate(
                    title: "Filler Pinned \(index)",
                    contentInline: "Unrelated \(index)",
                    tagNames: ["other"],
                    pinned: true
                )
            )
        }

        let first200Unfiltered = try ctx.bridge.listItems(WorkspaceItemFilter(limit: 200))
        XCTAssertEqual(first200Unfiltered.count, 200)
        XCTAssertFalse(first200Unfiltered.contains(where: { beyondTagIds.contains($0.id) }))

        ctx.store.selectTag("beyond")
        XCTAssertEqual(Set(ctx.store.items.map(\.id)), Set(beyondTagIds))

        for index in 0..<210 {
            _ = try ctx.bridge.createItem(
                WorkspaceItemCreate(
                    title: "Dense Tagged \(index)",
                    contentInline: "Dense \(index)",
                    tagNames: ["dense"],
                    pinned: false
                )
            )
        }

        ctx.store.selectTag("dense")
        XCTAssertEqual(ctx.store.items.count, 200)
    }
}

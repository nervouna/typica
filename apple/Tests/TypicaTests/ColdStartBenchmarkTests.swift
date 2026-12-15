import Foundation
import XCTest
@testable import TypicaCore

final class ColdStartBenchmarkTests: XCTestCase {
    private var tempRoot: URL!
    private var dbURL: URL!
    private var blobsURL: URL!

    override func setUpWithError() throws {
        tempRoot = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-coldstart-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempRoot, withIntermediateDirectories: true)
        dbURL = tempRoot.appendingPathComponent("fixture.db", isDirectory: false)
        blobsURL = tempRoot.appendingPathComponent("blobs", isDirectory: true)

        let seeder = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        var folderIds: [String] = []
        for idx in 0..<15 {
            let folder = try seeder.createFolder(name: "Folder \(idx)")
            folderIds.append(folder.id)
        }
        var tagNames: [String] = []
        for idx in 0..<25 {
            let tag = try seeder.createTag(name: "topic/\(idx)")
            tagNames.append(tag.name)
        }
        var lastItemId: String?
        for idx in 0..<200 {
            let item = try seeder.createItem(
                WorkspaceItemCreate(
                    kind: idx % 5 == 0 ? .plaintext : .markdown,
                    title: "Fixture Note \(idx)",
                    contentInline: "# Fixture \(idx)\n\nCold start benchmark payload for item \(idx).",
                    folderId: folderIds[idx % folderIds.count],
                    tagNames: [tagNames[idx % tagNames.count]],
                    pinned: idx < 5
                )
            )
            lastItemId = item.item.id
        }
        try seeder.setLastOpenItemId(lastItemId)
        _ = try seeder.setConfig(key: "theme.active", valueJson: "\"dark\"")
    }

    override func tearDownWithError() throws {
        if let tempRoot {
            try? FileManager.default.removeItem(at: tempRoot)
        }
    }

    func testColdStartSnapshotUnder80MillisecondsOnFixture() throws {
        let coldStart = try TypicaWorkspaceBridge.openAndColdStart(
            databaseURL: dbURL,
            blobsDirectoryURL: blobsURL,
            recentLimit: 50
        )
        let snapshot = coldStart.timing.snapshot
        XCTAssertEqual(snapshot.folders.count, 15)
        XCTAssertEqual(snapshot.tags.count, 25)
        XCTAssertEqual(snapshot.recentItems.count, 50)
        XCTAssertNotNil(snapshot.lastOpenItem)
        XCTAssertEqual(snapshot.theme.id, "dark")

        print("MEASURED_COLD_START_MS=\(String(format: "%.2f", coldStart.timing.elapsedMilliseconds))")
        XCTAssertLessThan(
            coldStart.timing.elapsedMilliseconds,
            80.0,
            "Cold start took \(coldStart.timing.elapsedMilliseconds) ms, exceeding 80 ms budget"
        )
    }

    func testStoreColdStartAndBackgroundRefresh() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = await MainActor.run { TypicaWorkspaceStore(bridge: bridge) }

        try await MainActor.run {
            try store.bootstrapColdStart(recentLimit: 50)
        }

        let latency = await MainActor.run { store.coldStartLatencyMs }
        XCTAssertNotNil(latency)
        XCTAssertLessThan(latency ?? 999.0, 80.0)

        let countBefore = await MainActor.run { store.items.count }
        XCTAssertEqual(countBefore, 50)

        _ = try bridge.createItem(
            WorkspaceItemCreate(
                kind: .markdown,
                title: "Background Added Item",
                contentInline: "Added directly to storage."
            )
        )
        await store.refreshFromStorage(recentLimit: 50)

        let containsNewItem = await MainActor.run {
            store.items.contains(where: { $0.title == "Background Added Item" })
        }
        XCTAssertTrue(containsNewItem)
    }
}

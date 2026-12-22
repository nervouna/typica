#if os(macOS)
import Foundation
import XCTest
@testable import TypicaCore
@testable import TypicaShareExtension

final class MacStorageResolutionTests: XCTestCase {
    func testOverrideSkipsEntitlementAndFilesystemLookups() {
        let fileManager = StorageFileManager()
        let override = fileManager.supportURL.appendingPathComponent("Override", isDirectory: true)
        let base = TypicaAppIdentity.resolveStorageBaseURL(
            overrideBaseURL: override,
            fileManager: fileManager,
            applicationGroups: {
                XCTFail("An override must not require an entitlement lookup")
                return [TypicaAppIdentity.appGroupIdentifier]
            }
        )

        XCTAssertEqual(base, override)
        XCTAssertTrue(fileManager.groupLookups.isEmpty)
        XCTAssertEqual(fileManager.supportLookups, 0)
    }

    func testAbsentOrUnrelatedEntitlementSkipsGroupLookup() {
        let group = TypicaAppIdentity.appGroupIdentifier
        let unrelatedGroups: [[String]?] = [nil, [], [group + ".other"]]

        for applicationGroups in unrelatedGroups {
            let fileManager = StorageFileManager()
            let base = TypicaAppIdentity.resolveStorageBaseURL(
                fileManager: fileManager,
                applicationGroups: { applicationGroups }
            )

            XCTAssertEqual(base, fileManager.localBaseURL)
            XCTAssertTrue(fileManager.groupLookups.isEmpty)
            XCTAssertEqual(fileManager.supportLookups, 1)
        }
    }

    func testMatchingEntitlementUsesAvailableGroupContainer() {
        let fileManager = StorageFileManager()
        let group = TypicaAppIdentity.appGroupIdentifier
        let base = TypicaAppIdentity.resolveStorageBaseURL(
            fileManager: fileManager,
            applicationGroups: { [group + ".other", group] }
        )

        XCTAssertEqual(base, fileManager.groupURL)
        XCTAssertEqual(fileManager.groupLookups, [group])
        XCTAssertEqual(fileManager.supportLookups, 0)
    }

    func testMatchingEntitlementFallsBackWhenTheGroupURLIsUnavailable() {
        let fileManager = StorageFileManager()
        fileManager.groupURL = nil
        let group = TypicaAppIdentity.appGroupIdentifier
        let base = TypicaAppIdentity.resolveStorageBaseURL(
            fileManager: fileManager,
            applicationGroups: { [group] }
        )

        XCTAssertEqual(base, fileManager.localBaseURL)
        XCTAssertEqual(fileManager.groupLookups, [group])
        XCTAssertEqual(fileManager.supportLookups, 1)
    }

    func testFreshStandaloneWorkspaceReopensCollectedContent() throws {
        let fileManager = StorageFileManager()
        defer { try? fileManager.removeItem(at: fileManager.rootURL) }
        let base = TypicaAppIdentity.resolveStorageBaseURL(
            fileManager: fileManager,
            applicationGroups: { nil }
        )
        XCTAssertEqual(base, fileManager.localBaseURL)

        let locations = TypicaWorkspaceBridge.defaultStorageLocations(appGroupOrSupportBase: base)
        let bytes = Data([1, 2, 3])
        let itemID: String
        do {
            let bridge = try TypicaWorkspaceBridge(
                databaseURL: locations.databaseURL,
                blobsDirectoryURL: locations.blobsDirectoryURL
            )
            _ = try bridge.loadColdStartSnapshot()
            let collector = try ShareIngestionCoordinator(
                bridge: bridge,
                containerBaseURL: bridge.blobsDirectoryURL.deletingLastPathComponent(),
                fileManager: fileManager
            )
            let saved = try collector.ingest(
                .file(data: bytes, filename: "sample.bin", mimeType: "application/octet-stream", notes: nil)
            )
            itemID = saved.item.item.id
        }

        let reopenedBase = TypicaAppIdentity.resolveStorageBaseURL(
            fileManager: fileManager,
            applicationGroups: { nil }
        )
        let collector = try ShareIngestionCoordinator(containerBaseURL: reopenedBase, fileManager: fileManager)
        XCTAssertEqual(collector.bridge.databaseURL, locations.databaseURL)
        XCTAssertEqual(collector.bridge.blobsDirectoryURL, locations.blobsDirectoryURL)
        XCTAssertEqual(
            collector.stagedBlobsDirectoryURL,
            fileManager.localBaseURL.appendingPathComponent("staged-blobs", isDirectory: true)
        )
        let item = try XCTUnwrap(collector.bridge.getItem(id: itemID))
        let sha256 = try XCTUnwrap(item.item.blobSha256)
        XCTAssertEqual(item.item.title, "sample.bin")
        XCTAssertEqual(try collector.bridge.getCachedBlob(sha256: sha256), bytes)

        let pending = try collector.pendingStagedBlobs()
        XCTAssertEqual(pending.map(\.itemId), [itemID])
        let descriptor = try XCTUnwrap(pending.first)
        XCTAssertEqual(try collector.stagedBlobData(for: descriptor), bytes)
        XCTAssertTrue(fileManager.groupLookups.isEmpty)
    }
}

private final class StorageFileManager: FileManager, @unchecked Sendable {
    let rootURL: URL
    let supportURL: URL
    var groupURL: URL?
    var groupLookups: [String] = []
    var supportLookups = 0

    var localBaseURL: URL {
        supportURL.appendingPathComponent("Typica", isDirectory: true)
    }

    override init() {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        self.rootURL = root
        self.supportURL = root.appendingPathComponent("Application Support", isDirectory: true)
        self.groupURL = root.appendingPathComponent("Group Containers", isDirectory: true)
        super.init()
    }

    override func containerURL(forSecurityApplicationGroupIdentifier groupIdentifier: String) -> URL? {
        groupLookups.append(groupIdentifier)
        return groupURL
    }

    override func urls(for directory: SearchPathDirectory, in domainMask: SearchPathDomainMask) -> [URL] {
        XCTAssertEqual(directory, .applicationSupportDirectory)
        XCTAssertEqual(domainMask, .userDomainMask)
        supportLookups += 1
        return [supportURL]
    }
}
#endif

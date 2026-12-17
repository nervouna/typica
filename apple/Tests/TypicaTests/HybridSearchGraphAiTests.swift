import Foundation
import SwiftUI
import XCTest
@testable import TypicaCore
@testable import TypicaUI

final class HybridSearchGraphAiTests: XCTestCase {
    private var tempRoot: URL!
    private var dbURL: URL!
    private var blobsURL: URL!

    override func setUpWithError() throws {
        tempRoot = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-m13-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempRoot, withIntermediateDirectories: true)
        dbURL = tempRoot.appendingPathComponent("workspace.db", isDirectory: false)
        blobsURL = tempRoot.appendingPathComponent("blobs", isDirectory: true)
    }

    override func tearDownWithError() throws {
        if let tempRoot {
            try? FileManager.default.removeItem(at: tempRoot)
        }
    }

    func testBridgeRemoteSearchGraphAndAiReindexEnforceVaultIsolation() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_m13_bridge")
        defer { server.stop() }

        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        _ = try bridge.setupVault(passphrase: "correct horse battery staple")

        let workFolder = try bridge.createFolder(name: "Work", isVault: false)
        let vaultFolder = try bridge.createFolder(name: "VaultRoot", isVault: true)
        let vaultChild = try bridge.createFolder(name: "VaultChild", parentId: vaultFolder.id, isVault: false)

        let target = try bridge.createItem(
            WorkspaceItemCreate(
                id: "m13-target",
                kind: .markdown,
                title: "Semantic Retrieval Spec",
                contentInline: "Hybrid RRF search details.",
                folderId: workFolder.id,
                pinned: true
            )
        )
        let source = try bridge.createItem(
            WorkspaceItemCreate(
                id: "m13-source",
                kind: .markdown,
                title: "Overview Note",
                contentInline: "See [[m13-target|Semantic Retrieval Spec]] for details.",
                folderId: workFolder.id
            )
        )
        let vaultItem = try bridge.createItem(
            WorkspaceItemCreate(
                id: "m13-vault-item",
                kind: .markdown,
                title: "Vault Secret Note",
                contentInline: "Hidden secret content.",
                folderId: vaultChild.id,
                encrypt: false
            )
        )
        XCTAssertEqual(vaultItem.item.encryptionMode, .e2eeV1)

        let localExcl = try bridge.queryGraph(folderId: nil, includeVault: false)
        XCTAssertEqual(Set(localExcl.nodes.map(\.id)), Set([target.item.id, source.item.id]))
        XCTAssertEqual(localExcl.edges.count, 1)

        let localIncl = try bridge.queryGraph(folderId: nil, includeVault: true)
        XCTAssertTrue(localIncl.nodes.contains(where: { $0.id == vaultItem.item.id && $0.fromVault }))

        bridge.lockVault()
        let lockedIncl = try bridge.queryGraph(folderId: nil, includeVault: true)
        XCTAssertFalse(lockedIncl.nodes.contains(where: { $0.id == vaultItem.item.id }))

        server.setRemoteGraph(
            nodes: [
                [
                    "id": target.item.id,
                    "title": "Semantic Retrieval Spec",
                    "kind": "markdown",
                    "folder_id": workFolder.id,
                    "pinned": true,
                    "updated_at": 100,
                ],
                [
                    "id": "m13-remote-only",
                    "title": "Remote Knowledge Node",
                    "kind": "markdown",
                    "folder_id": workFolder.id,
                    "pinned": false,
                    "updated_at": 101,
                ],
                [
                    "id": vaultItem.item.id,
                    "title": "[Encrypted]",
                    "kind": "markdown",
                    "folder_id": vaultChild.id,
                    "pinned": false,
                    "updated_at": 102,
                ],
            ],
            edges: [
                [
                    "source": "m13-remote-only",
                    "target": target.item.id,
                    "link_type": "reference",
                    "context_snippet": "[[m13-target]]",
                ],
                [
                    "source": vaultItem.item.id,
                    "target": target.item.id,
                    "link_type": "reference",
                    "context_snippet": NSNull(),
                ],
            ]
        )
        server.setRemoteSearchResponse(
            results: [
                [
                    "item_id": target.item.id,
                    "title": "Semantic Retrieval Spec",
                    "kind": "markdown",
                    "mime_type": "text/markdown",
                    "folder_id": workFolder.id,
                    "snippet": "Hybrid RRF search details.",
                    "score": 0.042,
                    "fts_rank": 1,
                    "vector_rank": 1,
                    "vector_score": 0.94,
                    "tags": ["search"],
                    "created_at": 100,
                    "updated_at": 100,
                ],
                [
                    "item_id": vaultItem.item.id,
                    "title": "[Encrypted]",
                    "kind": "markdown",
                    "mime_type": "text/markdown",
                    "folder_id": vaultChild.id,
                    "snippet": "",
                    "score": 0.01,
                    "fts_rank": NSNull(),
                    "vector_rank": NSNull(),
                    "vector_score": NSNull(),
                    "tags": [Any](),
                    "created_at": 102,
                    "updated_at": 102,
                ],
            ]
        )
        server.setAiStatus(itemId: target.item.id, status: "indexed", aiEnabled: true, revision: 1)

        try bridge.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_m13_bridge",
                deviceId: "apple-test"
            )
        )

        let remoteGraph = try await bridge.fetchRemoteGraphAsync(folderId: nil)
        XCTAssertEqual(Set(remoteGraph.nodes.map(\.id)), Set([target.item.id, "m13-remote-only"]))
        XCTAssertEqual(remoteGraph.edges.count, 1)

        let hybridRes = try await bridge.remoteSearchAsync(
            query: "retrieval",
            mode: .hybrid,
            folderId: workFolder.id,
            kind: .markdown,
            limit: 20,
            offset: 0
        )
        XCTAssertEqual(hybridRes.modeRequested, .hybrid)
        XCTAssertEqual(hybridRes.modeUsed, "hybrid")
        XCTAssertEqual(hybridRes.results.map(\.itemId), [target.item.id])
        XCTAssertEqual(hybridRes.results.first?.vectorRank, 1)
        XCTAssertEqual(hybridRes.results.first?.ftsRank, 1)

        let aiStatus = try await bridge.getAiIndexStatusAsync(itemId: target.item.id)
        XCTAssertEqual(aiStatus.status, .indexed)
        XCTAssertTrue(aiStatus.aiEnabled)

        let reindexRes = try await bridge.triggerAiReindexAsync(itemId: target.item.id)
        XCTAssertTrue(reindexRes.queued)
        XCTAssertEqual(reindexRes.status, .pending)

        do {
            _ = try await bridge.getAiIndexStatusAsync(itemId: vaultItem.item.id)
            XCTFail("Expected vault item AI status lookup to fail")
        } catch let err as WorkspaceError {
            guard case .invalidInput = err else {
                return XCTFail("Expected invalidInput, got \(err)")
            }
        }

        do {
            _ = try await bridge.triggerAiReindexAsync(itemId: vaultItem.item.id)
            XCTFail("Expected vault item AI reindex to fail")
        } catch let err as WorkspaceError {
            guard case .invalidInput = err else {
                return XCTFail("Expected invalidInput, got \(err)")
            }
        }

        XCTAssertFalse(server.recordedAiRequests().contains(where: { $0.itemId == vaultItem.item.id }))
    }

    @MainActor
    func testStoreSearchModeSwitchingHybridSemanticAndOfflineFallback() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_m13_search")
        var serverStopped = false
        defer {
            if !serverStopped {
                server.stop()
            }
        }

        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        _ = try bridge.setupVault(passphrase: "correct horse battery staple")
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let vaultFolder = try store.createFolder(name: "Private", isVault: true)
        let publicNote = try store.createItem(
            title: "Vector Architecture",
            content: "Local FTS5 keyword quantum anchor.",
            encrypt: false
        )
        let vaultNote = try store.createItem(
            title: "Vault Quantum Secret",
            content: "Encrypted quantum secret.",
            folderId: vaultFolder.id,
            encrypt: true
        )

        XCTAssertEqual(store.searchMode, .localFts)
        store.performSearch("quantum")
        XCTAssertEqual(
            Set(store.searchHits.map(\.itemId)),
            Set([publicNote.item.id, vaultNote.item.id])
        )
        XCTAssertFalse(store.searchIsDegradedFallback)

        await store.setSearchModeAsync(.hybrid)
        XCTAssertEqual(store.searchMode, .hybrid)
        XCTAssertTrue(store.searchIsDegradedFallback)
        XCTAssertNotNil(store.searchNotice)
        XCTAssertNil(store.lastError)
        XCTAssertTrue(store.searchHits.contains(where: { $0.itemId == publicNote.item.id }))

        server.setRemoteSearchResponse(
            results: [
                [
                    "item_id": publicNote.item.id,
                    "title": "Vector Architecture",
                    "kind": "markdown",
                    "mime_type": "text/markdown",
                    "folder_id": NSNull(),
                    "snippet": "Semantic match for distributed embeddings",
                    "score": 0.088,
                    "fts_rank": 1,
                    "vector_rank": 2,
                    "vector_score": 0.89,
                    "tags": ["ai"],
                    "created_at": 100,
                    "updated_at": 100,
                ],
                [
                    "item_id": vaultNote.item.id,
                    "title": "[Encrypted]",
                    "kind": "markdown",
                    "mime_type": "text/markdown",
                    "folder_id": vaultFolder.id,
                    "snippet": "",
                    "score": 0.01,
                    "fts_rank": NSNull(),
                    "vector_rank": NSNull(),
                    "vector_score": NSNull(),
                    "tags": [Any](),
                    "created_at": 100,
                    "updated_at": 100,
                ],
            ]
        )
        try store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_m13_search",
                deviceId: "apple-store-test"
            )
        )

        await store.performSearchAsync("distributed embeddings", mode: .hybrid)
        XCTAssertEqual(store.searchMode, .hybrid)
        XCTAssertFalse(store.searchIsDegradedFallback)
        XCTAssertNil(store.searchNotice)
        XCTAssertEqual(store.searchHits.map(\.itemId), [publicNote.item.id])
        XCTAssertEqual(store.searchHits.first?.isRemote, true)
        XCTAssertEqual(store.searchHits.first?.vectorRank, 2)
        XCTAssertFalse(store.searchHits.contains(where: { $0.itemId == vaultNote.item.id }))

        await store.setSearchModeAsync(.semantic)
        XCTAssertEqual(store.searchMode, .semantic)
        XCTAssertEqual(server.recordedSearchRequests().last?.mode, "semantic")

        server.setRemoteSearchResponse(
            results: [
                [
                    "item_id": publicNote.item.id,
                    "title": "Vector Architecture",
                    "kind": "markdown",
                    "mime_type": "text/markdown",
                    "folder_id": NSNull(),
                    "snippet": "Fallback FTS5 hit",
                    "score": 0.02,
                    "fts_rank": 1,
                    "vector_rank": NSNull(),
                    "vector_score": NSNull(),
                    "tags": [Any](),
                    "created_at": 100,
                    "updated_at": 100,
                ]
            ],
            modeUsedOverride: "fts5_only",
            degraded: true
        )
        await store.performSearchAsync("quantum", mode: .semantic)
        XCTAssertTrue(store.searchIsDegradedFallback)
        XCTAssertEqual(store.searchUsedModeLabel, "fts5_only")
        XCTAssertNotNil(store.searchNotice)

        server.stop()
        serverStopped = true
        await store.performSearchAsync("quantum", mode: .hybrid)
        XCTAssertTrue(store.searchIsDegradedFallback)
        XCTAssertNotNil(store.searchNotice)
        XCTAssertNil(store.lastError)
        XCTAssertTrue(store.searchHits.contains(where: { $0.itemId == publicNote.item.id }))

        await store.setSearchModeAsync(.localFts)
        XCTAssertEqual(store.searchMode, .localFts)
        XCTAssertFalse(store.searchIsDegradedFallback)
        XCTAssertNil(store.searchNotice)
        XCTAssertTrue(store.searchHits.contains(where: { $0.itemId == vaultNote.item.id && $0.fromVault }))
    }

    @MainActor
    func testStoreKnowledgeGraphLocalVaultFilteringRemoteAndOfflineFallback() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_m13_graph")
        var serverStopped = false
        defer {
            if !serverStopped {
                server.stop()
            }
        }

        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        _ = try bridge.setupVault(passphrase: "correct horse battery staple")
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let workFolder = try store.createFolder(name: "Work", isVault: false)
        let vaultFolder = try store.createFolder(name: "Vault", isVault: true)

        let noteA = try store.createItem(
            title: "Graph Node A",
            content: "Target node",
            folderId: workFolder.id
        )
        let noteB = try store.createItem(
            title: "Graph Node B",
            content: "Links to [[\(noteA.item.id)]]",
            folderId: workFolder.id
        )
        let vaultNote = try store.createItem(
            title: "Secret Graph Node",
            content: "Private note",
            folderId: vaultFolder.id,
            encrypt: true
        )

        await store.loadGraph(folderId: nil, includeVault: false, preferRemote: false)
        XCTAssertFalse(store.graphIsRemote)
        XCTAssertFalse(store.graphIncludesVault)
        XCTAssertEqual(Set(store.graphSnapshot.nodes.map(\.id)), Set([noteA.item.id, noteB.item.id]))
        XCTAssertEqual(store.graphSnapshot.edges.count, 1)

        await store.loadGraph(folderId: nil, includeVault: true, preferRemote: false)
        XCTAssertTrue(store.graphIncludesVault)
        XCTAssertTrue(store.graphSnapshot.nodes.contains(where: { $0.id == vaultNote.item.id && $0.fromVault }))

        store.lockVault()
        XCTAssertFalse(store.graphIncludesVault)
        XCTAssertFalse(store.graphSnapshot.nodes.contains(where: { $0.id == vaultNote.item.id || $0.fromVault }))

        _ = try store.unlockVault(passphrase: "correct horse battery staple")
        await store.loadGraph(folderId: workFolder.id, includeVault: true, preferRemote: false)
        XCTAssertEqual(Set(store.graphSnapshot.nodes.map(\.id)), Set([noteA.item.id, noteB.item.id]))

        await store.loadGraph(folderId: nil, includeVault: true, preferRemote: true)
        XCTAssertFalse(store.graphIsRemote)
        XCTAssertFalse(store.graphIncludesVault)
        XCTAssertNotNil(store.graphNotice)
        XCTAssertFalse(store.graphSnapshot.nodes.contains(where: { $0.id == vaultNote.item.id }))

        server.setRemoteGraph(
            nodes: [
                [
                    "id": noteA.item.id,
                    "title": "Graph Node A",
                    "kind": "markdown",
                    "folder_id": workFolder.id,
                    "pinned": false,
                    "updated_at": 100,
                ],
                [
                    "id": "remote-graph-node",
                    "title": "Remote Only Node",
                    "kind": "markdown",
                    "folder_id": workFolder.id,
                    "pinned": false,
                    "updated_at": 101,
                ],
                [
                    "id": vaultNote.item.id,
                    "title": "[Encrypted]",
                    "kind": "markdown",
                    "folder_id": vaultFolder.id,
                    "pinned": false,
                    "updated_at": 102,
                ],
            ],
            edges: [
                [
                    "source": "remote-graph-node",
                    "target": noteA.item.id,
                    "link_type": "reference",
                    "context_snippet": "ref",
                ]
            ]
        )
        try store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_m13_graph",
                deviceId: "apple-graph-test"
            )
        )

        await store.loadGraph(folderId: nil, includeVault: true, preferRemote: true)
        XCTAssertTrue(store.graphIsRemote)
        XCTAssertFalse(store.graphIncludesVault)
        XCTAssertNil(store.graphNotice)
        XCTAssertEqual(Set(store.graphSnapshot.nodes.map(\.id)), Set([noteA.item.id, "remote-graph-node"]))

        server.stop()
        serverStopped = true
        await store.loadGraph(folderId: nil, includeVault: false, preferRemote: true)
        XCTAssertFalse(store.graphIsRemote)
        XCTAssertNotNil(store.graphNotice)
        XCTAssertNil(store.graphError)
        XCTAssertEqual(Set(store.graphSnapshot.nodes.map(\.id)), Set([noteA.item.id, noteB.item.id]))
    }

    @MainActor
    func testStoreAiIndexStatusAndReindexE2eeIsolationAndStateTransitions() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_m13_ai")
        defer { server.stop() }

        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        _ = try bridge.setupVault(passphrase: "correct horse battery staple")
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let vaultRoot = try store.createFolder(name: "VaultRoot", isVault: true)
        let vaultNested = try store.createFolder(name: "VaultNested", parentId: vaultRoot.id, isVault: false)
        let publicNote = try store.createItem(
            title: "Public AI Note",
            content: "Multimodal indexing target.",
            encrypt: false
        )
        let vaultItem = try store.createItem(
            title: "Vault Direct Note",
            content: "Secret E2EE content.",
            folderId: vaultNested.id,
            encrypt: false
        )

        XCTAssertFalse(store.isItemVaultIsolated(publicNote.item))
        XCTAssertTrue(store.isItemVaultIsolated(vaultItem.item))

        await store.refreshAiIndexStatus(for: publicNote.item.id)
        XCTAssertNil(store.aiIndexStatus)
        XCTAssertNotNil(store.aiStatusMessage)
        XCTAssertNil(store.aiStatusError)

        server.setAiStatus(itemId: publicNote.item.id, status: "indexed", aiEnabled: true, revision: 1)
        try store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_m13_ai",
                deviceId: "apple-ai-test"
            )
        )

        await store.refreshAiIndexStatus(for: publicNote.item.id)
        XCTAssertEqual(store.aiIndexStatus?.status, .indexed)
        XCTAssertEqual(store.aiIndexStatus?.aiEnabled, true)
        XCTAssertNil(store.aiStatusError)

        let reindex = await store.triggerAiReindex(for: publicNote.item.id)
        XCTAssertEqual(reindex?.queued, true)
        XCTAssertEqual(reindex?.status, .pending)
        XCTAssertEqual(store.aiIndexStatus?.status, .pending)
        XCTAssertNil(store.aiStatusError)

        await store.refreshAiIndexStatus(for: vaultItem.item.id)
        XCTAssertNil(store.aiIndexStatus)
        XCTAssertNil(store.aiStatusError)

        let blockedReindex = await store.triggerAiReindex(for: vaultItem.item.id)
        XCTAssertNil(blockedReindex)
        XCTAssertNotNil(store.aiStatusError)
        XCTAssertFalse(server.recordedAiRequests().contains(where: { $0.itemId == vaultItem.item.id }))
    }

    @MainActor
    func testLayoutGraphPresentationResetsOnAppLock() throws {
        let bridge = try TypicaWorkspaceBridge(inMemoryBlobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()
        try store.setLocalPin("135790")

        let layout = WorkspaceLayoutState(initialWidth: 1200)
        layout.bind(to: store)
        layout.isGraphPresented = true
        XCTAssertTrue(layout.isGraphPresented)

        try store.lockApp()
        XCTAssertFalse(layout.isGraphPresented)
    }

    @MainActor
    func testKnowledgeGraphAndWorkspaceViewConstructAcrossStates() async throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        _ = try bridge.setupVault(passphrase: "correct horse battery staple")
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let vaultFolder = try store.createFolder(name: "Vault", isVault: true)
        let publicNote = try store.createItem(
            title: "Public Graph Note",
            content: "Body with search term",
            encrypt: false
        )
        let vaultNote = try store.createItem(
            title: "Vault Graph Note",
            content: "Private body",
            folderId: vaultFolder.id,
            encrypt: true
        )

        await store.loadGraph(folderId: nil, includeVault: true, preferRemote: false)
        await store.setSearchModeAsync(.hybrid)
        await store.performSearchAsync("search")

        let layout = WorkspaceLayoutState(initialWidth: 1200)
        layout.bind(to: store)
        layout.isInspectorPresented = true
        layout.isGraphPresented = true

        store.selectItem(publicNote.item.id)
        let workspacePublic = TypicaWorkspaceView(store: store, layout: layout)
        XCTAssertNotNil(workspacePublic.body)

        store.selectItem(vaultNote.item.id)
        let workspaceVault = TypicaWorkspaceView(store: store, layout: layout)
        XCTAssertNotNil(workspaceVault.body)

        let graphView = KnowledgeGraphView(store: store) { selectedId in
            store.selectItem(selectedId)
        }
        XCTAssertNotNil(graphView.body)
    }

    @MainActor
    func testInFlightVaultGraphLoadDoesNotRepopulateAfterLockVault() async throws {
        let gate = GraphLoadTestGate()
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        _ = try bridge.setupVault(passphrase: "correct horse battery staple")
        let store = TypicaWorkspaceStore(
            bridge: bridge,
            localGraphExecutor: { folderId, includeVault in
                let snapshot = try await bridge.queryGraphAsync(folderId: folderId, includeVault: includeVault)
                if includeVault {
                    await gate.signalArrivalAndWaitForRelease()
                }
                return snapshot
            }
        )
        try store.bootstrapColdStart()

        let workFolder = try store.createFolder(name: "Work", isVault: false)
        let vaultFolder = try store.createFolder(name: "Vault", isVault: true)
        let publicNote = try store.createItem(
            title: "Public Graph Node",
            content: "Public body",
            folderId: workFolder.id,
            encrypt: false
        )
        let vaultNote = try store.createItem(
            title: "Secret Vault Node",
            content: "Secret body",
            folderId: vaultFolder.id,
            encrypt: true
        )

        await store.loadGraph(folderId: nil, includeVault: false, preferRemote: false)
        XCTAssertEqual(Set(store.graphSnapshot.nodes.map(\.id)), Set([publicNote.item.id]))

        let loadTask = Task { @MainActor in
            await store.loadGraph(folderId: nil, includeVault: true, preferRemote: false)
        }
        await gate.waitForArrival()
        XCTAssertTrue(store.isLoadingGraph)

        store.lockVault()
        XCTAssertFalse(store.vaultUnlocked)
        XCTAssertFalse(store.isLoadingGraph)
        XCTAssertFalse(store.graphIncludesVault)
        XCTAssertEqual(Set(store.graphSnapshot.nodes.map(\.id)), Set([publicNote.item.id]))

        await gate.release()
        await loadTask.value

        XCTAssertFalse(store.graphIncludesVault)
        XCTAssertFalse(store.isLoadingGraph)
        XCTAssertFalse(store.graphSnapshot.nodes.contains(where: { $0.id == vaultNote.item.id || $0.fromVault }))
        XCTAssertEqual(Set(store.graphSnapshot.nodes.map(\.id)), Set([publicNote.item.id]))
    }

    @MainActor
    func testInFlightVaultGraphLoadRespectsSheetCancellationAndDirectBridgeLock() async throws {
        let cancelGate = GraphLoadTestGate()
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        _ = try bridge.setupVault(passphrase: "correct horse battery staple")
        let store = TypicaWorkspaceStore(
            bridge: bridge,
            localGraphExecutor: { folderId, includeVault in
                let snapshot = try await bridge.queryGraphAsync(folderId: folderId, includeVault: includeVault)
                if includeVault {
                    await cancelGate.signalArrivalAndWaitForRelease()
                }
                return snapshot
            }
        )
        try store.bootstrapColdStart()

        let workFolder = try store.createFolder(name: "Work", isVault: false)
        let vaultFolder = try store.createFolder(name: "Vault", isVault: true)
        let publicNote = try store.createItem(
            title: "Public Node",
            content: "Public body",
            folderId: workFolder.id,
            encrypt: false
        )
        let vaultNote = try store.createItem(
            title: "Private Node",
            content: "Private body",
            folderId: vaultFolder.id,
            encrypt: true
        )

        await store.loadGraph(folderId: nil, includeVault: false, preferRemote: false)
        XCTAssertEqual(Set(store.graphSnapshot.nodes.map(\.id)), Set([publicNote.item.id]))

        let cancelledTask = Task { @MainActor in
            await store.loadGraph(folderId: nil, includeVault: true, preferRemote: false)
        }
        await cancelGate.waitForArrival()
        store.cancelGraphLoad()
        XCTAssertFalse(store.isLoadingGraph)

        await cancelGate.release()
        await cancelledTask.value

        XCTAssertFalse(store.isLoadingGraph)
        XCTAssertFalse(store.graphIncludesVault)
        XCTAssertFalse(store.graphSnapshot.nodes.contains(where: { $0.id == vaultNote.item.id || $0.fromVault }))

        let bridgeLockGate = GraphLoadTestGate()
        let storeForBridgeLock = TypicaWorkspaceStore(
            bridge: bridge,
            localGraphExecutor: { folderId, includeVault in
                let snapshot = try await bridge.queryGraphAsync(folderId: folderId, includeVault: includeVault)
                if includeVault {
                    await bridgeLockGate.signalArrivalAndWaitForRelease()
                }
                return snapshot
            }
        )
        try storeForBridgeLock.bootstrapColdStart()
        await storeForBridgeLock.loadGraph(folderId: nil, includeVault: false, preferRemote: false)

        let bridgeLockTask = Task { @MainActor in
            await storeForBridgeLock.loadGraph(folderId: nil, includeVault: true, preferRemote: false)
        }
        await bridgeLockGate.waitForArrival()
        bridge.lockVault()
        await bridgeLockGate.release()
        await bridgeLockTask.value

        XCTAssertFalse(storeForBridgeLock.vaultUnlocked)
        XCTAssertFalse(storeForBridgeLock.isLoadingGraph)
        XCTAssertFalse(storeForBridgeLock.graphIncludesVault)
        XCTAssertFalse(storeForBridgeLock.graphSnapshot.nodes.contains(where: { $0.id == vaultNote.item.id || $0.fromVault }))
        XCTAssertEqual(Set(storeForBridgeLock.graphSnapshot.nodes.map(\.id)), Set([publicNote.item.id]))
    }

    @MainActor
    func testReopeningInspectorDuringActiveAiReindexDoesNotStickIsReindexingAi() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_m13_ai_race")
        defer { server.stop() }

        let reindexGate = GraphLoadTestGate()
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(
            bridge: bridge,
            aiReindexExecutor: { itemId in
                await reindexGate.signalArrivalAndWaitForRelease()
                return try await bridge.triggerAiReindexAsync(itemId: itemId)
            }
        )
        try store.bootstrapColdStart()

        let publicNote = try store.createItem(
            title: "Concurrent AI Note",
            content: "Reindex race regression target.",
            encrypt: false
        )
        store.selectItem(publicNote.item.id)
        server.setAiStatus(itemId: publicNote.item.id, status: "indexed", aiEnabled: true, revision: 1)
        try store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_m13_ai_race",
                deviceId: "apple-ai-race-test"
            )
        )

        await store.refreshAiIndexStatus(for: publicNote.item.id)
        XCTAssertEqual(store.aiIndexStatus?.status, .indexed)
        XCTAssertFalse(store.isLoadingAiStatus)
        XCTAssertFalse(store.isReindexingAi)

        let reindexTask = Task { @MainActor in
            await store.triggerAiReindex(for: publicNote.item.id)
        }
        await reindexGate.waitForArrival()
        XCTAssertTrue(store.isReindexingAi)

        await store.refreshAiIndexStatus(for: publicNote.item.id)
        XCTAssertFalse(store.isLoadingAiStatus)
        XCTAssertTrue(store.isReindexingAi)

        await reindexGate.release()
        let reindexResult = await reindexTask.value
        XCTAssertEqual(reindexResult?.queued, true)
        XCTAssertEqual(reindexResult?.status, .pending)
        XCTAssertFalse(store.isReindexingAi)
        XCTAssertFalse(store.isLoadingAiStatus)
        XCTAssertEqual(store.aiIndexStatus?.status, .pending)
        XCTAssertEqual(store.aiStatusMessage, "Reindex queued.")
        XCTAssertNil(store.aiStatusError)

        let statusGate = GraphLoadTestGate()
        let storeStatusSuperseded = TypicaWorkspaceStore(
            bridge: bridge,
            aiStatusExecutor: { itemId in
                await statusGate.signalArrivalAndWaitForRelease()
                return try await bridge.getAiIndexStatusAsync(itemId: itemId)
            }
        )
        try storeStatusSuperseded.bootstrapColdStart()
        storeStatusSuperseded.selectItem(publicNote.item.id)
        try storeStatusSuperseded.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_m13_ai_race",
                deviceId: "apple-ai-race-test-2"
            )
        )

        let statusTask = Task { @MainActor in
            await storeStatusSuperseded.refreshAiIndexStatus(for: publicNote.item.id)
        }
        await statusGate.waitForArrival()
        XCTAssertTrue(storeStatusSuperseded.isLoadingAiStatus)

        server.setAiStatus(itemId: publicNote.item.id, status: "indexed", aiEnabled: true, revision: 2)
        let secondReindex = await storeStatusSuperseded.triggerAiReindex(for: publicNote.item.id)
        XCTAssertEqual(secondReindex?.status, .pending)
        XCTAssertFalse(storeStatusSuperseded.isReindexingAi)
        XCTAssertFalse(storeStatusSuperseded.isLoadingAiStatus)

        await statusGate.release()
        await statusTask.value
        XCTAssertFalse(storeStatusSuperseded.isLoadingAiStatus)
        XCTAssertFalse(storeStatusSuperseded.isReindexingAi)
        XCTAssertEqual(storeStatusSuperseded.aiIndexStatus?.status, .pending)
    }

    @MainActor
    func testOverlappingStatusRefreshStartedDuringReindexAndFinishingAfterReindexIsIgnored() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_m13_ai_overlap")
        defer { server.stop() }

        let reindexGate = GraphLoadTestGate()
        let statusGate = GraphLoadTestGate()
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(
            bridge: bridge,
            aiStatusExecutor: { itemId in
                let staleStatus = try await bridge.getAiIndexStatusAsync(itemId: itemId)
                await statusGate.signalArrivalAndWaitForRelease()
                return staleStatus
            },
            aiReindexExecutor: { itemId in
                await reindexGate.signalArrivalAndWaitForRelease()
                return try await bridge.triggerAiReindexAsync(itemId: itemId)
            }
        )
        try store.bootstrapColdStart()

        let publicNote = try store.createItem(
            title: "Overlapping Status Note",
            content: "Reindex completion invalidates overlapping status refresh.",
            encrypt: false
        )
        store.selectItem(publicNote.item.id)
        server.setAiStatus(itemId: publicNote.item.id, status: "indexed", aiEnabled: true, revision: 1)
        try store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_m13_ai_overlap",
                deviceId: "apple-ai-overlap-test"
            )
        )

        let reindexTask = Task { @MainActor in
            await store.triggerAiReindex(for: publicNote.item.id)
        }
        await reindexGate.waitForArrival()
        XCTAssertTrue(store.isReindexingAi)

        let overlapStatusTask = Task { @MainActor in
            await store.refreshAiIndexStatus(for: publicNote.item.id)
        }
        await statusGate.waitForArrival()
        XCTAssertTrue(store.isLoadingAiStatus)
        XCTAssertTrue(store.isReindexingAi)

        await reindexGate.release()
        let reindexResult = await reindexTask.value
        XCTAssertEqual(reindexResult?.queued, true)
        XCTAssertEqual(reindexResult?.status, .pending)
        XCTAssertEqual(store.aiIndexStatus?.status, .pending)
        XCTAssertEqual(store.aiStatusMessage, "Reindex queued.")
        XCTAssertFalse(store.isReindexingAi)
        XCTAssertFalse(store.isLoadingAiStatus)

        await statusGate.release()
        await overlapStatusTask.value
        XCTAssertEqual(store.aiIndexStatus?.status, .pending)
        XCTAssertEqual(store.aiStatusMessage, "Reindex queued.")
        XCTAssertNil(store.aiStatusError)
        XCTAssertFalse(store.isLoadingAiStatus)
        XCTAssertFalse(store.isReindexingAi)
    }

    @MainActor
    func testKnowledgeGraphUnpulledRemoteNodeResolvesOrShowsInlineErrorWithoutClearingDetailPane() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_m13_remote_node")
        defer { server.stop() }

        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let workFolder = try store.createFolder(name: "Work", isVault: false)
        let localNote = try store.createItem(
            title: "Existing Local Note",
            content: "Must remain visible in detail pane.",
            folderId: workFolder.id,
            encrypt: false
        )
        store.selectItem(localNote.item.id)
        XCTAssertEqual(store.selectedItemId, localNote.item.id)
        XCTAssertEqual(store.selectedItemDetail?.item.id, localNote.item.id)

        var selectedIds: [String] = []
        let graphView = KnowledgeGraphView(store: store) { selectedId in
            selectedIds.append(selectedId)
            store.selectItem(selectedId)
        }

        let unconfiguredOpen = await graphView.resolveAndOpenNode("remote-only-unpulled")
        XCTAssertFalse(unconfiguredOpen)
        XCTAssertTrue(selectedIds.isEmpty)
        XCTAssertEqual(store.selectedItemId, localNote.item.id)
        XCTAssertEqual(store.selectedItemDetail?.item.id, localNote.item.id)
        XCTAssertNotNil(store.graphError)

        server.setRemoteGraph(
            nodes: [
                [
                    "id": localNote.item.id,
                    "title": "Existing Local Note",
                    "kind": "markdown",
                    "folder_id": workFolder.id,
                    "pinned": false,
                    "updated_at": 100,
                ],
                [
                    "id": "remote-only-missing",
                    "title": "Missing Remote Node",
                    "kind": "markdown",
                    "folder_id": workFolder.id,
                    "pinned": false,
                    "updated_at": 101,
                ],
                [
                    "id": "remote-only-pulled",
                    "title": "Pulled Remote Node",
                    "kind": "markdown",
                    "folder_id": workFolder.id,
                    "pinned": false,
                    "updated_at": 102,
                ],
            ],
            edges: [
                [
                    "source": "remote-only-pulled",
                    "target": localNote.item.id,
                    "link_type": "reference",
                    "context_snippet": "ref",
                ]
            ]
        )
        try store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_m13_remote_node",
                deviceId: "apple-graph-open-test"
            )
        )

        await store.loadGraph(folderId: nil, includeVault: false, preferRemote: true)
        XCTAssertNil(store.graphError)

        let missingOpen = await graphView.resolveAndOpenNode("remote-only-missing")
        XCTAssertFalse(missingOpen)
        XCTAssertTrue(selectedIds.isEmpty)
        XCTAssertEqual(store.selectedItemId, localNote.item.id)
        XCTAssertEqual(store.selectedItemDetail?.item.id, localNote.item.id)
        XCTAssertNotNil(store.graphError)
        XCTAssertNil(store.resolvingGraphItemId)

        _ = server.seedItem(
            id: "remote-only-pulled",
            title: "Pulled Remote Node",
            contentInline: "Synced down from remote server."
        )

        let pulledOpen = await graphView.resolveAndOpenNode("remote-only-pulled")
        XCTAssertTrue(pulledOpen)
        XCTAssertEqual(selectedIds, ["remote-only-pulled"])
        XCTAssertEqual(store.selectedItemId, "remote-only-pulled")
        XCTAssertEqual(store.selectedItemDetail?.item.id, "remote-only-pulled")
        XCTAssertEqual(store.selectedItemDetail?.item.contentInline, "Synced down from remote server.")
        XCTAssertNil(store.graphError)
        XCTAssertNil(store.resolvingGraphItemId)
    }

    @MainActor
    func testStoreGlobalAiToggleRemoteConfigConflictAndOfflineCachedFallback() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_m15_config")
        var serverStopped = false
        defer {
            if !serverStopped {
                server.stop()
            }
        }

        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        _ = try bridge.setupVault(passphrase: "correct horse battery staple")
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let vaultFolder = try store.createFolder(name: "Private", isVault: true)
        let publicNote = try store.createItem(
            title: "Policy Public Note",
            content: "Indexable content.",
            encrypt: false
        )
        let vaultNote = try store.createItem(
            title: "Policy Vault Note",
            content: "Secret content.",
            folderId: vaultFolder.id,
            encrypt: true
        )

        let offlineDefault = await store.getAiGlobalEnabled()
        XCTAssertTrue(offlineDefault.enabled)
        XCTAssertFalse(offlineDefault.configured)
        XCTAssertTrue(store.aiGlobalPolicyIsCachedFallback)
        XCTAssertNil(store.aiGlobalPolicyError)

        let localUpdated = await store.setAiGlobalEnabled(false)
        XCTAssertEqual(localUpdated?.enabled, false)
        XCTAssertFalse(store.aiGlobalPolicy.enabled)
        XCTAssertTrue(store.aiGlobalPolicyIsCachedFallback)
        XCTAssertGreaterThanOrEqual(store.syncStatus.outboxPending, 1)

        server.setConfig(key: TypicaWorkspaceBridge.aiGlobalEnabledConfigKey, value: true, revision: 1)
        server.setConfig(key: "theme.active", value: "dark", revision: 1)
        try store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_m15_config",
                deviceId: "apple-m15-test"
            )
        )

        let remotePolicy = await store.getAiGlobalEnabled()
        XCTAssertTrue(remotePolicy.enabled)
        XCTAssertTrue(remotePolicy.configured)
        XCTAssertEqual(remotePolicy.revision, 1)
        XCTAssertFalse(store.aiGlobalPolicyIsCachedFallback)
        XCTAssertNil(store.aiGlobalPolicyError)
        XCTAssertNil(store.aiGlobalPolicyConflict)

        let toggledOff = await store.setAiGlobalEnabled(false)
        XCTAssertEqual(toggledOff?.enabled, false)
        XCTAssertEqual(toggledOff?.revision, 2)
        XCTAssertFalse(store.aiGlobalPolicy.enabled)
        XCTAssertEqual(store.aiGlobalPolicy.revision, 2)
        XCTAssertNil(store.aiGlobalPolicyConflict)

        server.setConfig(key: TypicaWorkspaceBridge.aiGlobalEnabledConfigKey, value: true, revision: 3)
        let conflictResult = await store.setAiGlobalEnabled(false, baseRevision: 2)
        XCTAssertNil(conflictResult)
        XCTAssertNotNil(store.aiGlobalPolicyConflict)
        XCTAssertNotNil(store.aiGlobalPolicyError)
        XCTAssertEqual(store.aiGlobalPolicy.revision, 2)

        let reloadedPolicy = await store.getAiGlobalEnabled()
        XCTAssertTrue(reloadedPolicy.enabled)
        XCTAssertEqual(reloadedPolicy.revision, 3)
        XCTAssertNil(store.aiGlobalPolicyConflict)
        XCTAssertNil(store.aiGlobalPolicyError)

        let toggledOffAfterReload = await store.setAiGlobalEnabled(false)
        XCTAssertEqual(toggledOffAfterReload?.enabled, false)
        XCTAssertEqual(toggledOffAfterReload?.revision, 4)

        let fetchedTheme = await store.getRemoteConfig(key: "theme.active")
        XCTAssertEqual(fetchedTheme?.valueJson, "\"dark\"")
        XCTAssertEqual(fetchedTheme?.revision, 1)
        XCTAssertFalse(store.inspectedConfigIsCachedFallback)

        let themeConflict = await store.putRemoteConfig(
            key: "theme.active",
            valueJson: "\"light\"",
            baseRevision: 99
        )
        XCTAssertNil(themeConflict)
        XCTAssertNotNil(store.configConflict)
        XCTAssertNotNil(store.configError)

        let savedTheme = await store.putRemoteConfig(
            key: "theme.active",
            valueJson: "\"light\"",
            baseRevision: 1
        )
        XCTAssertEqual(savedTheme?.revision, 2)
        XCTAssertEqual(savedTheme?.valueJson, "\"light\"")
        XCTAssertNil(store.configConflict)
        XCTAssertNil(store.configError)

        let layout = WorkspaceLayoutState(initialWidth: 1200)
        layout.bind(to: store)
        layout.isInspectorPresented = true
        store.selectItem(publicNote.item.id)
        let viewWithDisabledGlobalAi = TypicaWorkspaceView(store: store, layout: layout)
        XCTAssertNotNil(viewWithDisabledGlobalAi.body)

        store.selectItem(vaultNote.item.id)
        XCTAssertTrue(store.isItemVaultIsolated(vaultNote.item))
        let vaultReindexBlocked = await store.triggerAiReindex(for: vaultNote.item.id)
        XCTAssertNil(vaultReindexBlocked)
        XCTAssertNotNil(store.aiStatusError)
        let viewWithVaultNote = TypicaWorkspaceView(store: store, layout: layout)
        XCTAssertNotNil(viewWithVaultNote.body)

        server.stop()
        serverStopped = true

        let cachedFallbackPolicy = await store.getAiGlobalEnabled()
        XCTAssertFalse(cachedFallbackPolicy.enabled)
        XCTAssertTrue(cachedFallbackPolicy.configured)
        XCTAssertEqual(cachedFallbackPolicy.revision, 4)
        XCTAssertTrue(store.aiGlobalPolicyIsCachedFallback)
        XCTAssertNotNil(store.aiGlobalPolicyMessage)
        XCTAssertNil(store.aiGlobalPolicyError)

        let cachedFallbackConfig = await store.getRemoteConfig(key: "theme.active")
        XCTAssertEqual(cachedFallbackConfig?.valueJson, "\"light\"")
        XCTAssertEqual(cachedFallbackConfig?.revision, 2)
        XCTAssertTrue(store.inspectedConfigIsCachedFallback)
        XCTAssertNotNil(store.configStatusMessage)
        XCTAssertNil(store.configError)
    }

    @MainActor
    func testStoreConfigAndAiPolicyAppLockIsolationAndEndpointSwitchGuards() async throws {
        let serverA = try MockSyncHttpAndWsServer(expectedToken: "pat_m15_a")
        defer { serverA.stop() }
        let serverB = try MockSyncHttpAndWsServer(expectedToken: "pat_m15_b")
        defer { serverB.stop() }

        serverA.setConfig(key: TypicaWorkspaceBridge.aiGlobalEnabledConfigKey, value: false, revision: 5)
        serverA.setConfig(key: "theme.active", value: "dark", revision: 2)
        serverB.setConfig(key: TypicaWorkspaceBridge.aiGlobalEnabledConfigKey, value: true, revision: 1)

        let gateA = GraphLoadTestGate()
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(
            bridge: bridge,
            aiGlobalPolicyFetchExecutor: {
                if serverA.requestCount(method: "GET", path: "/v1/config/ai.global_enabled") == 0 {
                    await gateA.signalArrivalAndWaitForRelease()
                }
                return try await bridge.getAiGlobalEnabledAsync()
            }
        )
        try store.bootstrapColdStart()
        try store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: serverA.baseURL,
                bearerToken: "pat_m15_a",
                deviceId: "apple-m15-guard"
            )
        )

        let inFlightA = Task { @MainActor in
            await store.getAiGlobalEnabled()
        }
        await gateA.waitForArrival()
        XCTAssertTrue(store.isLoadingAiGlobalPolicy)

        try store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: serverB.baseURL,
                bearerToken: "pat_m15_b",
                deviceId: "apple-m15-guard"
            )
        )
        XCTAssertFalse(store.isLoadingAiGlobalPolicy)
        XCTAssertTrue(store.aiGlobalPolicy.enabled)
        XCTAssertNil(store.aiGlobalPolicy.revision)
        XCTAssertNil(store.inspectedConfigEntry)

        await gateA.release()
        _ = await inFlightA.value
        XCTAssertTrue(store.aiGlobalPolicy.enabled)
        XCTAssertNil(store.aiGlobalPolicy.revision)

        let policyB = await store.getAiGlobalEnabled()
        XCTAssertTrue(policyB.enabled)
        XCTAssertEqual(policyB.revision, 1)

        try store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: serverA.baseURL,
                bearerToken: "pat_m15_a",
                deviceId: "apple-m15-guard"
            )
        )
        _ = await store.getAiGlobalEnabled()
        _ = await store.getRemoteConfig(key: "theme.active")
        XCTAssertFalse(store.aiGlobalPolicy.enabled)
        XCTAssertEqual(store.inspectedConfigEntry?.key, "theme.active")
        XCTAssertFalse(store.cachedConfigs.isEmpty)

        try store.setLocalPin("246810")
        try store.lockApp()
        XCTAssertTrue(store.isAppLocked)
        XCTAssertTrue(store.cachedConfigs.isEmpty)
        XCTAssertNil(store.inspectedConfigEntry)
        XCTAssertTrue(store.aiGlobalPolicy.enabled)
        XCTAssertFalse(store.aiGlobalPolicy.configured)
        XCTAssertNil(store.aiGlobalPolicy.revision)

        XCTAssertThrowsError(try store.getCachedConfig(key: "theme.active"))
        XCTAssertThrowsError(try store.listCachedConfigs())
        XCTAssertThrowsError(try store.getCachedAiGlobalEnabled())
        XCTAssertThrowsError(try store.setLocalAiGlobalEnabled(true))
        let lockedRemoteFetch = await store.getRemoteConfig(key: "theme.active")
        XCTAssertNil(lockedRemoteFetch)
        let lockedAiToggle = await store.setAiGlobalEnabled(true)
        XCTAssertNil(lockedAiToggle)

        let reopenedBridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let reopenedStore = TypicaWorkspaceStore(bridge: reopenedBridge)
        try reopenedStore.bootstrapColdStart()
        XCTAssertTrue(reopenedStore.isAppLocked)
        XCTAssertTrue(reopenedStore.cachedConfigs.isEmpty)
        XCTAssertTrue(reopenedStore.aiGlobalPolicy.enabled)
        XCTAssertFalse(reopenedStore.aiGlobalPolicy.configured)
        XCTAssertNil(reopenedStore.aiGlobalPolicy.revision)

        XCTAssertTrue(try reopenedStore.unlockAppWithPin("246810"))
        XCTAssertFalse(reopenedStore.isAppLocked)
        XCTAssertFalse(reopenedStore.aiGlobalPolicy.enabled)
        XCTAssertEqual(reopenedStore.aiGlobalPolicy.revision, 5)
        XCTAssertTrue(reopenedStore.cachedConfigs.contains(where: { $0.key == "theme.active" }))
    }

    @MainActor
    func testAiGlobalPolicyReadAndWriteOverlapDoesNotStrandBusyStateOrClobberWrite() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_m15_overlap")
        defer { server.stop() }
        server.setConfig(key: TypicaWorkspaceBridge.aiGlobalEnabledConfigKey, value: true, revision: 1)

        let writeGate = GraphLoadTestGate()
        let readGate = GraphLoadTestGate()
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(
            bridge: bridge,
            aiGlobalPolicyFetchExecutor: {
                await readGate.signalArrivalAndWaitForRelease()
                return WorkspaceAiGlobalPolicy(enabled: true, configured: true, revision: 1)
            },
            aiGlobalPolicyUpdateExecutor: { enabled, baseRevision in
                await writeGate.signalArrivalAndWaitForRelease()
                return try await bridge.setAiGlobalEnabledAsync(enabled, baseRevision: baseRevision)
            }
        )
        try store.bootstrapColdStart()
        try store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_m15_overlap",
                deviceId: "apple-m15-overlap"
            )
        )

        let writeTask = Task { @MainActor in
            await store.setAiGlobalEnabled(false, baseRevision: 1)
        }
        await writeGate.waitForArrival()
        XCTAssertTrue(store.isUpdatingAiGlobalPolicy)

        let overlappingReadTask = Task { @MainActor in
            await store.getAiGlobalEnabled()
        }
        await readGate.waitForArrival()
        XCTAssertTrue(store.isUpdatingAiGlobalPolicy)
        XCTAssertTrue(store.isLoadingAiGlobalPolicy)

        await writeGate.release()
        let updated = await writeTask.value
        XCTAssertEqual(updated?.enabled, false)
        XCTAssertEqual(updated?.revision, 2)
        XCTAssertFalse(store.isUpdatingAiGlobalPolicy)
        XCTAssertTrue(store.isLoadingAiGlobalPolicy)
        XCTAssertFalse(store.aiGlobalPolicy.enabled)
        XCTAssertEqual(store.aiGlobalPolicy.revision, 2)

        await readGate.release()
        _ = await overlappingReadTask.value
        XCTAssertFalse(store.isUpdatingAiGlobalPolicy)
        XCTAssertFalse(store.isLoadingAiGlobalPolicy)
        XCTAssertFalse(store.aiGlobalPolicy.enabled)
        XCTAssertEqual(store.aiGlobalPolicy.revision, 2)

        let bridge2 = try TypicaWorkspaceBridge(
            databaseURL: tempRoot.appendingPathComponent("workspace2.db"),
            blobsDirectoryURL: tempRoot.appendingPathComponent("blobs2", isDirectory: true)
        )
        let earlyReadGate = GraphLoadTestGate()
        let secondWriteGate = GraphLoadTestGate()
        let store2 = TypicaWorkspaceStore(
            bridge: bridge2,
            aiGlobalPolicyFetchExecutor: {
                await earlyReadGate.signalArrivalAndWaitForRelease()
                return WorkspaceAiGlobalPolicy(enabled: true, configured: true, revision: 1)
            },
            aiGlobalPolicyUpdateExecutor: { enabled, baseRevision in
                await secondWriteGate.signalArrivalAndWaitForRelease()
                return try await bridge2.setAiGlobalEnabledAsync(enabled, baseRevision: baseRevision)
            }
        )
        try store2.bootstrapColdStart()
        try store2.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_m15_overlap",
                deviceId: "apple-m15-overlap-2"
            )
        )

        server.setConfig(key: TypicaWorkspaceBridge.aiGlobalEnabledConfigKey, value: true, revision: 1)
        let earlyReadTask = Task { @MainActor in
            await store2.getAiGlobalEnabled()
        }
        await earlyReadGate.waitForArrival()
        XCTAssertTrue(store2.isLoadingAiGlobalPolicy)

        let supersedingWriteTask = Task { @MainActor in
            await store2.setAiGlobalEnabled(false, baseRevision: 1)
        }
        await secondWriteGate.waitForArrival()
        XCTAssertTrue(store2.isUpdatingAiGlobalPolicy)

        await earlyReadGate.release()
        _ = await earlyReadTask.value
        XCTAssertFalse(store2.isLoadingAiGlobalPolicy)
        XCTAssertTrue(store2.isUpdatingAiGlobalPolicy)

        await secondWriteGate.release()
        let updated2 = await supersedingWriteTask.value
        XCTAssertEqual(updated2?.enabled, false)
        XCTAssertEqual(updated2?.revision, 2)
        XCTAssertFalse(store2.isUpdatingAiGlobalPolicy)
        XCTAssertFalse(store2.aiGlobalPolicy.enabled)
        XCTAssertEqual(store2.aiGlobalPolicy.revision, 2)

        let bridge3 = try TypicaWorkspaceBridge(
            databaseURL: tempRoot.appendingPathComponent("workspace3.db"),
            blobsDirectoryURL: tempRoot.appendingPathComponent("blobs3", isDirectory: true)
        )
        let writeFirstGate = GraphLoadTestGate()
        let readFinishesFirstGate = GraphLoadTestGate()
        let store3 = TypicaWorkspaceStore(
            bridge: bridge3,
            aiGlobalPolicyFetchExecutor: {
                await readFinishesFirstGate.signalArrivalAndWaitForRelease()
                return WorkspaceAiGlobalPolicy(enabled: true, configured: true, revision: 1)
            },
            aiGlobalPolicyUpdateExecutor: { enabled, baseRevision in
                await writeFirstGate.signalArrivalAndWaitForRelease()
                return try await bridge3.setAiGlobalEnabledAsync(enabled, baseRevision: baseRevision)
            }
        )
        try store3.bootstrapColdStart()
        try store3.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_m15_overlap",
                deviceId: "apple-m15-overlap-3"
            )
        )

        server.setConfig(key: TypicaWorkspaceBridge.aiGlobalEnabledConfigKey, value: true, revision: 1)
        let writeTask3 = Task { @MainActor in
            await store3.setAiGlobalEnabled(false, baseRevision: 1)
        }
        await writeFirstGate.waitForArrival()
        XCTAssertTrue(store3.isUpdatingAiGlobalPolicy)

        let readTask3 = Task { @MainActor in
            await store3.getAiGlobalEnabled()
        }
        await readFinishesFirstGate.waitForArrival()
        XCTAssertTrue(store3.isLoadingAiGlobalPolicy)

        await readFinishesFirstGate.release()
        _ = await readTask3.value
        XCTAssertFalse(store3.isLoadingAiGlobalPolicy)
        XCTAssertTrue(store3.isUpdatingAiGlobalPolicy)

        await writeFirstGate.release()
        let updated3 = await writeTask3.value
        XCTAssertEqual(updated3?.enabled, false)
        XCTAssertEqual(updated3?.revision, 2)
        XCTAssertFalse(store3.isUpdatingAiGlobalPolicy)
        XCTAssertFalse(store3.aiGlobalPolicy.enabled)
        XCTAssertEqual(store3.aiGlobalPolicy.revision, 2)
    }

    @MainActor
    func testRemoteConfigBaseRevisionValidationBlocksMalformedInput() {
        XCTAssertEqual(TypicaWorkspaceView.validateConfigBaseRevisionInput(""), .empty)
        XCTAssertEqual(TypicaWorkspaceView.validateConfigBaseRevisionInput("   \n "), .empty)
        XCTAssertNil(TypicaWorkspaceView.validateConfigBaseRevisionInput("").baseRevision)
        XCTAssertTrue(TypicaWorkspaceView.validateConfigBaseRevisionInput("").isValid)
        XCTAssertNil(TypicaWorkspaceView.validateConfigBaseRevisionInput("").errorMessage)

        XCTAssertEqual(TypicaWorkspaceView.validateConfigBaseRevisionInput("1"), .valid(1))
        XCTAssertEqual(TypicaWorkspaceView.validateConfigBaseRevisionInput(" 42 "), .valid(42))
        XCTAssertEqual(
            TypicaWorkspaceView.validateConfigBaseRevisionInput("\(UInt64.max)"),
            .valid(UInt64.max)
        )

        let malformedInputs = [
            "3x",
            "0",
            "-1",
            "+1",
            "1_000",
            "99999999999999999999999999",
            "١٢"
        ]
        for malformed in malformedInputs {
            let result = TypicaWorkspaceView.validateConfigBaseRevisionInput(malformed)
            XCTAssertFalse(result.isValid, "Expected malformed revision '\(malformed)' to be invalid")
            XCTAssertNotNil(result.errorMessage, "Expected inline error for '\(malformed)'")
            XCTAssertNil(result.baseRevision)
            XCTAssertFalse(
                TypicaWorkspaceView.canSaveRemoteConfig(
                    isAppLocked: false,
                    isSyncConfigured: true,
                    isLoadingConfig: false,
                    isSavingConfig: false,
                    keyInput: "theme.active",
                    baseRevisionInput: malformed
                )
            )
        }

        XCTAssertTrue(
            TypicaWorkspaceView.canSaveRemoteConfig(
                isAppLocked: false,
                isSyncConfigured: true,
                isLoadingConfig: false,
                isSavingConfig: false,
                keyInput: "theme.active",
                baseRevisionInput: ""
            )
        )
        XCTAssertTrue(
            TypicaWorkspaceView.canSaveRemoteConfig(
                isAppLocked: false,
                isSyncConfigured: true,
                isLoadingConfig: false,
                isSavingConfig: false,
                keyInput: "theme.active",
                baseRevisionInput: "3"
            )
        )
    }

    @MainActor
    func testRemoteConfigReadAndWriteOverlapDoesNotStrandBusyStateOrClobberWrite() async throws {
        let server = try MockSyncHttpAndWsServer(expectedToken: "pat_m15_config_overlap")
        defer { server.stop() }
        server.setConfig(key: "theme.active", value: "dark", revision: 1)

        let writeGate = GraphLoadTestGate()
        let readGate = GraphLoadTestGate()
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(
            bridge: bridge,
            remoteConfigFetchExecutor: { key in
                await readGate.signalArrivalAndWaitForRelease()
                return WorkspaceConfigEntry(
                    key: key,
                    valueJson: "\"dark\"",
                    revision: 1,
                    updatedAt: 100
                )
            },
            remoteConfigPutExecutor: { key, valueJson, baseRevision in
                await writeGate.signalArrivalAndWaitForRelease()
                return try await bridge.putRemoteConfigAsync(
                    key: key,
                    valueJson: valueJson,
                    baseRevision: baseRevision
                )
            }
        )
        try store.bootstrapColdStart()
        try store.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_m15_config_overlap",
                deviceId: "apple-config-overlap-1"
            )
        )

        let writeTask = Task { @MainActor in
            await store.putRemoteConfig(key: "theme.active", valueJson: "\"light\"", baseRevision: 1)
        }
        await writeGate.waitForArrival()
        XCTAssertTrue(store.isSavingConfig)

        let overlappingReadTask = Task { @MainActor in
            await store.getRemoteConfig(key: "theme.active")
        }
        await readGate.waitForArrival()
        XCTAssertTrue(store.isSavingConfig)
        XCTAssertTrue(store.isLoadingConfig)

        await writeGate.release()
        let saved = await writeTask.value
        XCTAssertEqual(saved?.valueJson, "\"light\"")
        XCTAssertEqual(saved?.revision, 2)
        XCTAssertFalse(store.isSavingConfig)
        XCTAssertTrue(store.isLoadingConfig)
        XCTAssertEqual(store.inspectedConfigEntry?.valueJson, "\"light\"")
        XCTAssertEqual(store.inspectedConfigEntry?.revision, 2)

        await readGate.release()
        _ = await overlappingReadTask.value
        XCTAssertFalse(store.isSavingConfig)
        XCTAssertFalse(store.isLoadingConfig)
        XCTAssertEqual(store.inspectedConfigEntry?.valueJson, "\"light\"")
        XCTAssertEqual(store.inspectedConfigEntry?.revision, 2)

        let bridge2 = try TypicaWorkspaceBridge(
            databaseURL: tempRoot.appendingPathComponent("workspace2.db"),
            blobsDirectoryURL: tempRoot.appendingPathComponent("blobs2", isDirectory: true)
        )
        let writeFirstGate2 = GraphLoadTestGate()
        let readFinishesFirstGate2 = GraphLoadTestGate()
        let store2 = TypicaWorkspaceStore(
            bridge: bridge2,
            remoteConfigFetchExecutor: { key in
                await readFinishesFirstGate2.signalArrivalAndWaitForRelease()
                return WorkspaceConfigEntry(
                    key: key,
                    valueJson: "\"dark\"",
                    revision: 1,
                    updatedAt: 100
                )
            },
            remoteConfigPutExecutor: { key, valueJson, baseRevision in
                await writeFirstGate2.signalArrivalAndWaitForRelease()
                return try await bridge2.putRemoteConfigAsync(
                    key: key,
                    valueJson: valueJson,
                    baseRevision: baseRevision
                )
            }
        )
        try store2.bootstrapColdStart()
        try store2.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_m15_config_overlap",
                deviceId: "apple-config-overlap-2"
            )
        )

        server.setConfig(key: "theme.active", value: "dark", revision: 1)
        let writeTask2 = Task { @MainActor in
            await store2.putRemoteConfig(key: "theme.active", valueJson: "\"light\"", baseRevision: 1)
        }
        await writeFirstGate2.waitForArrival()
        XCTAssertTrue(store2.isSavingConfig)

        let readTask2 = Task { @MainActor in
            await store2.getRemoteConfig(key: "theme.active")
        }
        await readFinishesFirstGate2.waitForArrival()
        XCTAssertTrue(store2.isSavingConfig)
        XCTAssertTrue(store2.isLoadingConfig)

        await readFinishesFirstGate2.release()
        _ = await readTask2.value
        XCTAssertFalse(store2.isLoadingConfig)
        XCTAssertTrue(store2.isSavingConfig)

        await writeFirstGate2.release()
        let saved2 = await writeTask2.value
        XCTAssertEqual(saved2?.valueJson, "\"light\"")
        XCTAssertEqual(saved2?.revision, 2)
        XCTAssertFalse(store2.isSavingConfig)
        XCTAssertFalse(store2.isLoadingConfig)
        XCTAssertEqual(store2.inspectedConfigEntry?.valueJson, "\"light\"")
        XCTAssertEqual(store2.inspectedConfigEntry?.revision, 2)

        let bridge3 = try TypicaWorkspaceBridge(
            databaseURL: tempRoot.appendingPathComponent("workspace3.db"),
            blobsDirectoryURL: tempRoot.appendingPathComponent("blobs3", isDirectory: true)
        )
        let earlyReadGate3 = GraphLoadTestGate()
        let secondWriteGate3 = GraphLoadTestGate()
        let store3 = TypicaWorkspaceStore(
            bridge: bridge3,
            remoteConfigFetchExecutor: { key in
                await earlyReadGate3.signalArrivalAndWaitForRelease()
                return WorkspaceConfigEntry(
                    key: key,
                    valueJson: "\"dark\"",
                    revision: 1,
                    updatedAt: 100
                )
            },
            remoteConfigPutExecutor: { key, valueJson, baseRevision in
                await secondWriteGate3.signalArrivalAndWaitForRelease()
                return try await bridge3.putRemoteConfigAsync(
                    key: key,
                    valueJson: valueJson,
                    baseRevision: baseRevision
                )
            }
        )
        try store3.bootstrapColdStart()
        try store3.configureSync(
            WorkspaceSyncConfig(
                baseUrl: server.baseURL,
                bearerToken: "pat_m15_config_overlap",
                deviceId: "apple-config-overlap-3"
            )
        )

        server.setConfig(key: "theme.active", value: "dark", revision: 1)
        let earlyReadTask3 = Task { @MainActor in
            await store3.getRemoteConfig(key: "theme.active")
        }
        await earlyReadGate3.waitForArrival()
        XCTAssertTrue(store3.isLoadingConfig)

        let supersedingWriteTask3 = Task { @MainActor in
            await store3.putRemoteConfig(key: "theme.active", valueJson: "\"light\"", baseRevision: 1)
        }
        await secondWriteGate3.waitForArrival()
        XCTAssertTrue(store3.isSavingConfig)

        await earlyReadGate3.release()
        _ = await earlyReadTask3.value
        XCTAssertFalse(store3.isLoadingConfig)
        XCTAssertTrue(store3.isSavingConfig)

        await secondWriteGate3.release()
        let saved3 = await supersedingWriteTask3.value
        XCTAssertEqual(saved3?.valueJson, "\"light\"")
        XCTAssertEqual(saved3?.revision, 2)
        XCTAssertFalse(store3.isSavingConfig)
        XCTAssertFalse(store3.isLoadingConfig)
        XCTAssertEqual(store3.inspectedConfigEntry?.valueJson, "\"light\"")
        XCTAssertEqual(store3.inspectedConfigEntry?.revision, 2)
    }
}

private actor GraphLoadTestGate {
    private var arrived = false
    private var arrivalWaiters: [CheckedContinuation<Void, Never>] = []
    private var released = false
    private var releaseWaiters: [CheckedContinuation<Void, Never>] = []

    func signalArrivalAndWaitForRelease() async {
        arrived = true
        for waiter in arrivalWaiters {
            waiter.resume()
        }
        arrivalWaiters.removeAll()
        if released {
            return
        }
        await withCheckedContinuation { continuation in
            releaseWaiters.append(continuation)
        }
    }

    func waitForArrival() async {
        if arrived {
            return
        }
        await withCheckedContinuation { continuation in
            arrivalWaiters.append(continuation)
        }
    }

    func release() {
        released = true
        for waiter in releaseWaiters {
            waiter.resume()
        }
        releaseWaiters.removeAll()
    }
}

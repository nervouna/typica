import Foundation
import TypicaFFI

public final class TypicaWorkspaceBridge: @unchecked Sendable {
    private let workspace: TypicaWorkspace
    public let databaseURL: URL?
    public let blobsDirectoryURL: URL

    public var thumbnailsDirectoryURL: URL {
        blobsDirectoryURL.appendingPathComponent("thumbs", isDirectory: true)
    }

    public var localWorkspaceIdentifier: String {
        if let databaseURL {
            return databaseURL.standardizedFileURL.path
        }
        return "in-memory:\(blobsDirectoryURL.standardizedFileURL.path)"
    }

    public init(
        databaseURL: URL,
        blobsDirectoryURL: URL,
        blobMaxBytes: UInt64 = 128 * 1024 * 1024
    ) throws {
        self.databaseURL = databaseURL
        self.blobsDirectoryURL = blobsDirectoryURL
        self.workspace = try Self.mapFfiCall {
            try TypicaWorkspace.open(
                dbPath: databaseURL.path,
                blobsDir: blobsDirectoryURL.path,
                blobMaxBytes: blobMaxBytes
            )
        }
    }

    public init(inMemoryBlobsDirectoryURL: URL) throws {
        self.databaseURL = nil
        self.blobsDirectoryURL = inMemoryBlobsDirectoryURL
        self.workspace = try Self.mapFfiCall {
            try TypicaWorkspace.openInMemory(blobsDir: inMemoryBlobsDirectoryURL.path)
        }
    }

    private init(workspace: TypicaWorkspace, databaseURL: URL?, blobsDirectoryURL: URL) {
        self.workspace = workspace
        self.databaseURL = databaseURL
        self.blobsDirectoryURL = blobsDirectoryURL
    }

    private static func mapFfiCall<T>(_ block: () throws -> T) throws -> T {
        do {
            return try block()
        } catch let error as FfiError {
            throw WorkspaceError(ffiError: error)
        }
    }

    private static func elapsedMilliseconds(since start: DispatchTime) -> Double {
        let nanos = DispatchTime.now().uptimeNanoseconds - start.uptimeNanoseconds
        return Double(nanos) / 1_000_000.0
    }

    public static func defaultStorageLocations(appGroupOrSupportBase: URL? = nil) -> (
        databaseURL: URL, blobsDirectoryURL: URL
    ) {
        let base = appGroupOrSupportBase
            ?? FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first!
                .appendingPathComponent("Typica", isDirectory: true)
        return (
            base.appendingPathComponent("typica.db", isDirectory: false),
            base.appendingPathComponent("blobs", isDirectory: true)
        )
    }

    public static func openAndColdStart(
        databaseURL: URL,
        blobsDirectoryURL: URL,
        blobMaxBytes: UInt64 = 128 * 1024 * 1024,
        recentLimit: UInt32 = 50
    ) throws -> (bridge: TypicaWorkspaceBridge, timing: ColdStartTiming) {
        let start = DispatchTime.now()
        let workspace = try mapFfiCall {
            try TypicaWorkspace.open(
                dbPath: databaseURL.path,
                blobsDir: blobsDirectoryURL.path,
                blobMaxBytes: blobMaxBytes
            )
        }
        let ffiSnapshot = try mapFfiCall {
            try workspace.coldStartSnapshot(recentLimit: recentLimit)
        }
        let elapsedMs = elapsedMilliseconds(since: start)
        let bridge = TypicaWorkspaceBridge(
            workspace: workspace,
            databaseURL: databaseURL,
            blobsDirectoryURL: blobsDirectoryURL
        )
        let timing = ColdStartTiming(
            snapshot: WorkspaceColdStartSnapshot(ffi: ffiSnapshot),
            elapsedMilliseconds: elapsedMs
        )
        return (bridge, timing)
    }

    public func loadColdStartSnapshot(recentLimit: UInt32 = 50) throws -> ColdStartTiming {
        let start = DispatchTime.now()
        let ffiSnapshot = try Self.mapFfiCall {
            try workspace.coldStartSnapshot(recentLimit: recentLimit)
        }
        let elapsedMs = Self.elapsedMilliseconds(since: start)
        return ColdStartTiming(
            snapshot: WorkspaceColdStartSnapshot(ffi: ffiSnapshot),
            elapsedMilliseconds: elapsedMs
        )
    }

    public func setLastOpenItemId(_ itemId: String?) throws {
        try Self.mapFfiCall {
            try workspace.setLastOpenItemId(itemId: itemId)
        }
    }

    public func createFolder(
        name: String,
        parentId: String? = nil,
        isVault: Bool = false
    ) throws -> WorkspaceFolder {
        let folder = try Self.mapFfiCall {
            try workspace.createFolder(name: name, parentId: parentId, isVault: isVault)
        }
        return WorkspaceFolder(ffi: folder)
    }

    public func listFolders(
        parentId: String? = nil,
        includeDeleted: Bool = false
    ) throws -> [WorkspaceFolder] {
        let folders = try Self.mapFfiCall {
            try workspace.listFolders(parentId: parentId, includeDeleted: includeDeleted)
        }
        return folders.map(WorkspaceFolder.init(ffi:))
    }

    public func updateFolder(id: String, patch: WorkspaceFolderPatch) throws -> WorkspaceFolder {
        let folder = try Self.mapFfiCall {
            try workspace.updateFolder(id: id, patch: patch.ffiValue)
        }
        return WorkspaceFolder(ffi: folder)
    }

    public func deleteFolder(id: String, permanent: Bool = false) throws {
        try Self.mapFfiCall {
            try workspace.deleteFolder(id: id, permanent: permanent)
        }
    }

    public func createTag(name: String, color: String? = nil) throws -> WorkspaceTag {
        let tag = try Self.mapFfiCall {
            try workspace.createTag(name: name, color: color)
        }
        return WorkspaceTag(ffi: tag)
    }

    public func listTags(
        query: String? = nil,
        includeDeleted: Bool = false
    ) throws -> [WorkspaceTag] {
        let tags = try Self.mapFfiCall {
            try workspace.listTags(query: query, includeDeleted: includeDeleted)
        }
        return tags.map(WorkspaceTag.init(ffi:))
    }

    public func deleteTag(id: String, permanent: Bool = false) throws {
        try Self.mapFfiCall {
            try workspace.deleteTag(id: id, permanent: permanent)
        }
    }

    public func createItem(
        _ input: WorkspaceItemCreate,
        blobSha256: String? = nil,
        mimeType: String? = nil,
        actor: String = "owner"
    ) throws -> WorkspaceItemDetail {
        let detail = try Self.mapFfiCall {
            if blobSha256 == nil && mimeType == nil {
                return try workspace.createItem(input: input.ffiValue, actor: actor)
            }
            return try workspace.createItemWithBlob(
                input: input.ffiValue,
                blobSha256: blobSha256,
                mimeType: mimeType,
                actor: actor
            )
        }
        return WorkspaceItemDetail(ffi: detail)
    }

    public func getItem(id: String) throws -> WorkspaceItemDetail? {
        let detail = try Self.mapFfiCall {
            try workspace.getItem(id: id)
        }
        return detail.map(WorkspaceItemDetail.init(ffi:))
    }

    public func listItems(_ filter: WorkspaceItemFilter = WorkspaceItemFilter()) throws -> [WorkspaceItem] {
        let items = try Self.mapFfiCall {
            try workspace.listItems(filter: filter.ffiValue)
        }
        return items.map(WorkspaceItem.init(ffi:))
    }

    public func patchItem(
        id: String,
        patch: WorkspaceItemPatch,
        actor: String = "owner"
    ) throws -> WorkspaceItemDetail {
        let detail = try Self.mapFfiCall {
            try workspace.patchItem(id: id, patch: patch.ffiValue, actor: actor)
        }
        return WorkspaceItemDetail(ffi: detail)
    }

    public func deleteItem(id: String, permanent: Bool = false, actor: String = "owner") throws {
        try Self.mapFfiCall {
            try workspace.deleteItem(id: id, permanent: permanent, actor: actor)
        }
    }

    public func exportItem(
        id: String,
        format: WorkspaceExportFormat
    ) throws -> WorkspaceExportedItem {
        let exported = try Self.mapFfiCall {
            try workspace.exportItem(itemId: id, format: format.ffiValue)
        }
        return WorkspaceExportedItem(ffi: exported)
    }

    public func listItemRevisions(itemId: String) throws -> [WorkspaceItemRevision] {
        let revisions = try Self.mapFfiCall {
            try workspace.listItemRevisions(itemId: itemId)
        }
        return revisions.map(WorkspaceItemRevision.init(ffi:))
    }

    public func restoreItemRevision(
        itemId: String,
        revision: UInt64,
        actor: String = "owner"
    ) throws -> WorkspaceItemDetail {
        let detail = try Self.mapFfiCall {
            try workspace.restoreItemRevision(itemId: itemId, revision: revision, actor: actor)
        }
        return WorkspaceItemDetail(ffi: detail)
    }

    public func getBacklinks(itemId: String) throws -> [WorkspaceItemLinkNeighbor] {
        let neighbors = try Self.mapFfiCall {
            try workspace.getBacklinks(itemId: itemId)
        }
        return neighbors.map(WorkspaceItemLinkNeighbor.init(ffi:))
    }

    public func search(
        query: String,
        kind: ItemKind? = nil,
        folderId: String? = nil,
        limit: UInt32 = 50,
        offset: UInt32 = 0
    ) throws -> [WorkspaceSearchHit] {
        let hits = try Self.mapFfiCall {
            try workspace.search(
                query: query,
                kind: kind?.ffiValue,
                folderId: folderId,
                limit: limit,
                offset: offset
            )
        }
        return hits.map(WorkspaceSearchHit.init(ffi:))
    }

    public func remoteSearch(
        query: String,
        mode: RemoteSearchMode = .hybrid,
        folderId: String? = nil,
        kind: ItemKind? = nil,
        limit: UInt32 = 50,
        offset: UInt32 = 0
    ) throws -> WorkspaceRemoteSearchResult {
        let result = try Self.mapFfiCall {
            try workspace.remoteSearch(
                query: query,
                mode: mode.ffiValue,
                folderId: folderId,
                kind: kind?.ffiValue,
                limit: limit,
                offset: offset
            )
        }
        return WorkspaceRemoteSearchResult(ffi: result)
    }

    public func queryGraph(
        folderId: String? = nil,
        includeVault: Bool = false
    ) throws -> WorkspaceGraphSnapshot {
        let snapshot = try Self.mapFfiCall {
            try workspace.queryGraph(folderId: folderId, includeVault: includeVault)
        }
        return WorkspaceGraphSnapshot(ffi: snapshot)
    }

    public func fetchRemoteGraph(folderId: String? = nil) throws -> WorkspaceGraphSnapshot {
        let snapshot = try Self.mapFfiCall {
            try workspace.fetchRemoteGraph(folderId: folderId)
        }
        return WorkspaceGraphSnapshot(ffi: snapshot)
    }

    public func getAiIndexStatus(itemId: String) throws -> WorkspaceAiIndexStatus {
        let status = try Self.mapFfiCall {
            try workspace.getAiIndexStatus(itemId: itemId)
        }
        return WorkspaceAiIndexStatus(ffi: status)
    }

    public func triggerAiReindex(itemId: String) throws -> WorkspaceAiReindexResult {
        let result = try Self.mapFfiCall {
            try workspace.triggerAiReindex(itemId: itemId)
        }
        return WorkspaceAiReindexResult(ffi: result)
    }

    public func setupVault(passphrase: String) throws -> WorkspaceVaultSetup {
        let result = try Self.mapFfiCall {
            try workspace.setupVault(passphrase: passphrase)
        }
        return WorkspaceVaultSetup(ffi: result)
    }

    public func unlockVault(passphrase: String) throws -> Bool {
        try Self.mapFfiCall {
            try workspace.unlockVault(passphrase: passphrase)
        }
    }

    public func unlockVaultWithRecoveryKey(recoveryInput: String) throws -> Bool {
        try Self.mapFfiCall {
            try workspace.unlockVaultWithRecoveryKey(recoveryInput: recoveryInput)
        }
    }

    public func recoverVaultWithRecoveryKey(
        recoveryInput: String,
        newPassphrase: String
    ) throws -> WorkspaceVaultSetup {
        let result = try Self.mapFfiCall {
            try workspace.recoverVaultWithRecoveryKey(
                recoveryInput: recoveryInput,
                newPassphrase: newPassphrase
            )
        }
        return WorkspaceVaultSetup(ffi: result)
    }

    public func recoverVaultWithRemoteSync(
        recoveryInput: String,
        newPassphrase: String,
        actor: String = "owner"
    ) throws -> WorkspaceVaultRotationResult {
        let result = try Self.mapFfiCall {
            try workspace.recoverVaultWithRemoteSync(
                recoveryInput: recoveryInput,
                newPassphrase: newPassphrase,
                actor: actor
            )
        }
        return WorkspaceVaultRotationResult(ffi: result)
    }

    public func recoverVaultWithRemoteSyncAsync(
        recoveryInput: String,
        newPassphrase: String,
        actor: String = "owner"
    ) async throws -> WorkspaceVaultRotationResult {
        try await Task.detached(priority: .userInitiated) {
            try self.recoverVaultWithRemoteSync(
                recoveryInput: recoveryInput,
                newPassphrase: newPassphrase,
                actor: actor
            )
        }.value
    }

    public func lockVault() {
        workspace.lockVault()
    }

    public func isVaultUnlocked() -> Bool {
        workspace.isVaultUnlocked()
    }

    public func importVaultParams(vaultKdfSalt: String, vaultKeyCheck: String) throws {
        try Self.mapFfiCall {
            try workspace.importVaultParams(
                vaultKdfSalt: vaultKdfSalt,
                vaultKeyCheck: vaultKeyCheck
            )
        }
    }

    public func setLocalPin(_ pin: String) throws {
        try Self.mapFfiCall {
            try workspace.setLocalPin(pin: pin)
        }
    }

    public func verifyLocalPin(_ pin: String) throws -> Bool {
        try Self.mapFfiCall {
            try workspace.verifyLocalPin(pin: pin)
        }
    }

    public func configureSync(_ config: WorkspaceSyncConfig) throws {
        try Self.mapFfiCall {
            try workspace.configureSync(config: config.ffiValue)
        }
    }

    public func syncNow() throws -> WorkspaceSyncReport {
        let report = try Self.mapFfiCall {
            try workspace.syncNow()
        }
        return WorkspaceSyncReport(ffi: report)
    }

    public func pullNow() throws -> WorkspaceSyncReport {
        let report = try Self.mapFfiCall {
            try workspace.pullNow()
        }
        return WorkspaceSyncReport(ffi: report)
    }

    public func pushNow() throws -> WorkspaceSyncReport {
        let report = try Self.mapFfiCall {
            try workspace.pushNow()
        }
        return WorkspaceSyncReport(ffi: report)
    }

    public func outboxPendingCount() throws -> UInt64 {
        try Self.mapFfiCall {
            try workspace.outboxPendingCount()
        }
    }

    public func getConfig(key: String) throws -> String? {
        try Self.mapFfiCall {
            try workspace.getConfig(key: key)
        }
    }

    public func setConfig(
        key: String,
        valueJson: String,
        baseRevision: UInt64? = nil
    ) throws -> UInt64 {
        try Self.mapFfiCall {
            try workspace.setConfig(key: key, valueJson: valueJson, baseRevision: baseRevision)
        }
    }

    public func getCachedConfig(key: String) throws -> WorkspaceConfigEntry? {
        let entry = try Self.mapFfiCall {
            try workspace.getCachedConfig(key: key)
        }
        return entry.map(WorkspaceConfigEntry.init(ffi:))
    }

    public func listCachedConfigs(prefix: String? = nil) throws -> [WorkspaceConfigEntry] {
        let entries = try Self.mapFfiCall {
            try workspace.listCachedConfigs(prefix: prefix)
        }
        return entries.map(WorkspaceConfigEntry.init(ffi:))
    }

    public func getCachedAiGlobalEnabled() throws -> WorkspaceAiGlobalPolicy {
        let policy = try Self.mapFfiCall {
            try workspace.getCachedAiGlobalEnabled()
        }
        return WorkspaceAiGlobalPolicy(ffi: policy)
    }

    public func setLocalAiGlobalEnabled(
        _ enabled: Bool,
        baseRevision: UInt64? = nil
    ) throws -> WorkspaceAiGlobalPolicy {
        let policy = try Self.mapFfiCall {
            try workspace.setLocalAiGlobalEnabled(enabled: enabled, baseRevision: baseRevision)
        }
        return WorkspaceAiGlobalPolicy(ffi: policy)
    }

    public func getRemoteConfig(key: String) throws -> WorkspaceConfigEntry? {
        let entry = try Self.mapFfiCall {
            try workspace.getRemoteConfig(key: key)
        }
        return entry.map(WorkspaceConfigEntry.init(ffi:))
    }

    public func putRemoteConfig(
        key: String,
        valueJson: String,
        baseRevision: UInt64? = nil
    ) throws -> WorkspaceConfigEntry {
        let entry = try Self.mapFfiCall {
            try workspace.putRemoteConfig(key: key, valueJson: valueJson, baseRevision: baseRevision)
        }
        return WorkspaceConfigEntry(ffi: entry)
    }

    public func getAiGlobalEnabled() throws -> WorkspaceAiGlobalPolicy {
        let policy = try Self.mapFfiCall {
            try workspace.getAiGlobalEnabled()
        }
        return WorkspaceAiGlobalPolicy(ffi: policy)
    }

    public func setAiGlobalEnabled(
        _ enabled: Bool,
        baseRevision: UInt64? = nil
    ) throws -> WorkspaceAiGlobalPolicy {
        let policy = try Self.mapFfiCall {
            try workspace.setAiGlobalEnabled(enabled: enabled, baseRevision: baseRevision)
        }
        return WorkspaceAiGlobalPolicy(ffi: policy)
    }

    public func registerLocalBlob(
        mimeType: String,
        bytes: Data,
        pinned: Bool = false
    ) throws -> String {
        try Self.mapFfiCall {
            try workspace.registerLocalBlob(
                mimeType: mimeType,
                bytes: bytes,
                pinned: pinned
            )
        }
    }

    public func getCachedBlob(sha256: String) throws -> Data? {
        try Self.mapFfiCall {
            try workspace.getCachedBlob(sha256: sha256)
        }
    }

    public func putCachedBlob(
        expectedSha256: String,
        bytes: Data,
        pinned: Bool = false
    ) throws {
        try Self.mapFfiCall {
            try workspace.putCachedBlob(
                expectedSha256: expectedSha256,
                bytes: bytes,
                pinned: pinned
            )
        }
    }

    public func uploadBlob(sha256: String) throws {
        try Self.mapFfiCall {
            try workspace.uploadBlob(sha256: sha256)
        }
    }

    public func fetchBlob(sha256: String, pinned: Bool = false) throws -> Data {
        try Self.mapFfiCall {
            try workspace.fetchBlob(sha256: sha256, pinned: pinned)
        }
    }

    public func uploadBlobThumbnail(
        sha256: String,
        bytes: Data,
        mimeType: String = "image/webp"
    ) throws {
        try Self.mapFfiCall {
            try workspace.uploadBlobThumbnail(
                sha256: sha256,
                bytes: bytes,
                mimeType: mimeType
            )
        }
        try? putCachedBlobThumbnail(sha256: sha256, bytes: bytes)
    }

    public func fetchBlobThumbnail(sha256: String) throws -> Data? {
        let fetched = try Self.mapFfiCall {
            try workspace.fetchBlobThumbnail(sha256: sha256)
        }
        if let fetched, !fetched.isEmpty {
            try? putCachedBlobThumbnail(sha256: sha256, bytes: fetched)
        }
        return fetched
    }

    public func getCachedBlobThumbnail(sha256: String) throws -> Data? {
        let url = try cachedThumbnailURL(for: sha256)
        guard FileManager.default.fileExists(atPath: url.path) else {
            return nil
        }
        return try Data(contentsOf: url)
    }

    public func putCachedBlobThumbnail(sha256: String, bytes: Data) throws {
        guard !bytes.isEmpty else {
            throw WorkspaceError.invalidInput("thumbnail payload must not be empty")
        }
        let url = try cachedThumbnailURL(for: sha256)
        try FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        try bytes.write(to: url, options: .atomic)
    }

    public func watchSyncOnce(
        maxEvents: UInt64? = nil,
        timeoutSecs: UInt64? = nil,
        pullOnly: Bool = false
    ) throws -> WorkspaceWatchReport {
        let report = try Self.mapFfiCall {
            try workspace.watchSyncOnce(
                maxEvents: maxEvents,
                timeoutSecs: timeoutSecs,
                pullOnly: pullOnly
            )
        }
        return WorkspaceWatchReport(ffi: report)
    }

    public func backgroundSnapshot(recentLimit: UInt32 = 50) async throws -> WorkspaceColdStartSnapshot {
        try await Task.detached(priority: .userInitiated) {
            try self.loadColdStartSnapshot(recentLimit: recentLimit).snapshot
        }.value
    }

    public func triggerSyncAsync() async throws -> WorkspaceSyncReport {
        try await Task.detached(priority: .utility) {
            try self.syncNow()
        }.value
    }

    public func uploadBlobAsync(sha256: String) async throws {
        try await Task.detached(priority: .utility) {
            try self.uploadBlob(sha256: sha256)
        }.value
    }

    public func fetchBlobAsync(sha256: String, pinned: Bool = false) async throws -> Data {
        try await Task.detached(priority: .utility) {
            try self.fetchBlob(sha256: sha256, pinned: pinned)
        }.value
    }

    public func uploadBlobThumbnailAsync(
        sha256: String,
        bytes: Data,
        mimeType: String = "image/webp"
    ) async throws {
        try await Task.detached(priority: .utility) {
            try self.uploadBlobThumbnail(sha256: sha256, bytes: bytes, mimeType: mimeType)
        }.value
    }

    public func fetchBlobThumbnailAsync(sha256: String) async throws -> Data? {
        try await Task.detached(priority: .utility) {
            try self.fetchBlobThumbnail(sha256: sha256)
        }.value
    }

    public func getCachedBlobThumbnailAsync(sha256: String) async throws -> Data? {
        try await Task.detached(priority: .utility) {
            try self.getCachedBlobThumbnail(sha256: sha256)
        }.value
    }

    public func loadBlobThumbnailAsync(sha256: String) async throws -> BlobThumbnailLoadResult? {
        try await Task.detached(priority: .utility) {
            if let cached = try self.getCachedBlobThumbnail(sha256: sha256), !cached.isEmpty {
                return BlobThumbnailLoadResult(bytes: cached, fromCache: true)
            }
            if let fetched = try self.fetchBlobThumbnail(sha256: sha256), !fetched.isEmpty {
                return BlobThumbnailLoadResult(bytes: fetched, fromCache: false)
            }
            return nil
        }.value
    }

    public func watchSyncOnceAsync(
        maxEvents: UInt64? = nil,
        timeoutSecs: UInt64? = nil,
        pullOnly: Bool = false
    ) async throws -> WorkspaceWatchReport {
        try await Task.detached(priority: .utility) {
            try self.watchSyncOnce(
                maxEvents: maxEvents,
                timeoutSecs: timeoutSecs,
                pullOnly: pullOnly
            )
        }.value
    }

    public func remoteSearchAsync(
        query: String,
        mode: RemoteSearchMode = .hybrid,
        folderId: String? = nil,
        kind: ItemKind? = nil,
        limit: UInt32 = 50,
        offset: UInt32 = 0
    ) async throws -> WorkspaceRemoteSearchResult {
        try await Task.detached(priority: .userInitiated) {
            try self.remoteSearch(
                query: query,
                mode: mode,
                folderId: folderId,
                kind: kind,
                limit: limit,
                offset: offset
            )
        }.value
    }

    public func queryGraphAsync(
        folderId: String? = nil,
        includeVault: Bool = false
    ) async throws -> WorkspaceGraphSnapshot {
        try await Task.detached(priority: .userInitiated) {
            try self.queryGraph(folderId: folderId, includeVault: includeVault)
        }.value
    }

    public func fetchRemoteGraphAsync(folderId: String? = nil) async throws -> WorkspaceGraphSnapshot {
        try await Task.detached(priority: .userInitiated) {
            try self.fetchRemoteGraph(folderId: folderId)
        }.value
    }

    public func getAiIndexStatusAsync(itemId: String) async throws -> WorkspaceAiIndexStatus {
        try await Task.detached(priority: .utility) {
            try self.getAiIndexStatus(itemId: itemId)
        }.value
    }

    public func triggerAiReindexAsync(itemId: String) async throws -> WorkspaceAiReindexResult {
        try await Task.detached(priority: .userInitiated) {
            try self.triggerAiReindex(itemId: itemId)
        }.value
    }

    public func getCachedConfigAsync(key: String) async throws -> WorkspaceConfigEntry? {
        try await Task.detached(priority: .utility) {
            try self.getCachedConfig(key: key)
        }.value
    }

    public func listCachedConfigsAsync(prefix: String? = nil) async throws -> [WorkspaceConfigEntry] {
        try await Task.detached(priority: .utility) {
            try self.listCachedConfigs(prefix: prefix)
        }.value
    }

    public func getCachedAiGlobalEnabledAsync() async throws -> WorkspaceAiGlobalPolicy {
        try await Task.detached(priority: .utility) {
            try self.getCachedAiGlobalEnabled()
        }.value
    }

    public func setLocalAiGlobalEnabledAsync(
        _ enabled: Bool,
        baseRevision: UInt64? = nil
    ) async throws -> WorkspaceAiGlobalPolicy {
        try await Task.detached(priority: .userInitiated) {
            try self.setLocalAiGlobalEnabled(enabled, baseRevision: baseRevision)
        }.value
    }

    public func getRemoteConfigAsync(key: String) async throws -> WorkspaceConfigEntry? {
        try await Task.detached(priority: .utility) {
            try self.getRemoteConfig(key: key)
        }.value
    }

    public func putRemoteConfigAsync(
        key: String,
        valueJson: String,
        baseRevision: UInt64? = nil
    ) async throws -> WorkspaceConfigEntry {
        try await Task.detached(priority: .userInitiated) {
            try self.putRemoteConfig(key: key, valueJson: valueJson, baseRevision: baseRevision)
        }.value
    }

    public func getAiGlobalEnabledAsync() async throws -> WorkspaceAiGlobalPolicy {
        try await Task.detached(priority: .utility) {
            try self.getAiGlobalEnabled()
        }.value
    }

    public func setAiGlobalEnabledAsync(
        _ enabled: Bool,
        baseRevision: UInt64? = nil
    ) async throws -> WorkspaceAiGlobalPolicy {
        try await Task.detached(priority: .userInitiated) {
            try self.setAiGlobalEnabled(enabled, baseRevision: baseRevision)
        }.value
    }

    public func listItemRevisionsAsync(itemId: String) async throws -> [WorkspaceItemRevision] {
        try await Task.detached(priority: .userInitiated) {
            try self.listItemRevisions(itemId: itemId)
        }.value
    }

    public func exportItemAsync(
        id: String,
        format: WorkspaceExportFormat
    ) async throws -> WorkspaceExportedItem {
        try await Task.detached(priority: .userInitiated) {
            try self.exportItem(id: id, format: format)
        }.value
    }

    private func cachedThumbnailURL(for sha256: String) throws -> URL {
        guard Self.isValidSha256(sha256) else {
            throw WorkspaceError.invalidInput("invalid sha256: \(sha256)")
        }
        let p1 = String(sha256.prefix(2))
        let p2 = String(sha256.dropFirst(2).prefix(2))
        return thumbnailsDirectoryURL
            .appendingPathComponent(p1, isDirectory: true)
            .appendingPathComponent(p2, isDirectory: true)
            .appendingPathComponent(sha256, isDirectory: false)
    }

    private static func isValidSha256(_ value: String) -> Bool {
        guard value.count == 64 else {
            return false
        }
        return value.unicodeScalars.allSatisfy { scalar in
            (0x30...0x39).contains(scalar.value) || (0x61...0x66).contains(scalar.value)
        }
    }

    public static func listCommands() -> [WorkspaceCommand] {
        TypicaFFI.listKeymapCommands().map(WorkspaceCommand.init(ffi:))
    }

    public static func builtinThemes() -> [WorkspaceTheme] {
        TypicaFFI.builtinThemePresets().map(WorkspaceTheme.init(ffi:))
    }

    public static func resolveTheme(id: String) throws -> WorkspaceTheme {
        let theme = try mapFfiCall {
            try TypicaFFI.resolveTheme(id: id)
        }
        return WorkspaceTheme(ffi: theme)
    }

    public static func resolveCustomTheme(json: String) throws -> WorkspaceTheme {
        let theme = try mapFfiCall {
            try TypicaFFI.resolveCustomThemeJson(json: json)
        }
        return WorkspaceTheme(ffi: theme)
    }

    public static let builtinThemeIDs: Set<String> = ["light", "dark", "high-contrast"]
    public static let customThemeIndexConfigKey = "theme.custom.index"
    public static let activeThemeConfigKey = "theme.active"
    public static let keymapModeConfigKey = "editor.keymap_mode"
    public static let keymapModeRemoteConfigKey = "keymap.mode"
    public static let keymapOverridesConfigKey = "keymap.overrides"
    public static let aiGlobalEnabledConfigKey = "ai.global_enabled"

    public static func validateKeymapOverridesJSON(_ json: String) throws {
        try mapFfiCall {
            try TypicaFFI.validateKeymapOverridesJson(json: json)
        }
    }

    public static func validateRemoteKeymapOverridesJSON(
        _ json: String,
        locallyApproved: Bool
    ) throws {
        try mapFfiCall {
            try TypicaFFI.validateRemoteKeymapOverridesJson(
                json: json,
                locallyApproved: locallyApproved
            )
        }
    }

    public static func listSensitiveRemoteKeymapCommands(_ json: String) throws -> [String] {
        try mapFfiCall {
            try TypicaFFI.listSensitiveRemoteKeymapCommands(json: json)
        }
    }

    public func resolveConfiguredKeymapMode(fallback: KeymapMode) -> KeymapMode {
        for key in [Self.keymapModeRemoteConfigKey, Self.keymapModeConfigKey] {
            if let entry = try? getCachedConfig(key: key),
               let data = entry.valueJson.data(using: .utf8),
               let raw = try? JSONDecoder().decode(String.self, from: data),
               let mode = KeymapMode(rawValue: raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()) {
                return mode
            }
        }
        return fallback
    }

    public func resolveConfiguredKeymapOverridesJSON() -> String? {
        guard let entry = try? getCachedConfig(key: Self.keymapOverridesConfigKey) else {
            return nil
        }
        let trimmed = entry.valueJson.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed != "null" else {
            return nil
        }
        guard (try? Self.validateKeymapOverridesJSON(trimmed)) != nil else {
            return nil
        }
        return trimmed
    }

    public static func customThemeConfigKey(id: String) -> String {
        "theme.custom.\(id)"
    }

    public func resolveConfiguredActiveTheme(fallback: WorkspaceTheme) -> WorkspaceTheme {
        guard let rawActive = try? getConfig(key: Self.activeThemeConfigKey),
              let data = rawActive.data(using: .utf8),
              let activeId = try? JSONDecoder().decode(String.self, from: data) else {
            return fallback
        }
        if Self.builtinThemeIDs.contains(activeId) {
            if activeId == fallback.id {
                return fallback
            }
            return (try? Self.resolveTheme(id: activeId)) ?? fallback
        }
        if let customJson = try? getConfig(key: Self.customThemeConfigKey(id: activeId)),
           let resolved = try? Self.resolveCustomTheme(json: customJson) {
            return resolved
        }
        return fallback
    }

    public func listCustomThemeIDs() throws -> [String] {
        guard let raw = try getConfig(key: Self.customThemeIndexConfigKey),
              let data = raw.data(using: .utf8) else {
            return []
        }
        return (try? JSONDecoder().decode([String].self, from: data)) ?? []
    }

    public func loadCustomThemeJSON(id: String) throws -> String? {
        try getConfig(key: Self.customThemeConfigKey(id: id))
    }

    public func loadCustomThemes() throws -> [WorkspaceTheme] {
        var resolved: [WorkspaceTheme] = []
        for id in try listCustomThemeIDs() {
            if let json = try loadCustomThemeJSON(id: id),
               let theme = try? Self.resolveCustomTheme(json: json) {
                resolved.append(theme)
            }
        }
        return resolved
    }

    public func saveCustomThemeJSON(
        id: String,
        json: String,
        activate: Bool
    ) throws -> WorkspaceTheme {
        let resolved = try Self.resolveCustomTheme(json: json)
        let canonicalID = resolved.id
        guard canonicalID == id else {
            throw WorkspaceError.invalidInput("Custom theme id mismatch")
        }
        _ = try setConfig(key: Self.customThemeConfigKey(id: canonicalID), valueJson: json)
        var ids = try listCustomThemeIDs()
        if !ids.contains(canonicalID) {
            ids.append(canonicalID)
            let indexData = try JSONEncoder().encode(ids)
            let indexJson = String(data: indexData, encoding: .utf8) ?? "[]"
            _ = try setConfig(key: Self.customThemeIndexConfigKey, valueJson: indexJson)
        }
        if activate {
            let activeData = try JSONEncoder().encode(canonicalID)
            let activeJson = String(data: activeData, encoding: .utf8) ?? "\"\(canonicalID)\""
            _ = try setConfig(key: Self.activeThemeConfigKey, valueJson: activeJson)
        }
        return resolved
    }
}

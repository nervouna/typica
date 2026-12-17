import CryptoKit
import Foundation
import Observation

private struct PinRateLimitState: Codable {
    var failedAttempts: Int
    var lockedUntilEpochSeconds: TimeInterval?
}

@MainActor
public protocol TypicaWorkspaceStoreObserver: AnyObject {
    func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didUpdateSelection detail: WorkspaceItemDetail?,
        vaultUnlocked: Bool
    )
    func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didCommitItem detail: WorkspaceItemDetail
    )
    func workspaceStoreDidLockVault(_ store: TypicaWorkspaceStore)
    func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didUpdateFilterSelectedFolderId folderId: String?
    )
    func workspaceStoreDidLockApp(_ store: TypicaWorkspaceStore)
}

public extension TypicaWorkspaceStoreObserver {
    func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didUpdateFilterSelectedFolderId folderId: String?
    ) {}

    func workspaceStoreDidLockApp(_ store: TypicaWorkspaceStore) {}
}

private final class WeakStoreObserver {
    weak var value: (any TypicaWorkspaceStoreObserver)?

    init(_ value: any TypicaWorkspaceStoreObserver) {
        self.value = value
    }
}

@MainActor
@Observable
public final class TypicaWorkspaceStore {
    public let bridge: TypicaWorkspaceBridge
    public private(set) var folders: [WorkspaceFolder] = []
    public private(set) var tags: [WorkspaceTag] = []
    public private(set) var items: [WorkspaceItem] = []
    public private(set) var selectedFolderId: String?
    public private(set) var selectedTagName: String?
    public private(set) var pinnedOnlyFilter: Bool = false
    public private(set) var selectedItemId: String?
    public private(set) var selectedItemDetail: WorkspaceItemDetail?
    public private(set) var activeTheme: WorkspaceTheme = .fallbackLight
    public private(set) var keymapMode: KeymapMode = .default
    public private(set) var vaultConfigured: Bool = false
    public private(set) var vaultUnlocked: Bool = false
    public private(set) var pinConfigured: Bool = false
    public private(set) var isAppLocked: Bool = false
    public private(set) var pinFailedAttempts: Int = 0
    public private(set) var pinLockedUntil: Date?
    public private(set) var syncStatus: WorkspaceSyncStatus = WorkspaceSyncStatus()
    public private(set) var lastWatchReport: WorkspaceWatchReport?
    public private(set) var coldStartLatencyMs: Double?
    public private(set) var searchQuery: String = ""
    public private(set) var searchMode: SearchMode = .localFts
    public private(set) var searchHits: [WorkspaceSearchHit] = []
    public private(set) var isSearching: Bool = false
    public private(set) var searchIsDegradedFallback: Bool = false
    public private(set) var searchUsedModeLabel: String?
    public private(set) var searchNotice: String?
    public private(set) var graphSnapshot: WorkspaceGraphSnapshot = WorkspaceGraphSnapshot()
    public private(set) var isLoadingGraph: Bool = false
    public private(set) var graphIsRemote: Bool = false
    public private(set) var graphIncludesVault: Bool = false
    public private(set) var graphNotice: String?
    public private(set) var graphError: String?
    public private(set) var resolvingGraphItemId: String?
    public private(set) var aiIndexStatus: WorkspaceAiIndexStatus?
    public private(set) var isLoadingAiStatus: Bool = false
    public private(set) var isReindexingAi: Bool = false
    public private(set) var aiStatusMessage: String?
    public private(set) var aiStatusError: String?
    public private(set) var commands: [WorkspaceCommand] = []
    public var lastError: String?

    private var refreshTask: Task<Void, Never>?
    private var searchTask: Task<Void, Never>?
    private var graphTask: Task<Void, Never>?
    private var searchGeneration: UInt64 = 0
    private var graphGeneration: UInt64 = 0
    private var aiStatusGeneration: UInt64 = 0
    private var aiReindexGeneration: UInt64 = 0
    private var hasAuthenticatedPinGateThisSession: Bool = false
    private var lockedSnapshot: WorkspaceColdStartSnapshot?
    private let defaults: UserDefaults
    private let now: () -> Date
    private let syncExecutor: @Sendable () async throws -> WorkspaceSyncReport
    private let watchExecutor: @Sendable (UInt64?, UInt64?, Bool) async throws -> WorkspaceWatchReport
    private let localGraphExecutor: @Sendable (String?, Bool) async throws -> WorkspaceGraphSnapshot
    private let aiStatusExecutor: @Sendable (String) async throws -> WorkspaceAiIndexStatus
    private let aiReindexExecutor: @Sendable (String) async throws -> WorkspaceAiReindexResult
    @ObservationIgnored private var observers: [WeakStoreObserver] = []

    private static let maxUnthrottledPinAttempts = 5
    private static let pinCooldownScheduleSeconds: [TimeInterval] = [5, 15, 30, 60, 120, 300]

    public init(
        bridge: TypicaWorkspaceBridge,
        defaults: UserDefaults = .standard,
        now: @escaping () -> Date = { Date() },
        syncExecutor: (@Sendable () async throws -> WorkspaceSyncReport)? = nil,
        watchExecutor: (@Sendable (UInt64?, UInt64?, Bool) async throws -> WorkspaceWatchReport)? = nil,
        localGraphExecutor: (@Sendable (String?, Bool) async throws -> WorkspaceGraphSnapshot)? = nil,
        aiStatusExecutor: (@Sendable (String) async throws -> WorkspaceAiIndexStatus)? = nil,
        aiReindexExecutor: (@Sendable (String) async throws -> WorkspaceAiReindexResult)? = nil
    ) {
        self.bridge = bridge
        self.defaults = defaults
        self.now = now
        self.syncExecutor = syncExecutor ?? {
            try await bridge.triggerSyncAsync()
        }
        self.watchExecutor = watchExecutor ?? { maxEvents, timeoutSecs, pullOnly in
            try await bridge.watchSyncOnceAsync(
                maxEvents: maxEvents,
                timeoutSecs: timeoutSecs,
                pullOnly: pullOnly
            )
        }
        self.localGraphExecutor = localGraphExecutor ?? { folderId, includeVault in
            try await bridge.queryGraphAsync(
                folderId: folderId,
                includeVault: includeVault
            )
        }
        self.aiStatusExecutor = aiStatusExecutor ?? { itemId in
            try await bridge.getAiIndexStatusAsync(itemId: itemId)
        }
        self.aiReindexExecutor = aiReindexExecutor ?? { itemId in
            try await bridge.triggerAiReindexAsync(itemId: itemId)
        }
        loadPersistedPinRateLimitState()
    }

    public var pinLockoutRemainingSeconds: Int {
        guard let lockedUntil = activePinLockoutDate(at: now()) else {
            return 0
        }
        return max(1, Int(ceil(lockedUntil.timeIntervalSince(now()))))
    }

    public func addObserver(_ observer: any TypicaWorkspaceStoreObserver) {
        observers.removeAll { $0.value == nil }
        if !observers.contains(where: { $0.value === observer }) {
            observers.append(WeakStoreObserver(observer))
        }
    }

    public func bootstrapColdStart(recentLimit: UInt32 = 50) throws {
        loadPersistedPinRateLimitState()
        let timing = try bridge.loadColdStartSnapshot(recentLimit: recentLimit)
        applySnapshot(timing.snapshot, allowInitialPinGate: true)
        coldStartLatencyMs = timing.elapsedMilliseconds
        commands = TypicaWorkspaceBridge.listCommands()
        syncStatus.lastRefreshedAt = Date()
        lastError = nil
        if isAppLocked {
            notifyAppLocked()
        } else {
            notifySelectionUpdated()
        }
    }

    public func refreshFromStorage(recentLimit: UInt32 = 50) async {
        do {
            let wasUnlocked = vaultUnlocked
            let snapshot = try await bridge.backgroundSnapshot(recentLimit: recentLimit)
            applySnapshot(snapshot, allowInitialPinGate: false)
            if isAppLocked {
                syncStatus.lastRefreshedAt = Date()
                lastError = nil
                return
            }
            try reloadFilteredItems()
            if let currentId = selectedItemId {
                selectedItemDetail = try bridge.getItem(id: currentId)
                if selectedItemDetail == nil {
                    selectedItemId = nil
                }
            } else {
                selectedItemDetail = nil
            }
            syncStatus.lastRefreshedAt = Date()
            lastError = nil
            if wasUnlocked && !vaultUnlocked {
                notifyVaultLocked()
            } else {
                notifySelectionUpdated()
            }
        } catch {
            lastError = error.localizedDescription
        }
    }

    public func scheduleBackgroundRefresh() {
        guard !isAppLocked else {
            return
        }
        refreshTask?.cancel()
        refreshTask = Task { [weak self] in
            guard let self else {
                return
            }
            await self.refreshFromStorage()
            if !self.isAppLocked && self.syncStatus.isConfigured && !Task.isCancelled {
                await self.triggerSync()
            }
        }
    }

    public func selectFolder(_ folderId: String?) {
        guard !isAppLocked else {
            return
        }
        selectedFolderId = folderId
        selectedTagName = nil
        pinnedOnlyFilter = false
        do {
            try reloadFilteredItems()
            try refreshSearchHitsIfActive()
            lastError = nil
        } catch {
            lastError = error.localizedDescription
        }
        notifyFilterUpdated()
    }

    public func selectTag(_ tagName: String?) {
        guard !isAppLocked else {
            return
        }
        selectedTagName = tagName
        selectedFolderId = nil
        pinnedOnlyFilter = false
        do {
            try reloadFilteredItems()
            lastError = nil
        } catch {
            lastError = error.localizedDescription
        }
        notifyFilterUpdated()
    }

    public func selectPinnedFilter() {
        guard !isAppLocked else {
            return
        }
        pinnedOnlyFilter = true
        selectedFolderId = nil
        selectedTagName = nil
        do {
            try reloadFilteredItems()
            lastError = nil
        } catch {
            lastError = error.localizedDescription
        }
        notifyFilterUpdated()
    }

    public func selectItem(_ itemId: String?) {
        guard !isAppLocked else {
            return
        }
        do {
            try bridge.setLastOpenItemId(itemId)
            let detail: WorkspaceItemDetail?
            if let itemId {
                detail = try bridge.getItem(id: itemId)
            } else {
                detail = nil
            }
            selectedItemId = itemId
            selectedItemDetail = detail
            resetAiStatusState()
            lastError = nil
            notifySelectionUpdated()
        } catch {
            lastError = error.localizedDescription
        }
    }

    @discardableResult
    public func createItem(
        title: String,
        content: String,
        kind: ItemKind = .markdown,
        folderId: String? = nil,
        tagNames: [String] = [],
        pinned: Bool = false,
        encrypt: Bool = false
    ) throws -> WorkspaceItemDetail {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        let targetFolder = folderId ?? selectedFolderId
        let effectiveTags = tagNames.isEmpty ? (selectedTagName.map { [$0] } ?? []) : tagNames
        do {
            let created = try bridge.createItem(
                WorkspaceItemCreate(
                    kind: kind,
                    title: title,
                    contentInline: content,
                    folderId: targetFolder,
                    tagNames: effectiveTags,
                    pinned: pinned,
                    encrypt: encrypt
                )
            )
            selectedItemId = created.item.id
            selectedItemDetail = created
            try? bridge.setLastOpenItemId(created.item.id)
            try reloadFilteredItems()
            tags = try bridge.listTags()
            syncStatus.outboxPending = try bridge.outboxPendingCount()
            lastError = nil
            notifySelectionUpdated()
            return created
        } catch {
            lastError = error.localizedDescription
            throw error
        }
    }

    @discardableResult
    public func createQuickCapture(
        text: String,
        kind: ItemKind = .markdown,
        folderId: String? = nil
    ) throws -> WorkspaceItemDetail {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let firstLine = trimmed
            .split(separator: "\n", maxSplits: 1, omittingEmptySubsequences: true)
            .first
            .map(String.init) ?? ""
        let title = firstLine.isEmpty ? "Quick Capture" : String(firstLine.prefix(80))
        let content = trimmed.isEmpty ? "" : trimmed
        return try createItem(
            title: title,
            content: content,
            kind: kind,
            folderId: folderId ?? selectedFolderId
        )
    }

    @discardableResult
    public func updateSelectedItem(
        title: String?,
        content: String?,
        pinned: Bool? = nil,
        tagNames: [String]? = nil,
        baseRevision: UInt64? = nil
    ) throws -> WorkspaceItemDetail? {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        guard let current = selectedItemDetail else {
            return nil
        }
        do {
            let updated = try bridge.patchItem(
                id: current.item.id,
                patch: WorkspaceItemPatch(
                    title: title,
                    contentInline: content,
                    pinned: pinned,
                    tagNames: tagNames,
                    baseRevision: baseRevision ?? current.item.revision
                )
            )
            selectedItemDetail = updated
            try reloadFilteredItems()
            if tagNames != nil {
                tags = try bridge.listTags()
            }
            syncStatus.outboxPending = try bridge.outboxPendingCount()
            lastError = nil
            if title != nil || content != nil || tagNames != nil {
                notifyCommittedItem(updated)
            } else {
                notifySelectionUpdated()
            }
            return updated
        } catch {
            lastError = error.localizedDescription
            throw error
        }
    }

    public func deleteItem(id: String, permanent: Bool = false) throws {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        do {
            try bridge.deleteItem(id: id, permanent: permanent)
            let deletedSelected = selectedItemId == id
            if deletedSelected {
                selectedItemId = nil
                selectedItemDetail = nil
                try? bridge.setLastOpenItemId(nil)
            }
            try reloadFilteredItems()
            syncStatus.outboxPending = try bridge.outboxPendingCount()
            lastError = nil
            if deletedSelected {
                notifySelectionUpdated()
            }
        } catch {
            lastError = error.localizedDescription
            throw error
        }
    }

    @discardableResult
    public func createFolder(
        name: String,
        parentId: String? = nil,
        isVault: Bool = false
    ) throws -> WorkspaceFolder {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        do {
            let created = try bridge.createFolder(name: name, parentId: parentId, isVault: isVault)
            folders = try bridge.listFolders()
            syncStatus.outboxPending = try bridge.outboxPendingCount()
            lastError = nil
            return created
        } catch {
            lastError = error.localizedDescription
            throw error
        }
    }

    @discardableResult
    public func createTag(name: String, color: String? = nil) throws -> WorkspaceTag {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        do {
            let created = try bridge.createTag(name: name, color: color)
            tags = try bridge.listTags()
            syncStatus.outboxPending = try bridge.outboxPendingCount()
            lastError = nil
            return created
        } catch {
            lastError = error.localizedDescription
            throw error
        }
    }

    public func performSearch(_ query: String) {
        guard !isAppLocked else {
            return
        }
        searchQuery = query
        if searchMode == .localFts {
            searchTask?.cancel()
            searchTask = nil
            searchGeneration &+= 1
            isSearching = false
            let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.isEmpty {
                searchHits = []
                searchIsDegradedFallback = false
                searchUsedModeLabel = nil
                searchNotice = nil
                return
            }
            do {
                searchHits = try bridge.search(query: trimmed, folderId: selectedFolderId)
                searchIsDegradedFallback = false
                searchUsedModeLabel = "local_fts"
                searchNotice = nil
                lastError = nil
            } catch {
                lastError = error.localizedDescription
            }
            return
        }

        searchTask?.cancel()
        searchTask = Task { [weak self] in
            await self?.performSearchAsync(query, mode: nil)
        }
    }

    public func setSearchMode(_ mode: SearchMode) {
        guard !isAppLocked else {
            return
        }
        searchMode = mode
        if mode == .localFts {
            performSearch(searchQuery)
            return
        }
        searchTask?.cancel()
        searchTask = Task { [weak self] in
            guard let self else { return }
            await self.performSearchAsync(self.searchQuery, mode: mode)
        }
    }

    public func setSearchModeAsync(_ mode: SearchMode) async {
        await performSearchAsync(searchQuery, mode: mode)
    }

    public func performSearchAsync(_ query: String, mode: SearchMode? = nil) async {
        guard !isAppLocked else {
            return
        }
        searchQuery = query
        if let mode {
            searchMode = mode
        }
        let effectiveMode = mode ?? searchMode
        searchTask?.cancel()
        searchTask = nil
        searchGeneration &+= 1
        let gen = searchGeneration

        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            searchHits = []
            isSearching = false
            searchIsDegradedFallback = false
            searchUsedModeLabel = nil
            searchNotice = nil
            return
        }

        if effectiveMode == .localFts {
            isSearching = false
            do {
                searchHits = try bridge.search(query: trimmed, folderId: selectedFolderId)
                searchIsDegradedFallback = false
                searchUsedModeLabel = "local_fts"
                searchNotice = nil
                lastError = nil
            } catch {
                lastError = error.localizedDescription
            }
            return
        }

        guard let remoteMode = effectiveMode.remoteMode else {
            return
        }

        if !syncStatus.isConfigured {
            do {
                let localHits = try bridge.search(query: trimmed, folderId: selectedFolderId)
                guard searchGeneration == gen, !isAppLocked else { return }
                searchHits = localHits
                searchIsDegradedFallback = true
                searchUsedModeLabel = "local_fts"
                searchNotice = "Sync not configured — showing Local FTS5 results."
                isSearching = false
                lastError = nil
            } catch {
                guard searchGeneration == gen, !isAppLocked else { return }
                isSearching = false
                lastError = error.localizedDescription
            }
            return
        }

        isSearching = true
        searchNotice = nil
        let targetFolder = selectedFolderId

        do {
            let remoteResult = try await bridge.remoteSearchAsync(
                query: trimmed,
                mode: remoteMode,
                folderId: targetFolder
            )
            guard searchGeneration == gen, !isAppLocked else {
                return
            }
            let filteredHits = remoteResult.results
                .filter { !$0.fromVault && !isItemIdVaultIsolated($0.itemId) && !isFolderVaultIsolated($0.folderId) }
                .map(WorkspaceSearchHit.init(remote:))
            searchHits = filteredHits
            searchUsedModeLabel = remoteResult.modeUsed
            searchIsDegradedFallback = remoteResult.degraded
            searchNotice = remoteResult.degraded
                ? "Semantic index unavailable on server — showing \(remoteResult.modeUsed) results."
                : nil
            isSearching = false
            lastError = nil
        } catch is CancellationError {
            if searchGeneration == gen {
                isSearching = false
            }
        } catch {
            guard searchGeneration == gen, !isAppLocked else {
                return
            }
            do {
                let localHits = try bridge.search(query: trimmed, folderId: targetFolder)
                guard searchGeneration == gen, !isAppLocked else { return }
                searchHits = localHits
                searchIsDegradedFallback = true
                searchUsedModeLabel = "local_fts"
                searchNotice = "Remote \(effectiveMode.displayTitle.lowercased()) search unavailable — showing Local FTS5 results."
                isSearching = false
                lastError = nil
            } catch {
                guard searchGeneration == gen, !isAppLocked else { return }
                isSearching = false
                lastError = error.localizedDescription
            }
        }
    }

    public func cancelGraphLoad() {
        cancelGraphLoadInternal(resetSnapshot: false)
    }

    public func clearGraphError() {
        graphError = nil
    }

    public func resolveGraphItemForNavigation(_ itemId: String) async -> Bool {
        guard !isAppLocked else {
            return false
        }
        if isItemIdVaultIsolated(itemId) && !(vaultUnlocked && bridge.isVaultUnlocked()) {
            graphError = "Unlock the Privacy Vault to open encrypted item."
            return false
        }
        do {
            if try bridge.getItem(id: itemId) != nil {
                graphError = nil
                return true
            }
        } catch {
            graphError = error.localizedDescription
            return false
        }

        guard syncStatus.isConfigured else {
            graphError = "Item is not available locally. Configure sync to pull remote graph nodes."
            return false
        }

        if syncStatus.isSyncing {
            graphError = "Sync is already in progress. Try opening this node again once sync finishes."
            return false
        }

        graphError = nil
        resolvingGraphItemId = itemId
        defer {
            if resolvingGraphItemId == itemId {
                resolvingGraphItemId = nil
            }
        }

        await triggerSync()
        guard !isAppLocked, !Task.isCancelled else {
            return false
        }

        do {
            if try bridge.getItem(id: itemId) != nil {
                graphError = nil
                return true
            }
            if let syncError = syncStatus.lastError, !syncError.isEmpty {
                graphError = "Could not pull remote item: \(syncError)"
            } else {
                graphError = "Remote item is not available locally after syncing."
            }
            return false
        } catch {
            graphError = error.localizedDescription
            return false
        }
    }

    public func loadGraph(
        folderId: String? = nil,
        includeVault: Bool = false,
        preferRemote: Bool = false
    ) async {
        guard !isAppLocked else {
            return
        }
        graphTask?.cancel()
        graphTask = nil
        graphGeneration &+= 1
        let gen = graphGeneration
        let task = Task { @MainActor [weak self] in
            guard let self else {
                return
            }
            await self.performLoadGraph(
                folderId: folderId,
                includeVault: includeVault,
                preferRemote: preferRemote,
                generation: gen
            )
        }
        graphTask = task
        await withTaskCancellationHandler {
            await task.value
        } onCancel: {
            task.cancel()
        }
        if graphGeneration == gen {
            graphTask = nil
        }
    }

    private func performLoadGraph(
        folderId: String?,
        includeVault: Bool,
        preferRemote: Bool,
        generation gen: UInt64
    ) async {
        guard !Task.isCancelled, graphGeneration == gen, !isAppLocked else {
            if graphGeneration == gen {
                isLoadingGraph = false
            }
            return
        }
        isLoadingGraph = true
        graphError = nil

        if preferRemote {
            if !syncStatus.isConfigured {
                await loadLocalGraphFallback(
                    folderId: folderId,
                    notice: "Sync not configured — showing local SQLite graph.",
                    generation: gen
                )
                return
            }
            do {
                let rawRemote = try await bridge.fetchRemoteGraphAsync(folderId: folderId)
                try Task.checkCancellation()
                guard graphGeneration == gen, !isAppLocked else {
                    return
                }
                let sanitized = stripVaultNodes(from: rawRemote)
                graphSnapshot = sanitized
                graphIsRemote = true
                graphIncludesVault = false
                graphNotice = nil
                isLoadingGraph = false
            } catch is CancellationError {
                if graphGeneration == gen {
                    isLoadingGraph = false
                }
            } catch {
                guard !Task.isCancelled, graphGeneration == gen, !isAppLocked else {
                    if graphGeneration == gen {
                        isLoadingGraph = false
                    }
                    return
                }
                await loadLocalGraphFallback(
                    folderId: folderId,
                    notice: "Remote graph unavailable — showing local SQLite graph.",
                    generation: gen
                )
            }
            return
        }

        let currentVaultUnlocked = vaultUnlocked && bridge.isVaultUnlocked()
        let effectiveIncludeVault = includeVault && currentVaultUnlocked
        if !currentVaultUnlocked, isFolderVaultIsolated(folderId) {
            graphSnapshot = WorkspaceGraphSnapshot()
            graphIsRemote = false
            graphIncludesVault = false
            graphNotice = nil
            isLoadingGraph = false
            return
        }
        do {
            let local = try await localGraphExecutor(folderId, effectiveIncludeVault)
            try Task.checkCancellation()
            guard graphGeneration == gen, !isAppLocked else {
                return
            }
            let stillVaultUnlocked = vaultUnlocked && bridge.isVaultUnlocked()
            guard !effectiveIncludeVault || stillVaultUnlocked else {
                if !stillVaultUnlocked {
                    vaultUnlocked = false
                    stripVaultNodesFromGraph()
                }
                isLoadingGraph = false
                return
            }
            if !stillVaultUnlocked, isFolderVaultIsolated(folderId) {
                isLoadingGraph = false
                return
            }
            let safeSnapshot = stillVaultUnlocked ? local : stripVaultNodes(from: local)
            graphSnapshot = safeSnapshot
            graphIsRemote = false
            graphIncludesVault = effectiveIncludeVault && stillVaultUnlocked
            graphNotice = nil
            isLoadingGraph = false
        } catch is CancellationError {
            if graphGeneration == gen {
                isLoadingGraph = false
            }
        } catch {
            guard !Task.isCancelled, graphGeneration == gen, !isAppLocked else {
                if graphGeneration == gen {
                    isLoadingGraph = false
                }
                return
            }
            graphError = error.localizedDescription
            isLoadingGraph = false
        }
    }

    public func isFolderVaultIsolated(_ folderId: String?) -> Bool {
        guard var currentId = folderId else {
            return false
        }
        var visited = Set<String>()
        while visited.insert(currentId).inserted {
            guard let folder = folders.first(where: { $0.id == currentId }) else {
                if let fetchedFolders = try? bridge.listFolders(includeDeleted: true),
                   let fetched = fetchedFolders.first(where: { $0.id == currentId }) {
                    if fetched.isVault {
                        return true
                    }
                    if let parentId = fetched.parentId {
                        currentId = parentId
                        continue
                    }
                }
                return false
            }
            if folder.isVault {
                return true
            }
            guard let parentId = folder.parentId else {
                return false
            }
            currentId = parentId
        }
        return false
    }

    public func isItemVaultIsolated(_ item: WorkspaceItem) -> Bool {
        item.encryptionMode == .e2eeV1 || isFolderVaultIsolated(item.folderId)
    }

    public func isItemIdVaultIsolated(_ itemId: String) -> Bool {
        if let selected = selectedItemDetail, selected.item.id == itemId {
            return isItemVaultIsolated(selected.item)
        }
        if let cached = items.first(where: { $0.id == itemId }) {
            return isItemVaultIsolated(cached)
        }
        if let fetched = try? bridge.getItem(id: itemId) {
            return isItemVaultIsolated(fetched.item)
        }
        return false
    }

    public func refreshAiIndexStatus(for itemId: String) async {
        guard !isAppLocked else {
            return
        }
        aiStatusGeneration &+= 1
        let gen = aiStatusGeneration
        aiStatusError = nil
        aiStatusMessage = nil

        if isItemIdVaultIsolated(itemId) {
            aiIndexStatus = nil
            isLoadingAiStatus = false
            return
        }

        guard syncStatus.isConfigured else {
            aiIndexStatus = nil
            isLoadingAiStatus = false
            aiStatusMessage = "Sync not configured — connect to a server to inspect AI index status."
            return
        }

        isLoadingAiStatus = true
        do {
            let status = try await aiStatusExecutor(itemId)
            guard aiStatusGeneration == gen, !isAppLocked else {
                return
            }
            aiIndexStatus = status
            aiStatusError = nil
            isLoadingAiStatus = false
        } catch is CancellationError {
            if aiStatusGeneration == gen {
                isLoadingAiStatus = false
            }
        } catch {
            guard aiStatusGeneration == gen, !isAppLocked else {
                return
            }
            aiStatusError = error.localizedDescription
            isLoadingAiStatus = false
        }
    }

    @discardableResult
    public func triggerAiReindex(for itemId: String) async -> WorkspaceAiReindexResult? {
        guard !isAppLocked else {
            return nil
        }
        aiStatusGeneration &+= 1
        isLoadingAiStatus = false
        aiReindexGeneration &+= 1
        let gen = aiReindexGeneration
        aiStatusError = nil
        aiStatusMessage = nil

        if isItemIdVaultIsolated(itemId) {
            aiIndexStatus = nil
            isReindexingAi = false
            aiStatusError = "Encrypted Privacy Vault (e2ee_v1) items are excluded from AI indexing."
            return nil
        }

        guard syncStatus.isConfigured else {
            isReindexingAi = false
            aiStatusError = "Sync not configured — connect to a server to reindex items."
            return nil
        }

        isReindexingAi = true
        do {
            let result = try await aiReindexExecutor(itemId)
            guard aiReindexGeneration == gen, !isAppLocked else {
                return nil
            }
            aiStatusGeneration &+= 1
            isLoadingAiStatus = false
            let prev = aiIndexStatus
            aiIndexStatus = WorkspaceAiIndexStatus(
                itemId: result.itemId,
                status: result.status,
                aiEnabled: prev?.aiEnabled ?? (result.status != .disabled),
                policyReason: result.reason ?? prev?.policyReason,
                revision: prev?.revision ?? (selectedItemDetail?.item.revision ?? 1),
                updatedAt: prev?.updatedAt ?? 0
            )
            aiStatusMessage = result.queued ? "Reindex queued." : (result.reason ?? "Reindex skipped.")
            aiStatusError = nil
            isReindexingAi = false
            return result
        } catch is CancellationError {
            if aiReindexGeneration == gen {
                isReindexingAi = false
            }
            return nil
        } catch {
            guard aiReindexGeneration == gen, !isAppLocked else {
                return nil
            }
            aiStatusError = error.localizedDescription
            isReindexingAi = false
            return nil
        }
    }

    public func setupVault(passphrase: String) throws -> WorkspaceVaultSetup {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        do {
            let setup = try bridge.setupVault(passphrase: passphrase)
            vaultConfigured = true
            vaultUnlocked = bridge.isVaultUnlocked()
            lastError = nil
            return setup
        } catch {
            lastError = error.localizedDescription
            throw error
        }
    }

    public func importVaultParams(vaultKdfSalt: String, vaultKeyCheck: String) throws {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        do {
            try bridge.importVaultParams(vaultKdfSalt: vaultKdfSalt, vaultKeyCheck: vaultKeyCheck)
            vaultConfigured = true
            vaultUnlocked = bridge.isVaultUnlocked()
            lastError = nil
        } catch {
            lastError = error.localizedDescription
            throw error
        }
    }

    public func unlockVault(passphrase: String) throws -> Bool {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        do {
            let unlocked = try bridge.unlockVault(passphrase: passphrase)
            vaultUnlocked = bridge.isVaultUnlocked()
            if unlocked {
                try reloadFilteredItems()
                if let selectedItemId {
                    selectedItemDetail = try bridge.getItem(id: selectedItemId)
                }
                if !searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    performSearch(searchQuery)
                }
                lastError = nil
                notifySelectionUpdated()
            }
            return unlocked
        } catch {
            lastError = error.localizedDescription
            throw error
        }
    }

    public func lockVault() {
        bridge.lockVault()
        vaultUnlocked = bridge.isVaultUnlocked()
        searchTask?.cancel()
        searchTask = nil
        searchGeneration &+= 1
        isSearching = false
        searchQuery = ""
        searchHits = []
        searchIsDegradedFallback = false
        searchUsedModeLabel = nil
        searchNotice = nil
        cancelGraphLoadInternal(resetSnapshot: false)
        stripVaultNodesFromGraph()
        if let selectedItemDetail, isItemVaultIsolated(selectedItemDetail.item) {
            resetAiStatusState()
        }
        do {
            try reloadFilteredItems()
        } catch {
            items = items.filter { $0.encryptionMode != .e2eeV1 }
            lastError = error.localizedDescription
        }
        if let selectedItemId {
            self.selectedItemDetail = try? bridge.getItem(id: selectedItemId)
        } else {
            self.selectedItemDetail = nil
        }
        notifyVaultLocked()
    }

    public func setLocalPin(_ pin: String) throws {
        let trimmed = pin.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.count >= 4 else {
            throw WorkspaceError.invalidInput("Local PIN must be at least 4 characters")
        }
        try bridge.setLocalPin(trimmed)
        resetPinRateLimitState()
        pinConfigured = true
        hasAuthenticatedPinGateThisSession = true
        isAppLocked = false
        lastError = nil
    }

    public func unlockAppWithPin(_ pin: String) throws -> Bool {
        let currentNow = now()
        if let lockedUntil = activePinLockoutDate(at: currentNow) {
            let remaining = max(1, Int(ceil(lockedUntil.timeIntervalSince(currentNow))))
            let unit = remaining == 1 ? "second" : "seconds"
            let message = "Too many failed PIN attempts. Try again in \(remaining) \(unit)."
            lastError = message
            throw WorkspaceError.invalidInput(message)
        }
        let trimmed = pin.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return false
        }
        let verified = try bridge.verifyLocalPin(trimmed)
        guard verified else {
            recordFailedPinAttempt(at: currentNow)
            return false
        }
        resetPinRateLimitState()
        try completeAppUnlock()
        return true
    }

    public func unlockAppWithBiometrics(
        using evaluator: any TypicaBiometricEvaluating,
        reason: String = "Unlock Typica Workspace"
    ) async throws -> Bool {
        guard pinConfigured else {
            return false
        }
        guard evaluator.canEvaluateBiometrics() else {
            return false
        }
        let verified = try await evaluator.evaluateBiometrics(reason: reason)
        guard verified else {
            return false
        }
        try completeAppUnlock()
        return true
    }

    public func lockApp() throws {
        guard pinConfigured else {
            throw WorkspaceError.invalidInput("Configure a local PIN before locking the workspace")
        }
        hasAuthenticatedPinGateThisSession = false
        isAppLocked = true
        lockedSnapshot = nil
        searchTask?.cancel()
        searchTask = nil
        searchGeneration &+= 1
        cancelGraphLoadInternal(resetSnapshot: true)
        folders = []
        tags = []
        items = []
        selectedFolderId = nil
        selectedTagName = nil
        pinnedOnlyFilter = false
        selectedItemId = nil
        selectedItemDetail = nil
        searchQuery = ""
        searchHits = []
        isSearching = false
        searchIsDegradedFallback = false
        searchUsedModeLabel = nil
        searchNotice = nil
        resetAiStatusState()
        lastError = nil
        notifyAppLocked()
    }

    public func previewTheme(_ theme: WorkspaceTheme) {
        activeTheme = theme
    }

    public func selectThemePreset(id: String) throws {
        let resolved: WorkspaceTheme
        if TypicaWorkspaceBridge.builtinThemeIDs.contains(id) {
            resolved = try TypicaWorkspaceBridge.resolveTheme(id: id)
        } else if let customJson = try bridge.loadCustomThemeJSON(id: id) {
            resolved = try TypicaWorkspaceBridge.resolveCustomTheme(json: customJson)
        } else {
            resolved = try TypicaWorkspaceBridge.resolveTheme(id: id)
        }
        let encoded = String(data: try JSONEncoder().encode(id), encoding: .utf8) ?? "\"\(id)\""
        _ = try bridge.setConfig(key: TypicaWorkspaceBridge.activeThemeConfigKey, valueJson: encoded)
        activeTheme = resolved
        syncStatus.outboxPending = try bridge.outboxPendingCount()
        lastError = nil
    }

    @discardableResult
    public func saveCustomTheme(id: String, json: String, activate: Bool = true) throws -> WorkspaceTheme {
        let resolved = try bridge.saveCustomThemeJSON(id: id, json: json, activate: activate)
        if activate {
            activeTheme = resolved
        }
        syncStatus.outboxPending = try bridge.outboxPendingCount()
        lastError = nil
        return resolved
    }

    public func setKeymapMode(_ mode: KeymapMode) throws {
        let encoded = String(data: try JSONEncoder().encode(mode.rawValue), encoding: .utf8) ?? "\"\(mode.rawValue)\""
        _ = try bridge.setConfig(key: TypicaWorkspaceBridge.keymapModeConfigKey, valueJson: encoded)
        keymapMode = mode
        syncStatus.outboxPending = try bridge.outboxPendingCount()
        lastError = nil
    }

    public func configureSync(_ config: WorkspaceSyncConfig) throws {
        try bridge.configureSync(config)
        syncStatus.isConfigured = true
        syncStatus.lastError = nil
    }

    public func clearSyncConfiguration() {
        try? bridge.configureSync(
            WorkspaceSyncConfig(
                baseUrl: "http://127.0.0.1:9",
                bearerToken: nil,
                deviceId: nil
            )
        )
        syncStatus.isConfigured = false
        syncStatus.lastError = nil
        resetAiStatusState()
    }

    public func recordSyncError(_ message: String) {
        syncStatus.lastError = message
    }

    public func triggerSync() async {
        if syncStatus.isSyncing {
            return
        }
        syncStatus.isSyncing = true
        syncStatus.lastError = nil
        defer { syncStatus.isSyncing = false }

        do {
            let report = try await syncExecutor()
            syncStatus.lastReport = report
            syncStatus.outboxPending = report.outboxPending
            syncStatus.lastSyncedSeq = report.lastSyncedSeq
            syncStatus.lastSyncedAt = Date()
            await refreshFromStorage()
        } catch {
            syncStatus.lastError = error.localizedDescription
            if let pending = try? bridge.outboxPendingCount() {
                syncStatus.outboxPending = pending
            }
        }
    }

    @discardableResult
    public func watchSyncOnce(
        maxEvents: UInt64? = nil,
        timeoutSecs: UInt64? = 15,
        pullOnly: Bool = false
    ) async -> WorkspaceWatchReport? {
        guard !isAppLocked, syncStatus.isConfigured, !syncStatus.isSyncing else {
            return nil
        }
        syncStatus.isSyncing = true
        syncStatus.lastError = nil
        defer { syncStatus.isSyncing = false }

        do {
            let report = try await watchExecutor(maxEvents, timeoutSecs, pullOnly)
            lastWatchReport = report
            syncStatus.lastSyncedSeq = report.lastSyncedSeq
            if let pending = try? bridge.outboxPendingCount() {
                syncStatus.outboxPending = pending
            }
            syncStatus.lastSyncedAt = Date()
            if report.pullsRun > 0 || report.pushesRun > 0 {
                await refreshFromStorage()
            }
            return report
        } catch {
            syncStatus.lastError = error.localizedDescription
            if let pending = try? bridge.outboxPendingCount() {
                syncStatus.outboxPending = pending
            }
            return nil
        }
    }

    private func completeAppUnlock() throws {
        resetPinRateLimitState()
        hasAuthenticatedPinGateThisSession = true
        isAppLocked = false
        let snapshot = try lockedSnapshot ?? bridge.loadColdStartSnapshot().snapshot
        lockedSnapshot = nil
        applySnapshot(snapshot, allowInitialPinGate: false)
        try reloadFilteredItems()
        if let activeId = selectedItemId {
            selectedItemDetail = try bridge.getItem(id: activeId)
        }
        lastError = nil
        notifySelectionUpdated()
    }

    private func applySnapshot(_ snapshot: WorkspaceColdStartSnapshot, allowInitialPinGate: Bool) {
        let wasUnlocked = vaultUnlocked
        activeTheme = bridge.resolveConfiguredActiveTheme(fallback: snapshot.theme)
        keymapMode = snapshot.keymapMode
        vaultConfigured = snapshot.vaultConfigured
        vaultUnlocked = snapshot.vaultUnlocked
        pinConfigured = snapshot.pinConfigured
        syncStatus.outboxPending = snapshot.outboxPending
        syncStatus.lastSyncedSeq = snapshot.lastSyncedSeq

        let shouldLock = snapshot.pinConfigured && (isAppLocked || !hasAuthenticatedPinGateThisSession)
        if shouldLock {
            isAppLocked = true
            lockedSnapshot = snapshot
            searchTask?.cancel()
            searchTask = nil
            searchGeneration &+= 1
            cancelGraphLoadInternal(resetSnapshot: true)
            folders = []
            tags = []
            items = []
            selectedItemId = nil
            selectedItemDetail = nil
            searchQuery = ""
            searchHits = []
            isSearching = false
            searchIsDegradedFallback = false
            searchUsedModeLabel = nil
            searchNotice = nil
            resetAiStatusState()
            return
        }

        isAppLocked = false
        lockedSnapshot = nil
        folders = snapshot.folders
        tags = snapshot.tags
        items = snapshot.recentItems

        if !snapshot.vaultUnlocked {
            if wasUnlocked {
                cancelGraphLoadInternal(resetSnapshot: false)
                searchTask?.cancel()
                searchTask = nil
                searchGeneration &+= 1
                isSearching = false
                searchQuery = ""
                searchHits = []
                searchIsDegradedFallback = false
                searchUsedModeLabel = nil
                searchNotice = nil
            } else if searchHits.contains(where: { $0.fromVault }) {
                searchHits.removeAll { $0.fromVault }
            }
            stripVaultNodesFromGraph()
        }

        if selectedItemId == nil {
            selectedItemId = snapshot.lastOpenItemId ?? snapshot.recentItems.first?.id
        }
        if let activeId = selectedItemId {
            if let last = snapshot.lastOpenItem, last.item.id == activeId {
                selectedItemDetail = last
            } else {
                selectedItemDetail = try? bridge.getItem(id: activeId)
            }
        }
    }

    private func notifyAppLocked() {
        observers.removeAll { $0.value == nil }
        let snapshotObservers = observers.compactMap(\.value)
        for observer in snapshotObservers {
            observer.workspaceStoreDidLockApp(self)
        }
    }

    private func notifySelectionUpdated() {
        observers.removeAll { $0.value == nil }
        let snapshotObservers = observers.compactMap(\.value)
        for observer in snapshotObservers {
            observer.workspaceStore(self, didUpdateSelection: selectedItemDetail, vaultUnlocked: vaultUnlocked)
        }
    }

    private func notifyCommittedItem(_ detail: WorkspaceItemDetail) {
        observers.removeAll { $0.value == nil }
        let snapshotObservers = observers.compactMap(\.value)
        for observer in snapshotObservers {
            observer.workspaceStore(self, didCommitItem: detail)
        }
    }

    private func notifyVaultLocked() {
        observers.removeAll { $0.value == nil }
        let snapshotObservers = observers.compactMap(\.value)
        for observer in snapshotObservers {
            observer.workspaceStoreDidLockVault(self)
        }
    }

    private func notifyFilterUpdated() {
        observers.removeAll { $0.value == nil }
        let snapshotObservers = observers.compactMap(\.value)
        for observer in snapshotObservers {
            observer.workspaceStore(self, didUpdateFilterSelectedFolderId: selectedFolderId)
        }
    }

    private func refreshSearchHitsIfActive() throws {
        let trimmed = searchQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            searchHits = []
            searchIsDegradedFallback = false
            searchUsedModeLabel = nil
            searchNotice = nil
            return
        }
        if searchMode == .localFts {
            searchHits = try bridge.search(query: trimmed, folderId: selectedFolderId)
            searchIsDegradedFallback = false
            searchUsedModeLabel = "local_fts"
            searchNotice = nil
            return
        }
        searchTask?.cancel()
        searchTask = Task { [weak self] in
            guard let self else { return }
            await self.performSearchAsync(self.searchQuery, mode: self.searchMode)
        }
    }

    private func cancelGraphLoadInternal(resetSnapshot: Bool) {
        graphTask?.cancel()
        graphTask = nil
        graphGeneration &+= 1
        isLoadingGraph = false
        resolvingGraphItemId = nil
        if resetSnapshot {
            graphSnapshot = WorkspaceGraphSnapshot()
            graphIsRemote = false
            graphIncludesVault = false
            graphNotice = nil
            graphError = nil
        }
    }

    private func loadLocalGraphFallback(
        folderId: String?,
        notice: String,
        generation: UInt64
    ) async {
        do {
            let local = try await localGraphExecutor(folderId, false)
            try Task.checkCancellation()
            guard graphGeneration == generation, !isAppLocked else {
                return
            }
            let safeSnapshot = (vaultUnlocked && bridge.isVaultUnlocked())
                ? local
                : stripVaultNodes(from: local)
            graphSnapshot = safeSnapshot
            graphIsRemote = false
            graphIncludesVault = false
            graphNotice = notice
            isLoadingGraph = false
        } catch is CancellationError {
            if graphGeneration == generation {
                isLoadingGraph = false
            }
        } catch {
            guard !Task.isCancelled, graphGeneration == generation, !isAppLocked else {
                if graphGeneration == generation {
                    isLoadingGraph = false
                }
                return
            }
            graphError = error.localizedDescription
            isLoadingGraph = false
        }
    }

    private func stripVaultNodes(from snapshot: WorkspaceGraphSnapshot) -> WorkspaceGraphSnapshot {
        let allowedNodes = snapshot.nodes.filter { node in
            !node.fromVault && !isItemIdVaultIsolated(node.id) && !isFolderVaultIsolated(node.folderId)
        }
        let allowedIds = Set(allowedNodes.map(\.id))
        let allowedEdges = snapshot.edges.filter { edge in
            allowedIds.contains(edge.source) && allowedIds.contains(edge.target)
        }
        return WorkspaceGraphSnapshot(nodes: allowedNodes, edges: allowedEdges)
    }

    private func stripVaultNodesFromGraph() {
        graphIncludesVault = false
        graphSnapshot = stripVaultNodes(from: graphSnapshot)
    }

    private func resetAiStatusState() {
        aiStatusGeneration &+= 1
        aiReindexGeneration &+= 1
        aiIndexStatus = nil
        isLoadingAiStatus = false
        isReindexingAi = false
        aiStatusMessage = nil
        aiStatusError = nil
    }

    private func reloadFilteredItems() throws {
        let displayLimit = 200
        if let tagName = selectedTagName {
            let pageSize: UInt32 = 200
            var offset: UInt32 = 0
            var matched: [WorkspaceItem] = []

            while matched.count < displayLimit {
                let page = try bridge.listItems(
                    WorkspaceItemFilter(limit: pageSize, offset: offset)
                )
                if page.isEmpty {
                    break
                }
                for item in page {
                    if let detail = try bridge.getItem(id: item.id),
                       detail.tags.contains(where: { $0.name == tagName }) {
                        matched.append(detail.item)
                        if matched.count >= displayLimit {
                            break
                        }
                    }
                }
                if page.count < Int(pageSize) {
                    break
                }
                offset += pageSize
            }

            items = matched
            return
        }

        items = try bridge.listItems(
            WorkspaceItemFilter(
                folderId: selectedFolderId,
                pinnedOnly: pinnedOnlyFilter,
                limit: UInt32(displayLimit)
            )
        )
    }

    private var pinRateLimitDefaultsKey: String {
        let digest = SHA256.hash(data: Data(bridge.localWorkspaceIdentifier.utf8))
        let hex = digest.map { String(format: "%02x", $0) }.joined()
        return "typica.pin_rate_limit.\(hex)"
    }

    private func loadPersistedPinRateLimitState() {
        guard let data = defaults.data(forKey: pinRateLimitDefaultsKey),
              let state = try? JSONDecoder().decode(PinRateLimitState.self, from: data) else {
            pinFailedAttempts = 0
            pinLockedUntil = nil
            return
        }
        pinFailedAttempts = max(0, state.failedAttempts)
        if let epoch = state.lockedUntilEpochSeconds {
            let date = Date(timeIntervalSince1970: epoch)
            pinLockedUntil = date > now() ? date : nil
        } else {
            pinLockedUntil = nil
        }
    }

    private func activePinLockoutDate(at currentNow: Date) -> Date? {
        if let pinLockedUntil, pinLockedUntil > currentNow {
            return pinLockedUntil
        }
        if let data = defaults.data(forKey: pinRateLimitDefaultsKey),
           let state = try? JSONDecoder().decode(PinRateLimitState.self, from: data),
           let epoch = state.lockedUntilEpochSeconds {
            let date = Date(timeIntervalSince1970: epoch)
            if date > currentNow {
                pinLockedUntil = date
                pinFailedAttempts = max(pinFailedAttempts, state.failedAttempts)
                return date
            }
        }
        pinLockedUntil = nil
        return nil
    }

    private func recordFailedPinAttempt(at currentNow: Date) {
        let nextAttempts = pinFailedAttempts + 1
        pinFailedAttempts = nextAttempts
        if nextAttempts >= Self.maxUnthrottledPinAttempts {
            let scheduleIndex = min(
                nextAttempts - Self.maxUnthrottledPinAttempts,
                Self.pinCooldownScheduleSeconds.count - 1
            )
            let cooldown = Self.pinCooldownScheduleSeconds[scheduleIndex]
            pinLockedUntil = currentNow.addingTimeInterval(cooldown)
        } else {
            pinLockedUntil = nil
        }
        persistPinRateLimitState()
    }

    private func persistPinRateLimitState() {
        let state = PinRateLimitState(
            failedAttempts: pinFailedAttempts,
            lockedUntilEpochSeconds: pinLockedUntil?.timeIntervalSince1970
        )
        if let data = try? JSONEncoder().encode(state) {
            defaults.set(data, forKey: pinRateLimitDefaultsKey)
        }
    }

    private func resetPinRateLimitState() {
        pinFailedAttempts = 0
        pinLockedUntil = nil
        defaults.removeObject(forKey: pinRateLimitDefaultsKey)
    }
}

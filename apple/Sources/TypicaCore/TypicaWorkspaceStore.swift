import CryptoKit
import Foundation
import Observation

private struct PinRateLimitState: Codable {
    var failedAttempts: Int
    var lockedUntilEpochSeconds: TimeInterval?
}

private struct KeymapApprovalRecord: Codable, Equatable {
    var revision: UInt64
    var payloadDigest: String
}

private struct PersistedKeymapApprovalState: Codable {
    var approved: KeymapApprovalRecord?
    var rejected: KeymapApprovalRecord?
    var approvedOverridesJson: String?
    var activeOverridesLocallyApproved: Bool = false
    var pendingLocalSavePayloadDigest: String?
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
    func workspaceStore(
        _ store: TypicaWorkspaceStore,
        prepareForRevisionRestoreOfItem itemId: String
    ) throws
    func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didUpdateKeymapMode mode: KeymapMode,
        overridesJson: String?
    )
    func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didDeleteItems itemIds: Set<String>,
        permanent: Bool
    )
    func workspaceStoreDidReloadItems(_ store: TypicaWorkspaceStore)
}

public extension TypicaWorkspaceStoreObserver {
    func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didUpdateSelection detail: WorkspaceItemDetail?,
        vaultUnlocked: Bool
    ) {}

    func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didCommitItem detail: WorkspaceItemDetail
    ) {}

    func workspaceStoreDidLockVault(_ store: TypicaWorkspaceStore) {}

    func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didUpdateFilterSelectedFolderId folderId: String?
    ) {}

    func workspaceStoreDidLockApp(_ store: TypicaWorkspaceStore) {}

    func workspaceStore(
        _ store: TypicaWorkspaceStore,
        prepareForRevisionRestoreOfItem itemId: String
    ) throws {}

    func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didUpdateKeymapMode mode: KeymapMode,
        overridesJson: String?
    ) {}

    func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didDeleteItems itemIds: Set<String>,
        permanent: Bool
    ) {}

    func workspaceStoreDidReloadItems(_ store: TypicaWorkspaceStore) {}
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
    public private(set) var deletedFolders: [WorkspaceFolder] = []
    public private(set) var deletedTags: [WorkspaceTag] = []
    public private(set) var selectedFolderId: String?
    public private(set) var selectedTagName: String?
    public private(set) var pinnedOnlyFilter: Bool = false
    public private(set) var trashOnlyFilter: Bool = false
    public private(set) var selectedItemId: String?
    public private(set) var selectedItemDetail: WorkspaceItemDetail?
    public private(set) var selectedItemRevisions: [WorkspaceItemRevision] = []
    public private(set) var isLoadingItemRevisions: Bool = false
    public private(set) var itemRevisionsError: String?
    public private(set) var isRestoringItemRevision: Bool = false
    public private(set) var activeTheme: WorkspaceTheme = .fallbackLight
    public private(set) var keymapMode: KeymapMode = .default
    public private(set) var keymapModeEntry: WorkspaceConfigEntry?
    public private(set) var keymapOverridesJson: String?
    public private(set) var keymapOverridesEntry: WorkspaceConfigEntry?
    public private(set) var pendingRemoteKeymapOverrides: PendingRemoteKeymapOverrides?
    public private(set) var isActiveKeymapOverridesLocallyApproved: Bool = false
    public private(set) var keymapConfigIsCachedFallback: Bool = false
    public private(set) var isLoadingKeymapConfig: Bool = false
    public private(set) var isSavingKeymapConfig: Bool = false
    public private(set) var keymapConfigStatusMessage: String?
    public private(set) var keymapConfigError: String?
    public private(set) var keymapConfigConflict: String?
    public private(set) var vaultConfigured: Bool = false
    public private(set) var vaultUnlocked: Bool = false
    public var isVaultUnlocked: Bool { vaultUnlocked }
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
    public private(set) var aiGlobalPolicy: WorkspaceAiGlobalPolicy = WorkspaceAiGlobalPolicy()
    public private(set) var aiGlobalPolicyIsCachedFallback: Bool = false
    public private(set) var isLoadingAiGlobalPolicy: Bool = false
    public private(set) var isUpdatingAiGlobalPolicy: Bool = false
    public private(set) var aiGlobalPolicyMessage: String?
    public private(set) var aiGlobalPolicyError: String?
    public private(set) var aiGlobalPolicyConflict: String?
    public private(set) var cachedConfigs: [WorkspaceConfigEntry] = []
    public private(set) var inspectedConfigEntry: WorkspaceConfigEntry?
    public private(set) var inspectedConfigIsCachedFallback: Bool = false
    public private(set) var isLoadingConfig: Bool = false
    public private(set) var isSavingConfig: Bool = false
    public private(set) var configStatusMessage: String?
    public private(set) var configError: String?
    public private(set) var configConflict: String?
    public private(set) var commands: [WorkspaceCommand] = []
    public var lastError: String?

    private var refreshTask: Task<Void, Never>?
    private var searchTask: Task<Void, Never>?
    private var graphTask: Task<Void, Never>?
    private var itemRevisionsTask: Task<Void, Never>?
    private var searchGeneration: UInt64 = 0
    private var graphGeneration: UInt64 = 0
    private var itemRevisionsGeneration: UInt64 = 0
    private var aiStatusGeneration: UInt64 = 0
    private var aiReindexGeneration: UInt64 = 0
    private var aiGlobalPolicyReadGeneration: UInt64 = 0
    private var aiGlobalPolicyWriteGeneration: UInt64 = 0
    private var aiGlobalPolicyWriteStateVersion: UInt64 = 0
    private var configReadGeneration: UInt64 = 0
    private var configWriteGeneration: UInt64 = 0
    private var configWriteStateVersion: UInt64 = 0
    private var keymapReadGeneration: UInt64 = 0
    private var keymapWriteGeneration: UInt64 = 0
    private var keymapWriteStateVersion: UInt64 = 0
    private var syncEndpointGeneration: UInt64 = 0
    private var vaultLockGeneration: UInt64 = 0
    private var configuredSyncEndpoint: String?
    private var hasAuthenticatedPinGateThisSession: Bool = false
    private var lockedSnapshot: WorkspaceColdStartSnapshot?
    private let defaults: UserDefaults
    private let now: () -> Date
    private let syncExecutor: @Sendable () async throws -> WorkspaceSyncReport
    private let watchExecutor: @Sendable (UInt64?, UInt64?, Bool) async throws -> WorkspaceWatchReport
    private let localGraphExecutor: @Sendable (String?, Bool) async throws -> WorkspaceGraphSnapshot
    private let aiStatusExecutor: @Sendable (String) async throws -> WorkspaceAiIndexStatus
    private let aiReindexExecutor: @Sendable (String) async throws -> WorkspaceAiReindexResult
    private let aiGlobalPolicyFetchExecutor: @Sendable () async throws -> WorkspaceAiGlobalPolicy
    private let aiGlobalPolicyUpdateExecutor: @Sendable (Bool, UInt64?) async throws -> WorkspaceAiGlobalPolicy
    private let remoteConfigFetchExecutor: @Sendable (String) async throws -> WorkspaceConfigEntry?
    private let remoteConfigPutExecutor: @Sendable (String, String, UInt64?) async throws -> WorkspaceConfigEntry
    private let itemRevisionsExecutor: @Sendable (String) async throws -> [WorkspaceItemRevision]
    private let exportItemExecutor: @Sendable (String, WorkspaceExportFormat) async throws -> WorkspaceExportedItem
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
        aiReindexExecutor: (@Sendable (String) async throws -> WorkspaceAiReindexResult)? = nil,
        aiGlobalPolicyFetchExecutor: (@Sendable () async throws -> WorkspaceAiGlobalPolicy)? = nil,
        aiGlobalPolicyUpdateExecutor: (@Sendable (Bool, UInt64?) async throws -> WorkspaceAiGlobalPolicy)? = nil,
        remoteConfigFetchExecutor: (@Sendable (String) async throws -> WorkspaceConfigEntry?)? = nil,
        remoteConfigPutExecutor: (@Sendable (String, String, UInt64?) async throws -> WorkspaceConfigEntry)? = nil,
        itemRevisionsExecutor: (@Sendable (String) async throws -> [WorkspaceItemRevision])? = nil,
        exportItemExecutor: (@Sendable (String, WorkspaceExportFormat) async throws -> WorkspaceExportedItem)? = nil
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
        self.aiGlobalPolicyFetchExecutor = aiGlobalPolicyFetchExecutor ?? {
            try await bridge.getAiGlobalEnabledAsync()
        }
        self.aiGlobalPolicyUpdateExecutor = aiGlobalPolicyUpdateExecutor ?? { enabled, baseRevision in
            try await bridge.setAiGlobalEnabledAsync(enabled, baseRevision: baseRevision)
        }
        self.remoteConfigFetchExecutor = remoteConfigFetchExecutor ?? { key in
            try await bridge.getRemoteConfigAsync(key: key)
        }
        self.remoteConfigPutExecutor = remoteConfigPutExecutor ?? { key, valueJson, baseRevision in
            try await bridge.putRemoteConfigAsync(
                key: key,
                valueJson: valueJson,
                baseRevision: baseRevision
            )
        }
        self.itemRevisionsExecutor = itemRevisionsExecutor ?? { itemId in
            try await bridge.listItemRevisionsAsync(itemId: itemId)
        }
        self.exportItemExecutor = exportItemExecutor ?? { id, format in
            try await bridge.exportItemAsync(id: id, format: format)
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
            resetItemRevisionsState()
            notifyAppLocked()
        } else {
            scheduleItemRevisionsLoad(for: selectedItemDetail)
            notifySelectionUpdated()
            notifyKeymapUpdated()
        }
    }

    public func refreshFromStorage(recentLimit: UInt32 = 50) async {
        do {
            let wasUnlocked = vaultUnlocked
            let snapshot = try await bridge.backgroundSnapshot(recentLimit: recentLimit)
            applySnapshot(snapshot, allowInitialPinGate: false)
            if isAppLocked {
                resetItemRevisionsState()
                syncStatus.lastRefreshedAt = Date()
                lastError = nil
                return
            }
            try reloadFilteredItems()
            if let currentId = selectedItemId {
                selectedItemDetail = try bridge.getItem(id: currentId)
                if selectedItemDetail == nil || (selectedItemDetail?.item.deletedAt != nil && !trashOnlyFilter) {
                    selectedItemId = nil
                    selectedItemDetail = nil
                    resetItemRevisionsState()
                    try? bridge.setLastOpenItemId(nil)
                }
            } else {
                selectedItemDetail = nil
            }
            scheduleItemRevisionsLoad(for: selectedItemDetail)
            syncStatus.lastRefreshedAt = Date()
            lastError = nil
            if wasUnlocked && !vaultUnlocked {
                notifyVaultLocked()
            } else {
                notifySelectionUpdated()
            }
            notifyItemsReloaded()
            notifyKeymapUpdated()
        } catch {
            lastError = error.localizedDescription
        }
    }

    #if os(macOS)
    public func refreshAfterLocalIngestion() {
        guard !isAppLocked else { return }
        do {
            syncStatus.outboxPending = try bridge.outboxPendingCount()
            tags = try bridge.listTags()
            try reloadFilteredItems()
            try refreshSearchHitsIfActive()
            notifyItemsReloaded()
        } catch {
            lastError = error.localizedDescription
        }
    }
    #endif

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
        trashOnlyFilter = false
        do {
            try reloadFilteredItems()
            try refreshSearchHitsIfActive()
            lastError = nil
        } catch {
            lastError = error.localizedDescription
        }
        clearTrashedSelectionIfOutsideTrash()
        notifyFilterUpdated()
        notifyItemsReloaded()
    }

    public func selectTag(_ tagName: String?) {
        guard !isAppLocked else {
            return
        }
        selectedTagName = tagName
        selectedFolderId = nil
        pinnedOnlyFilter = false
        trashOnlyFilter = false
        do {
            try reloadFilteredItems()
            lastError = nil
        } catch {
            lastError = error.localizedDescription
        }
        clearTrashedSelectionIfOutsideTrash()
        notifyFilterUpdated()
        notifyItemsReloaded()
    }

    public func selectPinnedFilter() {
        guard !isAppLocked else {
            return
        }
        pinnedOnlyFilter = true
        trashOnlyFilter = false
        selectedFolderId = nil
        selectedTagName = nil
        do {
            try reloadFilteredItems()
            lastError = nil
        } catch {
            lastError = error.localizedDescription
        }
        clearTrashedSelectionIfOutsideTrash()
        notifyFilterUpdated()
        notifyItemsReloaded()
    }

    public func selectTrashFilter() {
        guard !isAppLocked else {
            return
        }
        trashOnlyFilter = true
        pinnedOnlyFilter = false
        selectedFolderId = nil
        selectedTagName = nil
        clearSearchState()
        do {
            try reloadFilteredItems()
            lastError = nil
        } catch {
            lastError = error.localizedDescription
        }
        notifyFilterUpdated()
        notifyItemsReloaded()
    }

    public func selectItem(_ itemId: String?) {
        guard !isAppLocked else {
            return
        }
        do {
            let detail: WorkspaceItemDetail?
            if let itemId {
                detail = try bridge.getItem(id: itemId)
                guard detail != nil else {
                    lastError = WorkspaceError.notFound("Item not found").localizedDescription
                    return
                }
            } else {
                detail = nil
            }
            try bridge.setLastOpenItemId(itemId)
            selectedItemId = itemId
            selectedItemDetail = detail
            resetAiStatusState()
            scheduleItemRevisionsLoad(for: detail)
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
            scheduleItemRevisionsLoad(for: created)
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
        folderId: String? = nil,
        clearFolder: Bool = false,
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
                    folderId: folderId,
                    clearFolder: clearFolder,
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
            scheduleItemRevisionsLoad(for: updated)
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

    @discardableResult
    public func addTagToSelectedItem(
        _ rawTagName: String,
        titleDraft: String? = nil,
        contentDraft: String? = nil,
        baseRevision: UInt64? = nil
    ) throws -> WorkspaceItemDetail? {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        guard let current = selectedItemDetail else {
            return nil
        }
        let trimmed = rawTagName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return current
        }
        var nextTags = current.tags.map(\.name)
        if !nextTags.contains(where: { $0.caseInsensitiveCompare(trimmed) == .orderedSame }) {
            nextTags.append(trimmed)
        }
        return try updateSelectedItem(
            title: titleDraft,
            content: contentDraft,
            tagNames: nextTags,
            baseRevision: baseRevision ?? current.item.revision
        )
    }

    @discardableResult
    public func removeTagFromSelectedItem(
        _ tagName: String,
        titleDraft: String? = nil,
        contentDraft: String? = nil,
        baseRevision: UInt64? = nil
    ) throws -> WorkspaceItemDetail? {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        guard let current = selectedItemDetail else {
            return nil
        }
        let nextTags = current.tags.map(\.name).filter {
            $0.caseInsensitiveCompare(tagName) != .orderedSame
        }
        return try updateSelectedItem(
            title: titleDraft,
            content: contentDraft,
            tagNames: nextTags,
            baseRevision: baseRevision ?? current.item.revision
        )
    }

    @discardableResult
    public func moveSelectedItem(
        toFolderId folderId: String?,
        titleDraft: String? = nil,
        contentDraft: String? = nil,
        baseRevision: UInt64? = nil
    ) throws -> WorkspaceItemDetail? {
        try updateSelectedItem(
            title: titleDraft,
            content: contentDraft,
            folderId: folderId,
            clearFolder: folderId == nil,
            baseRevision: baseRevision
        )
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
                resetItemRevisionsState()
                try? bridge.setLastOpenItemId(nil)
            }
            try reloadFilteredItems()
            syncStatus.outboxPending = try bridge.outboxPendingCount()
            lastError = nil
            notifyDeletedItems([id], permanent: permanent)
            if deletedSelected {
                notifySelectionUpdated()
            }
        } catch {
            lastError = error.localizedDescription
            throw error
        }
    }

    private func validateExportRequest(id: String) throws -> (trimmedId: String, vaultIsolated: Bool) {
        if isAppLocked {
            let error = WorkspaceError.auth("Workspace is locked")
            lastError = error.localizedDescription
            throw error
        }
        let trimmedId = id.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedId.isEmpty else {
            let error = WorkspaceError.invalidInput("Item id must not be empty")
            lastError = error.localizedDescription
            throw error
        }
        let knownItem: WorkspaceItem? = if selectedItemDetail?.item.id == trimmedId {
            selectedItemDetail?.item
        } else if let cached = items.first(where: { $0.id == trimmedId }) {
            cached
        } else {
            (try? bridge.getItem(id: trimmedId))?.item
        }
        let vaultIsolated = knownItem.map { isItemVaultIsolated($0) } ?? false
        if let knownItem,
           knownItem.decryptionLocked
            || (vaultIsolated && !(vaultUnlocked && bridge.isVaultUnlocked())) {
            let error = WorkspaceError.vaultLocked("Unlock Privacy Vault before exporting this item.")
            lastError = error.localizedDescription
            throw error
        }
        return (trimmedId, vaultIsolated)
    }

    private func resolveSelectedExportItemId() throws -> String {
        if isAppLocked {
            let error = WorkspaceError.auth("Workspace is locked")
            lastError = error.localizedDescription
            throw error
        }
        guard let itemId = selectedItemDetail?.item.id ?? selectedItemId else {
            let error = WorkspaceError.notFound("No item selected")
            lastError = error.localizedDescription
            throw error
        }
        return itemId
    }

    public func exportItem(
        id: String,
        format: WorkspaceExportFormat
    ) throws -> WorkspaceExportedItem {
        let (trimmedId, _) = try validateExportRequest(id: id)
        do {
            let exported = try bridge.exportItem(id: trimmedId, format: format)
            lastError = nil
            return exported
        } catch {
            lastError = error.localizedDescription
            throw error
        }
    }

    public func exportItemAsync(
        id: String,
        format: WorkspaceExportFormat
    ) async throws -> WorkspaceExportedItem {
        let (trimmedId, vaultIsolated) = try validateExportRequest(id: id)
        do {
            let exported = try await exportItemExecutor(trimmedId, format)
            try Task.checkCancellation()
            if isAppLocked {
                let error = WorkspaceError.auth("Workspace is locked")
                lastError = error.localizedDescription
                throw error
            }
            if vaultIsolated && !(vaultUnlocked && bridge.isVaultUnlocked()) {
                let error = WorkspaceError.vaultLocked("Unlock Privacy Vault before exporting this item.")
                lastError = error.localizedDescription
                throw error
            }
            lastError = nil
            return exported
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            lastError = error.localizedDescription
            throw error
        }
    }

    public func exportSelectedItem(format: WorkspaceExportFormat) throws -> WorkspaceExportedItem {
        let itemId = try resolveSelectedExportItemId()
        return try exportItem(id: itemId, format: format)
    }

    public func exportSelectedItemAsync(format: WorkspaceExportFormat) async throws -> WorkspaceExportedItem {
        let itemId = try resolveSelectedExportItemId()
        return try await exportItemAsync(id: itemId, format: format)
    }

    @discardableResult
    public func restoreTrashedItem(id: String) throws -> WorkspaceItemDetail? {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        let revisions = try bridge.listItemRevisions(itemId: id)
        guard let targetRev = revisions.first?.revision else {
            let err = WorkspaceError.notFound("No revision available to restore item")
            lastError = err.localizedDescription
            throw err
        }
        return try restoreItemRevision(itemId: id, revision: targetRev)
    }

    public func purgeTrash() throws {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        do {
            let trashedItems = try fetchTrashedItems(limit: Int.max)
            var clearedSelection = false
            var purgedItemIds: Set<String> = []
            for item in trashedItems {
                try bridge.deleteItem(id: item.id, permanent: true)
                purgedItemIds.insert(item.id)
                if selectedItemId == item.id {
                    selectedItemId = nil
                    selectedItemDetail = nil
                    resetItemRevisionsState()
                    try? bridge.setLastOpenItemId(nil)
                    clearedSelection = true
                }
            }
            let trashedFolders = try bridge.listFolders(includeDeleted: true).filter { $0.deletedAt != nil }
            for folder in trashedFolders {
                try bridge.deleteFolder(id: folder.id, permanent: true)
            }
            let trashedTags = try bridge.listTags(includeDeleted: true).filter { $0.deletedAt != nil }
            for tag in trashedTags {
                try bridge.deleteTag(id: tag.id, permanent: true)
            }
            folders = try bridge.listFolders()
            tags = try bridge.listTags()
            try reloadFilteredItems()
            syncStatus.outboxPending = try bridge.outboxPendingCount()
            lastError = nil
            notifyDeletedItems(purgedItemIds, permanent: true)
            if clearedSelection {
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
    public func updateFolder(
        id: String,
        patch: WorkspaceFolderPatch
    ) throws -> WorkspaceFolder {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        do {
            let updated = try bridge.updateFolder(id: id, patch: patch)
            folders = try bridge.listFolders()
            try reloadFilteredItems()
            if let currentId = selectedItemId {
                selectedItemDetail = try bridge.getItem(id: currentId)
            }
            syncStatus.outboxPending = try bridge.outboxPendingCount()
            lastError = nil
            notifySelectionUpdated()
            notifyItemsReloaded()
            return updated
        } catch {
            lastError = error.localizedDescription
            throw error
        }
    }

    public func deleteFolder(id: String, permanent: Bool = false) throws {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        do {
            try bridge.deleteFolder(id: id, permanent: permanent)
            folders = try bridge.listFolders()
            let clearedFolder = selectedFolderId == id
            if clearedFolder {
                selectedFolderId = nil
            }
            try reloadFilteredItems()
            if let currentId = selectedItemId {
                selectedItemDetail = try bridge.getItem(id: currentId)
            }
            syncStatus.outboxPending = try bridge.outboxPendingCount()
            lastError = nil
            if clearedFolder {
                notifyFilterUpdated()
            }
            notifySelectionUpdated()
            notifyItemsReloaded()
        } catch {
            lastError = error.localizedDescription
            throw error
        }
    }

    public func descendantFolderIds(of folderId: String) -> Set<String> {
        var visited: Set<String> = [folderId]
        var queue: [String] = [folderId]
        while let cur = queue.popLast() {
            for folder in folders where folder.parentId == cur {
                if visited.insert(folder.id).inserted {
                    queue.append(folder.id)
                }
            }
        }
        return visited
    }

    public func validParentFolders(forFolderId folderId: String) -> [WorkspaceFolder] {
        let excluded = descendantFolderIds(of: folderId)
        return folders.filter { !excluded.contains($0.id) }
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

    public func deleteTag(id: String, permanent: Bool = false) throws {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        let targetName = tags.first(where: { $0.id == id })?.name
        do {
            try bridge.deleteTag(id: id, permanent: permanent)
            tags = try bridge.listTags()
            let clearedTagFilter = targetName != nil && selectedTagName == targetName
            if clearedTagFilter {
                selectedTagName = nil
            }
            try reloadFilteredItems()
            if let currentId = selectedItemId {
                selectedItemDetail = try bridge.getItem(id: currentId)
            }
            syncStatus.outboxPending = try bridge.outboxPendingCount()
            lastError = nil
            if clearedTagFilter {
                notifyFilterUpdated()
            }
            notifySelectionUpdated()
            notifyItemsReloaded()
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

    public func getCachedConfig(key: String) throws -> WorkspaceConfigEntry? {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        return try bridge.getCachedConfig(key: key)
    }

    public func getCachedConfigAsync(key: String) async throws -> WorkspaceConfigEntry? {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        let entry = try await bridge.getCachedConfigAsync(key: key)
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        return entry
    }

    public func listCachedConfigs(prefix: String? = nil) throws -> [WorkspaceConfigEntry] {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        let entries = try bridge.listCachedConfigs(prefix: prefix)
        if prefix == nil {
            cachedConfigs = entries
        }
        return entries
    }

    public func listCachedConfigsAsync(prefix: String? = nil) async throws -> [WorkspaceConfigEntry] {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        let entries = try await bridge.listCachedConfigsAsync(prefix: prefix)
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        if prefix == nil {
            cachedConfigs = entries
        }
        return entries
    }

    public func getCachedAiGlobalEnabled() throws -> WorkspaceAiGlobalPolicy {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        let policy = try bridge.getCachedAiGlobalEnabled()
        aiGlobalPolicy = policy
        aiGlobalPolicyIsCachedFallback = policy.configured
        refreshCachedConfigsQuietly()
        return policy
    }

    public func getCachedAiGlobalEnabledAsync() async throws -> WorkspaceAiGlobalPolicy {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        let policy = try await bridge.getCachedAiGlobalEnabledAsync()
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        aiGlobalPolicy = policy
        aiGlobalPolicyIsCachedFallback = policy.configured
        refreshCachedConfigsQuietly()
        return policy
    }

    @discardableResult
    public func setLocalAiGlobalEnabled(
        _ enabled: Bool,
        baseRevision: UInt64? = nil
    ) throws -> WorkspaceAiGlobalPolicy {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        aiGlobalPolicyWriteGeneration &+= 1
        aiGlobalPolicyWriteStateVersion &+= 1
        isUpdatingAiGlobalPolicy = false
        aiGlobalPolicyConflict = nil
        aiGlobalPolicyError = nil
        aiGlobalPolicyMessage = nil
        do {
            let policy = try bridge.setLocalAiGlobalEnabled(enabled, baseRevision: baseRevision)
            aiGlobalPolicyWriteStateVersion &+= 1
            aiGlobalPolicy = policy
            aiGlobalPolicyIsCachedFallback = true
            aiGlobalPolicyMessage = "Saved AI policy locally (pending sync)."
            refreshCachedConfigsQuietly()
            if let pending = try? bridge.outboxPendingCount() {
                syncStatus.outboxPending = pending
            }
            lastError = nil
            return policy
        } catch let error as WorkspaceError {
            aiGlobalPolicyWriteStateVersion &+= 1
            if case .conflict(let message) = error {
                aiGlobalPolicyConflict = message
                aiGlobalPolicyError = message
            } else {
                aiGlobalPolicyError = error.localizedDescription
            }
            lastError = error.localizedDescription
            throw error
        } catch {
            aiGlobalPolicyWriteStateVersion &+= 1
            aiGlobalPolicyError = error.localizedDescription
            lastError = error.localizedDescription
            throw error
        }
    }

    @discardableResult
    public func setLocalAiGlobalEnabledAsync(
        _ enabled: Bool,
        baseRevision: UInt64? = nil
    ) async throws -> WorkspaceAiGlobalPolicy {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        aiGlobalPolicyWriteGeneration &+= 1
        let writeGen = aiGlobalPolicyWriteGeneration
        aiGlobalPolicyWriteStateVersion &+= 1
        isUpdatingAiGlobalPolicy = false
        let endpointGen = syncEndpointGeneration
        aiGlobalPolicyConflict = nil
        aiGlobalPolicyError = nil
        aiGlobalPolicyMessage = nil
        do {
            let policy = try await bridge.setLocalAiGlobalEnabledAsync(enabled, baseRevision: baseRevision)
            if isAppLocked {
                throw WorkspaceError.auth("Workspace is locked")
            }
            if aiGlobalPolicyWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                aiGlobalPolicyWriteStateVersion &+= 1
                aiGlobalPolicy = policy
                aiGlobalPolicyIsCachedFallback = true
                aiGlobalPolicyMessage = "Saved AI policy locally (pending sync)."
                refreshCachedConfigsQuietly()
                if let pending = try? bridge.outboxPendingCount() {
                    syncStatus.outboxPending = pending
                }
                lastError = nil
            }
            return policy
        } catch let error as WorkspaceError {
            if !isAppLocked && aiGlobalPolicyWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                aiGlobalPolicyWriteStateVersion &+= 1
                if case .conflict(let message) = error {
                    aiGlobalPolicyConflict = message
                    aiGlobalPolicyError = message
                } else {
                    aiGlobalPolicyError = error.localizedDescription
                }
                lastError = error.localizedDescription
            }
            throw error
        } catch {
            if !isAppLocked && aiGlobalPolicyWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                aiGlobalPolicyWriteStateVersion &+= 1
                aiGlobalPolicyError = error.localizedDescription
                lastError = error.localizedDescription
            }
            throw error
        }
    }

    @discardableResult
    public func getRemoteConfig(key: String) async -> WorkspaceConfigEntry? {
        guard !isAppLocked else {
            return nil
        }
        let trimmed = key.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed.count <= 128 else {
            configError = "Config key must be between 1 and 128 characters."
            return nil
        }
        configReadGeneration &+= 1
        let readGen = configReadGeneration
        let writeStateAtStart = configWriteStateVersion
        let aiWriteStateAtStart = aiGlobalPolicyWriteStateVersion
        let endpointGen = syncEndpointGeneration
        if !isSavingConfig {
            configError = nil
            configConflict = nil
            configStatusMessage = nil
        }

        guard syncStatus.isConfigured else {
            return loadCachedConfigFallback(
                key: trimmed,
                noticePrefix: "Sync not configured",
                readGeneration: readGen,
                writeStateAtStart: writeStateAtStart,
                endpointGeneration: endpointGen
            )
        }

        isLoadingConfig = true
        do {
            let entry = try await remoteConfigFetchExecutor(trimmed)
            if configReadGeneration == readGen && syncEndpointGeneration == endpointGen {
                isLoadingConfig = false
            }
            guard configReadGeneration == readGen,
                  configWriteStateVersion == writeStateAtStart,
                  !isSavingConfig,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return nil
            }
            inspectedConfigEntry = entry
            inspectedConfigIsCachedFallback = false
            configStatusMessage = entry == nil
                ? "Config key '\(trimmed)' is not set on server."
                : "Loaded '\(trimmed)' (rev \(entry!.revision))."
            refreshCachedConfigsQuietly()
            if trimmed == TypicaWorkspaceBridge.aiGlobalEnabledConfigKey,
               aiGlobalPolicyWriteStateVersion == aiWriteStateAtStart,
               !isUpdatingAiGlobalPolicy {
                syncAiPolicyFromLocalCache(isCachedFallback: false)
            }
            if trimmed == TypicaWorkspaceBridge.keymapModeRemoteConfigKey
                || trimmed == TypicaWorkspaceBridge.keymapModeConfigKey {
                keymapMode = bridge.resolveConfiguredKeymapMode(fallback: keymapMode)
                keymapModeEntry = try? bridge.getCachedConfig(key: TypicaWorkspaceBridge.keymapModeRemoteConfigKey)
                keymapConfigIsCachedFallback = false
                notifyKeymapUpdated()
            } else if trimmed == TypicaWorkspaceBridge.keymapOverridesConfigKey {
                keymapMode = bridge.resolveConfiguredKeymapMode(fallback: keymapMode)
                keymapModeEntry = try? bridge.getCachedConfig(key: TypicaWorkspaceBridge.keymapModeRemoteConfigKey)
                let candidate = entry ?? (try? bridge.getCachedConfig(key: TypicaWorkspaceBridge.keymapOverridesConfigKey))
                applyKeymapOverridesEntry(candidate, isLocalSave: false)
                keymapConfigIsCachedFallback = false
                notifyKeymapUpdated()
            }
            return entry
        } catch is CancellationError {
            if configReadGeneration == readGen && syncEndpointGeneration == endpointGen {
                isLoadingConfig = false
            }
            return nil
        } catch let error as WorkspaceError {
            if configReadGeneration == readGen && syncEndpointGeneration == endpointGen {
                isLoadingConfig = false
            }
            guard configReadGeneration == readGen,
                  configWriteStateVersion == writeStateAtStart,
                  !isSavingConfig,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return nil
            }
            switch error {
            case .auth(let message), .invalidInput(let message):
                configError = message
                return nil
            case .conflict(let message):
                configConflict = message
                configError = message
                return nil
            default:
                return loadCachedConfigFallback(
                    key: trimmed,
                    noticePrefix: "Remote config unavailable",
                    readGeneration: readGen,
                    writeStateAtStart: writeStateAtStart,
                    endpointGeneration: endpointGen
                )
            }
        } catch {
            if configReadGeneration == readGen && syncEndpointGeneration == endpointGen {
                isLoadingConfig = false
            }
            guard configReadGeneration == readGen,
                  configWriteStateVersion == writeStateAtStart,
                  !isSavingConfig,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return nil
            }
            return loadCachedConfigFallback(
                key: trimmed,
                noticePrefix: "Remote config unavailable",
                readGeneration: readGen,
                writeStateAtStart: writeStateAtStart,
                endpointGeneration: endpointGen
            )
        }
    }

    @discardableResult
    public func putRemoteConfig(
        key: String,
        valueJson: String,
        baseRevision: UInt64? = nil
    ) async -> WorkspaceConfigEntry? {
        guard !isAppLocked else {
            return nil
        }
        let trimmed = key.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed.count <= 128 else {
            configError = "Config key must be between 1 and 128 characters."
            return nil
        }
        configWriteGeneration &+= 1
        let writeGen = configWriteGeneration
        configWriteStateVersion &+= 1
        let endpointGen = syncEndpointGeneration
        configError = nil
        configConflict = nil
        configStatusMessage = nil

        guard syncStatus.isConfigured else {
            isSavingConfig = false
            configError = "Sync not configured — connect to a server to update remote config."
            return nil
        }

        isSavingConfig = true
        do {
            let entry = try await remoteConfigPutExecutor(trimmed, valueJson, baseRevision)
            if configWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                isSavingConfig = false
            }
            guard configWriteGeneration == writeGen,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return nil
            }
            configWriteStateVersion &+= 1
            inspectedConfigEntry = entry
            inspectedConfigIsCachedFallback = false
            configConflict = nil
            configError = nil
            configStatusMessage = "Saved '\(entry.key)' (rev \(entry.revision))."
            refreshCachedConfigsQuietly()
            if entry.key == TypicaWorkspaceBridge.aiGlobalEnabledConfigKey {
                aiGlobalPolicyWriteStateVersion &+= 1
                syncAiPolicyFromLocalCache(isCachedFallback: false)
                aiGlobalPolicyConflict = nil
                aiGlobalPolicyError = nil
            }
            if entry.key == TypicaWorkspaceBridge.keymapModeRemoteConfigKey
                || entry.key == TypicaWorkspaceBridge.keymapModeConfigKey {
                keymapWriteStateVersion &+= 1
                keymapMode = bridge.resolveConfiguredKeymapMode(fallback: keymapMode)
                keymapModeEntry = try? bridge.getCachedConfig(key: TypicaWorkspaceBridge.keymapModeRemoteConfigKey)
                keymapConfigIsCachedFallback = false
                keymapConfigConflict = nil
                keymapConfigError = nil
                notifyKeymapUpdated()
            } else if entry.key == TypicaWorkspaceBridge.keymapOverridesConfigKey {
                keymapWriteStateVersion &+= 1
                keymapMode = bridge.resolveConfiguredKeymapMode(fallback: keymapMode)
                keymapModeEntry = try? bridge.getCachedConfig(key: TypicaWorkspaceBridge.keymapModeRemoteConfigKey)
                let isValidOverrides = (try? TypicaWorkspaceBridge.validateKeymapOverridesJSON(entry.valueJson)) != nil
                applyKeymapOverridesEntry(entry, isLocalSave: isValidOverrides)
                keymapConfigIsCachedFallback = false
                keymapConfigConflict = nil
                keymapConfigError = nil
                notifyKeymapUpdated()
            }
            return entry
        } catch is CancellationError {
            if configWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                isSavingConfig = false
            }
            return nil
        } catch let error as WorkspaceError {
            if configWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                isSavingConfig = false
            }
            guard configWriteGeneration == writeGen,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return nil
            }
            configWriteStateVersion &+= 1
            if case .conflict(let message) = error {
                configConflict = message
                configError = message
            } else {
                configError = error.localizedDescription
            }
            return nil
        } catch {
            if configWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                isSavingConfig = false
            }
            guard configWriteGeneration == writeGen,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return nil
            }
            configWriteStateVersion &+= 1
            configError = error.localizedDescription
            return nil
        }
    }

    @discardableResult
    public func getAiGlobalEnabled() async -> WorkspaceAiGlobalPolicy {
        guard !isAppLocked else {
            return WorkspaceAiGlobalPolicy()
        }
        aiGlobalPolicyReadGeneration &+= 1
        let readGen = aiGlobalPolicyReadGeneration
        let writeStateAtStart = aiGlobalPolicyWriteStateVersion
        let endpointGen = syncEndpointGeneration
        if !isUpdatingAiGlobalPolicy {
            aiGlobalPolicyError = nil
            aiGlobalPolicyConflict = nil
            aiGlobalPolicyMessage = nil
        }

        guard syncStatus.isConfigured else {
            return loadCachedAiPolicyFallback(
                notice: "Sync not configured — using cached AI policy.",
                readGeneration: readGen,
                writeStateAtStart: writeStateAtStart,
                endpointGeneration: endpointGen
            )
        }

        isLoadingAiGlobalPolicy = true
        do {
            let policy = try await aiGlobalPolicyFetchExecutor()
            if aiGlobalPolicyReadGeneration == readGen && syncEndpointGeneration == endpointGen {
                isLoadingAiGlobalPolicy = false
            }
            guard aiGlobalPolicyReadGeneration == readGen,
                  aiGlobalPolicyWriteStateVersion == writeStateAtStart,
                  !isUpdatingAiGlobalPolicy,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return aiGlobalPolicy
            }
            aiGlobalPolicy = policy
            aiGlobalPolicyIsCachedFallback = false
            aiGlobalPolicyError = nil
            aiGlobalPolicyConflict = nil
            aiGlobalPolicyMessage = nil
            refreshCachedConfigsQuietly()
            return policy
        } catch is CancellationError {
            if aiGlobalPolicyReadGeneration == readGen && syncEndpointGeneration == endpointGen {
                isLoadingAiGlobalPolicy = false
            }
            return aiGlobalPolicy
        } catch let error as WorkspaceError {
            if aiGlobalPolicyReadGeneration == readGen && syncEndpointGeneration == endpointGen {
                isLoadingAiGlobalPolicy = false
            }
            guard aiGlobalPolicyReadGeneration == readGen,
                  aiGlobalPolicyWriteStateVersion == writeStateAtStart,
                  !isUpdatingAiGlobalPolicy,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return aiGlobalPolicy
            }
            switch error {
            case .auth(let message), .invalidInput(let message):
                aiGlobalPolicyError = message
                return aiGlobalPolicy
            case .conflict(let message):
                aiGlobalPolicyConflict = message
                aiGlobalPolicyError = message
                return aiGlobalPolicy
            default:
                return loadCachedAiPolicyFallback(
                    notice: "Remote AI policy unavailable — using cached local policy.",
                    readGeneration: readGen,
                    writeStateAtStart: writeStateAtStart,
                    endpointGeneration: endpointGen
                )
            }
        } catch {
            if aiGlobalPolicyReadGeneration == readGen && syncEndpointGeneration == endpointGen {
                isLoadingAiGlobalPolicy = false
            }
            guard aiGlobalPolicyReadGeneration == readGen,
                  aiGlobalPolicyWriteStateVersion == writeStateAtStart,
                  !isUpdatingAiGlobalPolicy,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return aiGlobalPolicy
            }
            return loadCachedAiPolicyFallback(
                notice: "Remote AI policy unavailable — using cached local policy.",
                readGeneration: readGen,
                writeStateAtStart: writeStateAtStart,
                endpointGeneration: endpointGen
            )
        }
    }

    @discardableResult
    public func setAiGlobalEnabled(
        _ enabled: Bool,
        baseRevision: UInt64? = nil
    ) async -> WorkspaceAiGlobalPolicy? {
        guard !isAppLocked else {
            return nil
        }
        aiGlobalPolicyWriteGeneration &+= 1
        let writeGen = aiGlobalPolicyWriteGeneration
        aiGlobalPolicyWriteStateVersion &+= 1
        let endpointGen = syncEndpointGeneration
        aiGlobalPolicyError = nil
        aiGlobalPolicyConflict = nil
        aiGlobalPolicyMessage = nil

        guard syncStatus.isConfigured else {
            isUpdatingAiGlobalPolicy = false
            do {
                let policy = try bridge.setLocalAiGlobalEnabled(
                    enabled,
                    baseRevision: baseRevision
                )
                guard aiGlobalPolicyWriteGeneration == writeGen,
                      syncEndpointGeneration == endpointGen,
                      !isAppLocked else {
                    return nil
                }
                aiGlobalPolicyWriteStateVersion &+= 1
                aiGlobalPolicy = policy
                aiGlobalPolicyIsCachedFallback = true
                aiGlobalPolicyMessage = "Saved AI policy locally (pending sync)."
                refreshCachedConfigsQuietly()
                if let pending = try? bridge.outboxPendingCount() {
                    syncStatus.outboxPending = pending
                }
                return policy
            } catch let error as WorkspaceError {
                guard aiGlobalPolicyWriteGeneration == writeGen,
                      syncEndpointGeneration == endpointGen,
                      !isAppLocked else {
                    return nil
                }
                aiGlobalPolicyWriteStateVersion &+= 1
                if case .conflict(let message) = error {
                    aiGlobalPolicyConflict = message
                    aiGlobalPolicyError = message
                } else {
                    aiGlobalPolicyError = error.localizedDescription
                }
                return nil
            } catch {
                guard aiGlobalPolicyWriteGeneration == writeGen,
                      syncEndpointGeneration == endpointGen,
                      !isAppLocked else {
                    return nil
                }
                aiGlobalPolicyWriteStateVersion &+= 1
                aiGlobalPolicyError = error.localizedDescription
                return nil
            }
        }

        let effectiveBaseRevision = baseRevision ?? aiGlobalPolicy.revision
        isUpdatingAiGlobalPolicy = true
        do {
            let policy = try await aiGlobalPolicyUpdateExecutor(enabled, effectiveBaseRevision)
            if aiGlobalPolicyWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                isUpdatingAiGlobalPolicy = false
            }
            guard aiGlobalPolicyWriteGeneration == writeGen,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return nil
            }
            aiGlobalPolicyWriteStateVersion &+= 1
            aiGlobalPolicy = policy
            aiGlobalPolicyIsCachedFallback = false
            aiGlobalPolicyConflict = nil
            aiGlobalPolicyError = nil
            aiGlobalPolicyMessage = policy.enabled
                ? "Global AI indexing enabled."
                : "Global AI indexing disabled by workspace policy."
            refreshCachedConfigsQuietly()
            return policy
        } catch is CancellationError {
            if aiGlobalPolicyWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                isUpdatingAiGlobalPolicy = false
            }
            return nil
        } catch let error as WorkspaceError {
            if aiGlobalPolicyWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                isUpdatingAiGlobalPolicy = false
            }
            guard aiGlobalPolicyWriteGeneration == writeGen,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return nil
            }
            aiGlobalPolicyWriteStateVersion &+= 1
            if case .conflict(let message) = error {
                aiGlobalPolicyConflict = message
                aiGlobalPolicyError = message
            } else {
                aiGlobalPolicyError = error.localizedDescription
            }
            return nil
        } catch {
            if aiGlobalPolicyWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                isUpdatingAiGlobalPolicy = false
            }
            guard aiGlobalPolicyWriteGeneration == writeGen,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return nil
            }
            aiGlobalPolicyWriteStateVersion &+= 1
            aiGlobalPolicyError = error.localizedDescription
            return nil
        }
    }

    public func clearAiGlobalPolicyError() {
        aiGlobalPolicyError = nil
        aiGlobalPolicyConflict = nil
    }

    public func clearConfigError() {
        configError = nil
        configConflict = nil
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
                scheduleItemRevisionsLoad(for: selectedItemDetail)
                if !searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    performSearch(searchQuery)
                }
                lastError = nil
                notifySelectionUpdated()
                notifyItemsReloaded()
            }
            return unlocked
        } catch {
            lastError = error.localizedDescription
            throw error
        }
    }

    public func unlockVaultWithRecoveryKey(recoveryInput: String) throws -> Bool {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        let trimmed = recoveryInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            let error = WorkspaceError.invalidInput("Recovery key must not be empty")
            lastError = error.localizedDescription
            throw error
        }
        do {
            let unlocked = try bridge.unlockVaultWithRecoveryKey(recoveryInput: trimmed)
            vaultUnlocked = bridge.isVaultUnlocked()
            if unlocked {
                try reloadFilteredItems()
                if let selectedItemId {
                    selectedItemDetail = try bridge.getItem(id: selectedItemId)
                }
                scheduleItemRevisionsLoad(for: selectedItemDetail)
                if !searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    performSearch(searchQuery)
                }
                lastError = nil
                notifySelectionUpdated()
                notifyItemsReloaded()
            }
            return unlocked
        } catch {
            lastError = error.localizedDescription
            throw error
        }
    }

    @discardableResult
    public func recoverVaultWithRecoveryKey(
        recoveryInput: String,
        newPassphrase: String
    ) throws -> WorkspaceVaultSetup {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        let trimmedRecovery = recoveryInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedRecovery.isEmpty else {
            let error = WorkspaceError.invalidInput("Recovery key must not be empty")
            lastError = error.localizedDescription
            throw error
        }
        guard !newPassphrase.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            let error = WorkspaceError.invalidInput("New vault passphrase must not be empty")
            lastError = error.localizedDescription
            throw error
        }
        do {
            let setup = try bridge.recoverVaultWithRecoveryKey(
                recoveryInput: trimmedRecovery,
                newPassphrase: newPassphrase
            )
            vaultConfigured = true
            vaultUnlocked = bridge.isVaultUnlocked()
            try reloadFilteredItems()
            if let selectedItemId {
                selectedItemDetail = try bridge.getItem(id: selectedItemId)
            }
            scheduleItemRevisionsLoad(for: selectedItemDetail)
            if !searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                performSearch(searchQuery)
            }
            syncStatus.outboxPending = try bridge.outboxPendingCount()
            lastError = nil
            notifySelectionUpdated()
            notifyItemsReloaded()
            return setup
        } catch {
            lastError = error.localizedDescription
            throw error
        }
    }

    @discardableResult
    public func recoverVaultWithRemoteSync(
        recoveryInput: String,
        newPassphrase: String,
        actor: String = "owner"
    ) async throws -> WorkspaceVaultRotationResult {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        let trimmedRecovery = recoveryInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedRecovery.isEmpty else {
            let error = WorkspaceError.invalidInput("Recovery key must not be empty")
            lastError = error.localizedDescription
            throw error
        }
        guard !newPassphrase.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            let error = WorkspaceError.invalidInput("New vault passphrase must not be empty")
            lastError = error.localizedDescription
            throw error
        }
        let lockGenerationBeforeAwait = vaultLockGeneration
        do {
            let result = try await bridge.recoverVaultWithRemoteSyncAsync(
                recoveryInput: trimmedRecovery,
                newPassphrase: newPassphrase,
                actor: actor
            )
            if vaultLockGeneration != lockGenerationBeforeAwait {
                bridge.lockVault()
            }
            vaultConfigured = true
            vaultUnlocked = bridge.isVaultUnlocked()
            syncStatus.outboxPending = (try? bridge.outboxPendingCount()) ?? result.pendingOutbox
            if let snapshot = try? bridge.loadColdStartSnapshot(recentLimit: 1).snapshot {
                syncStatus.lastSyncedSeq = snapshot.lastSyncedSeq
            }
            if !result.incompleteRemoteRotation {
                syncStatus.lastSyncedAt = Date()
                syncStatus.lastError = nil
            } else if let pushError = result.pushError, !pushError.isEmpty {
                syncStatus.lastError = pushError
            }
            if !isAppLocked {
                folders = try bridge.listFolders()
                tags = try bridge.listTags()
                try reloadFilteredItems()
                if let selectedItemId {
                    selectedItemDetail = try bridge.getItem(id: selectedItemId)
                }
                scheduleItemRevisionsLoad(for: selectedItemDetail)
                if !searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    performSearch(searchQuery)
                }
                lastError = nil
                notifySelectionUpdated()
                notifyItemsReloaded()
            }
            return result
        } catch {
            if vaultLockGeneration != lockGenerationBeforeAwait {
                bridge.lockVault()
            }
            vaultUnlocked = bridge.isVaultUnlocked()
            if let pending = try? bridge.outboxPendingCount() {
                syncStatus.outboxPending = pending
            }
            lastError = error.localizedDescription
            throw error
        }
    }

    public func refreshSelectedItemRevisions(for itemId: String? = nil) async {
        guard !isAppLocked else {
            resetItemRevisionsState()
            return
        }
        let targetId = itemId ?? selectedItemDetail?.item.id
        guard let targetId,
              let detail = selectedItemDetail,
              detail.item.id == targetId,
              !detail.item.decryptionLocked else {
            resetItemRevisionsState()
            return
        }
        if selectedItemRevisions.first?.itemId != targetId {
            selectedItemRevisions = []
        }
        itemRevisionsTask?.cancel()
        itemRevisionsTask = nil
        itemRevisionsGeneration &+= 1
        let gen = itemRevisionsGeneration
        isLoadingItemRevisions = true
        itemRevisionsError = nil
        await performLoadItemRevisions(itemId: targetId, generation: gen)
    }

    @discardableResult
    public func restoreItemRevision(
        itemId: String,
        revision: UInt64,
        actor: String = "owner"
    ) throws -> WorkspaceItemDetail {
        if isAppLocked {
            let error = WorkspaceError.auth("Workspace is locked")
            lastError = error.localizedDescription
            itemRevisionsError = error.localizedDescription
            throw error
        }
        let trimmedId = itemId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedId.isEmpty else {
            let error = WorkspaceError.invalidInput("Item id must not be empty")
            lastError = error.localizedDescription
            itemRevisionsError = error.localizedDescription
            throw error
        }

        let knownDetail = (selectedItemDetail?.item.id == trimmedId ? selectedItemDetail : nil)
            ?? (try? bridge.getItem(id: trimmedId))
        if let knownDetail,
           knownDetail.item.decryptionLocked
            || (isItemVaultIsolated(knownDetail.item) && !(vaultUnlocked && bridge.isVaultUnlocked())) {
            let error = WorkspaceError.vaultLocked("Unlock Privacy Vault before restoring this item.")
            lastError = error.localizedDescription
            itemRevisionsError = error.localizedDescription
            throw error
        }

        isRestoringItemRevision = true
        defer { isRestoringItemRevision = false }

        do {
            try notifyPrepareForRevisionRestore(itemId: trimmedId)
            let restored = try bridge.restoreItemRevision(
                itemId: trimmedId,
                revision: revision,
                actor: actor
            )
            try reloadFilteredItems()
            tags = try bridge.listTags()
            if selectedItemId == trimmedId {
                selectedItemDetail = restored
                itemRevisionsTask?.cancel()
                itemRevisionsTask = nil
                itemRevisionsGeneration &+= 1
                isLoadingItemRevisions = false
                itemRevisionsError = nil
                selectedItemRevisions = try bridge.listItemRevisions(itemId: trimmedId)
                try? bridge.setLastOpenItemId(trimmedId)
            }
            syncStatus.outboxPending = try bridge.outboxPendingCount()
            try? refreshSearchHitsIfActive()
            lastError = nil
            if selectedItemId == trimmedId {
                notifyCommittedItem(restored)
            }
            notifyItemsReloaded()
            return restored
        } catch {
            lastError = error.localizedDescription
            if selectedItemId == trimmedId {
                itemRevisionsError = error.localizedDescription
            }
            throw error
        }
    }

    public func lockVault() {
        vaultLockGeneration &+= 1
        bridge.lockVault()
        vaultUnlocked = bridge.isVaultUnlocked()
        clearSearchState()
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
        scheduleItemRevisionsLoad(for: self.selectedItemDetail)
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
        vaultLockGeneration &+= 1
        hasAuthenticatedPinGateThisSession = false
        isAppLocked = true
        lockedSnapshot = nil
        clearSearchState()
        cancelGraphLoadInternal(resetSnapshot: true)
        folders = []
        tags = []
        items = []
        deletedFolders = []
        deletedTags = []
        selectedFolderId = nil
        selectedTagName = nil
        pinnedOnlyFilter = false
        trashOnlyFilter = false
        selectedItemId = nil
        selectedItemDetail = nil
        resetAiStatusState()
        resetItemRevisionsState()
        resetConfigAndAiPolicyState(resetPolicyToDefault: true)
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
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        let encoded = String(data: try JSONEncoder().encode(mode.rawValue), encoding: .utf8) ?? "\"\(mode.rawValue)\""
        _ = try bridge.setConfig(key: TypicaWorkspaceBridge.keymapModeConfigKey, valueJson: encoded)
        _ = try bridge.setConfig(key: TypicaWorkspaceBridge.keymapModeRemoteConfigKey, valueJson: encoded)
        keymapWriteGeneration &+= 1
        keymapWriteStateVersion &+= 1
        keymapMode = mode
        keymapModeEntry = try? bridge.getCachedConfig(key: TypicaWorkspaceBridge.keymapModeRemoteConfigKey)
        keymapConfigError = nil
        keymapConfigConflict = nil
        refreshCachedConfigsQuietly()
        syncStatus.outboxPending = try bridge.outboxPendingCount()
        lastError = nil
        notifyKeymapUpdated()
    }

    public func clearKeymapConfigError() {
        keymapConfigError = nil
        keymapConfigConflict = nil
    }

    @discardableResult
    public func saveKeymapMode(
        _ mode: KeymapMode,
        baseRevision: UInt64? = nil
    ) async -> KeymapMode? {
        guard !isAppLocked else {
            return nil
        }
        let encoded = String(data: (try? JSONEncoder().encode(mode.rawValue)) ?? Data(), encoding: .utf8) ?? "\"\(mode.rawValue)\""
        keymapWriteGeneration &+= 1
        let writeGen = keymapWriteGeneration
        keymapWriteStateVersion &+= 1
        let endpointGen = syncEndpointGeneration
        keymapConfigError = nil
        keymapConfigConflict = nil
        keymapConfigStatusMessage = nil

        guard syncStatus.isConfigured else {
            isSavingKeymapConfig = false
            do {
                let effectiveBase = baseRevision ?? keymapModeEntry?.revision
                _ = try bridge.setConfig(
                    key: TypicaWorkspaceBridge.keymapModeRemoteConfigKey,
                    valueJson: encoded,
                    baseRevision: effectiveBase
                )
                _ = try bridge.setConfig(
                    key: TypicaWorkspaceBridge.keymapModeConfigKey,
                    valueJson: encoded
                )
                guard keymapWriteGeneration == writeGen,
                      syncEndpointGeneration == endpointGen,
                      !isAppLocked else {
                    return nil
                }
                keymapWriteStateVersion &+= 1
                keymapMode = mode
                keymapModeEntry = try? bridge.getCachedConfig(key: TypicaWorkspaceBridge.keymapModeRemoteConfigKey)
                keymapConfigIsCachedFallback = true
                keymapConfigStatusMessage = "Saved keymap.mode locally (pending sync)."
                refreshCachedConfigsQuietly()
                if let pending = try? bridge.outboxPendingCount() {
                    syncStatus.outboxPending = pending
                }
                notifyKeymapUpdated()
                return mode
            } catch let error as WorkspaceError {
                guard keymapWriteGeneration == writeGen,
                      syncEndpointGeneration == endpointGen,
                      !isAppLocked else {
                    return nil
                }
                keymapWriteStateVersion &+= 1
                if case .conflict(let message) = error {
                    keymapConfigConflict = message
                    keymapConfigError = message
                } else {
                    keymapConfigError = error.localizedDescription
                }
                return nil
            } catch {
                guard keymapWriteGeneration == writeGen,
                      syncEndpointGeneration == endpointGen,
                      !isAppLocked else {
                    return nil
                }
                keymapWriteStateVersion &+= 1
                keymapConfigError = error.localizedDescription
                return nil
            }
        }

        let effectiveBaseRevision = baseRevision
            ?? keymapModeEntry?.revision
            ?? (try? bridge.getCachedConfig(key: TypicaWorkspaceBridge.keymapModeRemoteConfigKey))?.revision
        isSavingKeymapConfig = true
        do {
            let entry = try await remoteConfigPutExecutor(
                TypicaWorkspaceBridge.keymapModeRemoteConfigKey,
                encoded,
                effectiveBaseRevision
            )
            if keymapWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                isSavingKeymapConfig = false
            }
            guard keymapWriteGeneration == writeGen,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return nil
            }
            keymapWriteStateVersion &+= 1
            keymapModeEntry = entry
            keymapMode = Self.decodeKeymapMode(from: entry.valueJson) ?? mode
            keymapConfigIsCachedFallback = false
            keymapConfigConflict = nil
            keymapConfigError = nil
            keymapConfigStatusMessage = "Saved keymap.mode (rev \(entry.revision))."
            refreshCachedConfigsQuietly()
            notifyKeymapUpdated()
            return keymapMode
        } catch is CancellationError {
            if keymapWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                isSavingKeymapConfig = false
            }
            return nil
        } catch let error as WorkspaceError {
            if keymapWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                isSavingKeymapConfig = false
            }
            guard keymapWriteGeneration == writeGen,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return nil
            }
            keymapWriteStateVersion &+= 1
            if case .conflict(let message) = error {
                keymapConfigConflict = message
                keymapConfigError = message
            } else {
                keymapConfigError = error.localizedDescription
            }
            return nil
        } catch {
            if keymapWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                isSavingKeymapConfig = false
            }
            guard keymapWriteGeneration == writeGen,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return nil
            }
            keymapWriteStateVersion &+= 1
            keymapConfigError = error.localizedDescription
            return nil
        }
    }

    @discardableResult
    public func saveKeymapOverrides(
        _ rawJson: String,
        baseRevision: UInt64? = nil
    ) async -> WorkspaceConfigEntry? {
        guard !isAppLocked else {
            return nil
        }
        let trimmed = rawJson.trimmingCharacters(in: .whitespacesAndNewlines)
        let normalizedJson = trimmed.isEmpty ? "{\"version\":1}" : trimmed
        do {
            try TypicaWorkspaceBridge.validateKeymapOverridesJSON(normalizedJson)
        } catch {
            keymapConfigConflict = nil
            keymapConfigError = error.localizedDescription
            return nil
        }

        keymapWriteGeneration &+= 1
        let writeGen = keymapWriteGeneration
        keymapWriteStateVersion &+= 1
        let endpointGen = syncEndpointGeneration
        keymapConfigError = nil
        keymapConfigConflict = nil
        keymapConfigStatusMessage = nil

        guard syncStatus.isConfigured else {
            isSavingKeymapConfig = false
            do {
                let effectiveBase = baseRevision ?? keymapOverridesEntry?.revision
                _ = try bridge.setConfig(
                    key: TypicaWorkspaceBridge.keymapOverridesConfigKey,
                    valueJson: normalizedJson,
                    baseRevision: effectiveBase
                )
                guard keymapWriteGeneration == writeGen,
                      syncEndpointGeneration == endpointGen,
                      !isAppLocked else {
                    return nil
                }
                keymapWriteStateVersion &+= 1
                let savedEntry = try? bridge.getCachedConfig(key: TypicaWorkspaceBridge.keymapOverridesConfigKey)
                let localFallbackEntry = savedEntry ?? WorkspaceConfigEntry(
                    key: TypicaWorkspaceBridge.keymapOverridesConfigKey,
                    valueJson: normalizedJson,
                    revision: (keymapOverridesEntry?.revision ?? 0) + 1,
                    updatedAt: Int64(now().timeIntervalSince1970 * 1000)
                )
                applyKeymapOverridesEntry(localFallbackEntry, isLocalSave: true)
                keymapConfigIsCachedFallback = true
                keymapConfigStatusMessage = "Saved keymap.overrides locally (pending sync)."
                refreshCachedConfigsQuietly()
                if let pending = try? bridge.outboxPendingCount() {
                    syncStatus.outboxPending = pending
                }
                notifyKeymapUpdated()
                return savedEntry
            } catch let error as WorkspaceError {
                guard keymapWriteGeneration == writeGen,
                      syncEndpointGeneration == endpointGen,
                      !isAppLocked else {
                    return nil
                }
                keymapWriteStateVersion &+= 1
                if case .conflict(let message) = error {
                    keymapConfigConflict = message
                    keymapConfigError = message
                } else {
                    keymapConfigError = error.localizedDescription
                }
                return nil
            } catch {
                guard keymapWriteGeneration == writeGen,
                      syncEndpointGeneration == endpointGen,
                      !isAppLocked else {
                    return nil
                }
                keymapWriteStateVersion &+= 1
                keymapConfigError = error.localizedDescription
                return nil
            }
        }

        let effectiveBaseRevision = baseRevision
            ?? keymapOverridesEntry?.revision
            ?? (try? bridge.getCachedConfig(key: TypicaWorkspaceBridge.keymapOverridesConfigKey))?.revision
        isSavingKeymapConfig = true
        do {
            let entry = try await remoteConfigPutExecutor(
                TypicaWorkspaceBridge.keymapOverridesConfigKey,
                normalizedJson,
                effectiveBaseRevision
            )
            if keymapWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                isSavingKeymapConfig = false
            }
            guard keymapWriteGeneration == writeGen,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return nil
            }
            keymapWriteStateVersion &+= 1
            applyKeymapOverridesEntry(entry, isLocalSave: true)
            keymapConfigIsCachedFallback = false
            keymapConfigConflict = nil
            keymapConfigError = nil
            keymapConfigStatusMessage = "Saved keymap.overrides (rev \(entry.revision))."
            refreshCachedConfigsQuietly()
            notifyKeymapUpdated()
            return entry
        } catch is CancellationError {
            if keymapWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                isSavingKeymapConfig = false
            }
            return nil
        } catch let error as WorkspaceError {
            if keymapWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                isSavingKeymapConfig = false
            }
            guard keymapWriteGeneration == writeGen,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return nil
            }
            keymapWriteStateVersion &+= 1
            if case .conflict(let message) = error {
                keymapConfigConflict = message
                keymapConfigError = message
            } else {
                keymapConfigError = error.localizedDescription
            }
            return nil
        } catch {
            if keymapWriteGeneration == writeGen && syncEndpointGeneration == endpointGen {
                isSavingKeymapConfig = false
            }
            guard keymapWriteGeneration == writeGen,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return nil
            }
            keymapWriteStateVersion &+= 1
            keymapConfigError = error.localizedDescription
            return nil
        }
    }

    public func fetchRemoteKeymapConfig() async {
        guard !isAppLocked else {
            return
        }
        keymapReadGeneration &+= 1
        let readGen = keymapReadGeneration
        let writeStateAtStart = keymapWriteStateVersion
        let endpointGen = syncEndpointGeneration
        if !isSavingKeymapConfig {
            keymapConfigError = nil
            keymapConfigConflict = nil
            keymapConfigStatusMessage = nil
        }

        guard syncStatus.isConfigured else {
            loadCachedKeymapFallback(
                notice: "Sync not configured — using cached keymap config.",
                readGeneration: readGen,
                writeStateAtStart: writeStateAtStart,
                endpointGeneration: endpointGen
            )
            return
        }

        isLoadingKeymapConfig = true
        do {
            let remoteMode = try await remoteConfigFetchExecutor(TypicaWorkspaceBridge.keymapModeRemoteConfigKey)
            let remoteOverrides = try await remoteConfigFetchExecutor(TypicaWorkspaceBridge.keymapOverridesConfigKey)
            if keymapReadGeneration == readGen && syncEndpointGeneration == endpointGen {
                isLoadingKeymapConfig = false
            }
            guard keymapReadGeneration == readGen,
                  keymapWriteStateVersion == writeStateAtStart,
                  !isSavingKeymapConfig,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return
            }
            keymapModeEntry = remoteMode ?? (try? bridge.getCachedConfig(key: TypicaWorkspaceBridge.keymapModeRemoteConfigKey))
            let resolvedOverridesEntry = remoteOverrides ?? (try? bridge.getCachedConfig(key: TypicaWorkspaceBridge.keymapOverridesConfigKey))
            if let remoteMode, let parsedMode = Self.decodeKeymapMode(from: remoteMode.valueJson) {
                keymapMode = parsedMode
            } else {
                keymapMode = bridge.resolveConfiguredKeymapMode(fallback: keymapMode)
            }
            applyKeymapOverridesEntry(resolvedOverridesEntry, isLocalSave: false)
            keymapConfigIsCachedFallback = false
            keymapConfigError = nil
            keymapConfigConflict = nil
            if let pending = pendingRemoteKeymapOverrides {
                keymapConfigStatusMessage = "Remote keymap.overrides (rev \(pending.revision)) requires local approval."
            } else {
                keymapConfigStatusMessage = "Synced keymap config."
            }
            refreshCachedConfigsQuietly()
            notifyKeymapUpdated()
        } catch is CancellationError {
            if keymapReadGeneration == readGen && syncEndpointGeneration == endpointGen {
                isLoadingKeymapConfig = false
            }
        } catch let error as WorkspaceError {
            if keymapReadGeneration == readGen && syncEndpointGeneration == endpointGen {
                isLoadingKeymapConfig = false
            }
            guard keymapReadGeneration == readGen,
                  keymapWriteStateVersion == writeStateAtStart,
                  !isSavingKeymapConfig,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return
            }
            switch error {
            case .auth(let message), .invalidInput(let message):
                keymapConfigError = message
            case .conflict(let message):
                keymapConfigConflict = message
                keymapConfigError = message
            default:
                loadCachedKeymapFallback(
                    notice: "Remote keymap config unavailable — using cached local config.",
                    readGeneration: readGen,
                    writeStateAtStart: writeStateAtStart,
                    endpointGeneration: endpointGen
                )
            }
        } catch {
            if keymapReadGeneration == readGen && syncEndpointGeneration == endpointGen {
                isLoadingKeymapConfig = false
            }
            guard keymapReadGeneration == readGen,
                  keymapWriteStateVersion == writeStateAtStart,
                  !isSavingKeymapConfig,
                  syncEndpointGeneration == endpointGen,
                  !isAppLocked else {
                return
            }
            loadCachedKeymapFallback(
                notice: "Remote keymap config unavailable — using cached local config.",
                readGeneration: readGen,
                writeStateAtStart: writeStateAtStart,
                endpointGeneration: endpointGen
            )
        }
    }

    public func configureSync(_ config: WorkspaceSyncConfig) throws {
        let normalizedEndpoint = Self.normalizedSyncEndpointKey(config.baseUrl)
        let isEndpointSwitch = configuredSyncEndpoint != nil && configuredSyncEndpoint != normalizedEndpoint
        syncEndpointGeneration &+= 1
        try bridge.configureSync(config)
        configuredSyncEndpoint = normalizedEndpoint
        syncStatus.isConfigured = true
        syncStatus.lastError = nil
        resetAiStatusState()
        resetConfigAndAiPolicyState(resetPolicyToDefault: isEndpointSwitch)
    }

    public func clearSyncConfiguration() {
        syncEndpointGeneration &+= 1
        configuredSyncEndpoint = nil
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
        resetConfigAndAiPolicyState(resetPolicyToDefault: true)
        if !isAppLocked {
            reloadCachedConfigAndAiPolicy(markCachedFallbackIfConfigured: true)
        }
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
            let previousSeq = syncStatus.lastSyncedSeq
            let report = try await watchExecutor(maxEvents, timeoutSecs, pullOnly)
            lastWatchReport = report
            syncStatus.lastSyncedSeq = report.lastSyncedSeq
            if let pending = try? bridge.outboxPendingCount() {
                syncStatus.outboxPending = pending
            }
            syncStatus.lastSyncedAt = Date()
            if report.pullsRun > 0 || report.pushesRun > 0 || report.lastSyncedSeq != previousSeq {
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
        scheduleItemRevisionsLoad(for: selectedItemDetail)
        lastError = nil
        notifySelectionUpdated()
        notifyItemsReloaded()
        notifyKeymapUpdated()
    }

    private func applySnapshot(_ snapshot: WorkspaceColdStartSnapshot, allowInitialPinGate: Bool) {
        let wasUnlocked = vaultUnlocked
        activeTheme = bridge.resolveConfiguredActiveTheme(fallback: snapshot.theme)
        keymapMode = bridge.resolveConfiguredKeymapMode(fallback: snapshot.keymapMode)
        vaultConfigured = snapshot.vaultConfigured
        vaultUnlocked = snapshot.vaultUnlocked
        pinConfigured = snapshot.pinConfigured
        syncStatus.outboxPending = snapshot.outboxPending
        syncStatus.lastSyncedSeq = snapshot.lastSyncedSeq

        let shouldLock = snapshot.pinConfigured && (isAppLocked || !hasAuthenticatedPinGateThisSession)
        if shouldLock {
            isAppLocked = true
            lockedSnapshot = snapshot
            clearSearchState()
            cancelGraphLoadInternal(resetSnapshot: true)
            folders = []
            tags = []
            items = []
            deletedFolders = []
            deletedTags = []
            trashOnlyFilter = false
            selectedItemId = nil
            selectedItemDetail = nil
            resetAiStatusState()
            resetItemRevisionsState()
            resetConfigAndAiPolicyState(resetPolicyToDefault: true)
            return
        }

        isAppLocked = false
        lockedSnapshot = nil
        folders = snapshot.folders
        tags = snapshot.tags
        items = snapshot.recentItems
        reloadCachedConfigAndAiPolicy(markCachedFallbackIfConfigured: false)

        if !snapshot.vaultUnlocked {
            if wasUnlocked {
                cancelGraphLoadInternal(resetSnapshot: false)
                clearSearchState()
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

    private func notifyKeymapUpdated() {
        observers.removeAll { $0.value == nil }
        let snapshotObservers = observers.compactMap(\.value)
        for observer in snapshotObservers {
            observer.workspaceStore(self, didUpdateKeymapMode: keymapMode, overridesJson: keymapOverridesJson)
        }
    }

    private func notifyCommittedItem(_ detail: WorkspaceItemDetail) {
        observers.removeAll { $0.value == nil }
        let snapshotObservers = observers.compactMap(\.value)
        for observer in snapshotObservers {
            observer.workspaceStore(self, didCommitItem: detail)
        }
    }

    private func notifyPrepareForRevisionRestore(itemId: String) throws {
        observers.removeAll { $0.value == nil }
        let snapshotObservers = observers.compactMap(\.value)
        for observer in snapshotObservers {
            try observer.workspaceStore(self, prepareForRevisionRestoreOfItem: itemId)
        }
    }

    private func resetItemRevisionsState() {
        itemRevisionsTask?.cancel()
        itemRevisionsTask = nil
        itemRevisionsGeneration &+= 1
        selectedItemRevisions = []
        isLoadingItemRevisions = false
        itemRevisionsError = nil
    }

    private func scheduleItemRevisionsLoad(for detail: WorkspaceItemDetail?) {
        guard !isAppLocked, let detail, !detail.item.decryptionLocked else {
            resetItemRevisionsState()
            return
        }
        let targetId = detail.item.id
        if selectedItemRevisions.first?.itemId != targetId {
            selectedItemRevisions = []
        }
        itemRevisionsTask?.cancel()
        itemRevisionsGeneration &+= 1
        let gen = itemRevisionsGeneration
        isLoadingItemRevisions = true
        itemRevisionsError = nil
        itemRevisionsTask = Task { @MainActor [weak self] in
            guard let self else {
                return
            }
            await self.performLoadItemRevisions(itemId: targetId, generation: gen)
        }
    }

    private func performLoadItemRevisions(itemId: String, generation gen: UInt64) async {
        guard !Task.isCancelled,
              itemRevisionsGeneration == gen,
              !isAppLocked,
              selectedItemDetail?.item.id == itemId,
              selectedItemDetail?.item.decryptionLocked == false else {
            if itemRevisionsGeneration == gen {
                isLoadingItemRevisions = false
            }
            return
        }
        do {
            let revisions = try await itemRevisionsExecutor(itemId)
            guard !Task.isCancelled,
                  itemRevisionsGeneration == gen,
                  !isAppLocked,
                  selectedItemDetail?.item.id == itemId,
                  selectedItemDetail?.item.decryptionLocked == false else {
                if itemRevisionsGeneration == gen {
                    isLoadingItemRevisions = false
                }
                return
            }
            selectedItemRevisions = revisions
            itemRevisionsError = nil
            isLoadingItemRevisions = false
        } catch is CancellationError {
            if itemRevisionsGeneration == gen {
                isLoadingItemRevisions = false
            }
        } catch {
            guard !Task.isCancelled,
                  itemRevisionsGeneration == gen,
                  !isAppLocked,
                  selectedItemDetail?.item.id == itemId else {
                if itemRevisionsGeneration == gen {
                    isLoadingItemRevisions = false
                }
                return
            }
            itemRevisionsError = error.localizedDescription
            isLoadingItemRevisions = false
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

    private func notifyDeletedItems(_ itemIds: Set<String>, permanent: Bool) {
        guard !itemIds.isEmpty else {
            return
        }
        observers.removeAll { $0.value == nil }
        let snapshotObservers = observers.compactMap(\.value)
        for observer in snapshotObservers {
            observer.workspaceStore(self, didDeleteItems: itemIds, permanent: permanent)
        }
    }

    private func notifyItemsReloaded() {
        observers.removeAll { $0.value == nil }
        let snapshotObservers = observers.compactMap(\.value)
        for observer in snapshotObservers {
            observer.workspaceStoreDidReloadItems(self)
        }
    }

    private func clearTrashedSelectionIfOutsideTrash() {
        guard !trashOnlyFilter, selectedItemDetail?.item.deletedAt != nil else {
            return
        }
        selectedItemId = nil
        selectedItemDetail = nil
        resetItemRevisionsState()
        try? bridge.setLastOpenItemId(nil)
        notifySelectionUpdated()
    }

    private func clearSearchState() {
        searchTask?.cancel()
        searchTask = nil
        searchGeneration &+= 1
        isSearching = false
        searchQuery = ""
        searchHits = []
        searchIsDegradedFallback = false
        searchUsedModeLabel = nil
        searchNotice = nil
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

    private func resetConfigAndAiPolicyState(resetPolicyToDefault: Bool) {
        aiGlobalPolicyReadGeneration &+= 1
        aiGlobalPolicyWriteGeneration &+= 1
        aiGlobalPolicyWriteStateVersion &+= 1
        configReadGeneration &+= 1
        configWriteGeneration &+= 1
        configWriteStateVersion &+= 1
        keymapReadGeneration &+= 1
        keymapWriteGeneration &+= 1
        keymapWriteStateVersion &+= 1
        isLoadingAiGlobalPolicy = false
        isUpdatingAiGlobalPolicy = false
        aiGlobalPolicyMessage = nil
        aiGlobalPolicyError = nil
        aiGlobalPolicyConflict = nil
        isLoadingConfig = false
        isSavingConfig = false
        inspectedConfigEntry = nil
        inspectedConfigIsCachedFallback = false
        configStatusMessage = nil
        configError = nil
        configConflict = nil
        isLoadingKeymapConfig = false
        isSavingKeymapConfig = false
        keymapConfigStatusMessage = nil
        keymapConfigError = nil
        keymapConfigConflict = nil
        if resetPolicyToDefault {
            aiGlobalPolicy = WorkspaceAiGlobalPolicy()
            aiGlobalPolicyIsCachedFallback = false
            keymapModeEntry = nil
            keymapOverridesEntry = nil
            keymapOverridesJson = nil
            pendingRemoteKeymapOverrides = nil
            isActiveKeymapOverridesLocallyApproved = false
            keymapConfigIsCachedFallback = false
            cachedConfigs = []
        }
    }

    private func reloadCachedConfigAndAiPolicy(markCachedFallbackIfConfigured: Bool) {
        guard !isAppLocked else {
            return
        }
        refreshCachedConfigsQuietly()
        let cachedPolicy = (try? bridge.getCachedAiGlobalEnabled()) ?? WorkspaceAiGlobalPolicy()
        aiGlobalPolicy = cachedPolicy
        if markCachedFallbackIfConfigured {
            aiGlobalPolicyIsCachedFallback = cachedPolicy.configured
        }
        syncKeymapFromLocalCache(
            fallbackMode: keymapMode,
            isCachedFallback: markCachedFallbackIfConfigured && (keymapModeEntry != nil || keymapOverridesEntry != nil)
        )
    }

    private func syncKeymapFromLocalCache(fallbackMode: KeymapMode, isCachedFallback: Bool) {
        guard !isAppLocked else {
            return
        }
        keymapMode = bridge.resolveConfiguredKeymapMode(fallback: fallbackMode)
        keymapModeEntry = try? bridge.getCachedConfig(key: TypicaWorkspaceBridge.keymapModeRemoteConfigKey)
        let cachedOverrides = try? bridge.getCachedConfig(key: TypicaWorkspaceBridge.keymapOverridesConfigKey)
        applyKeymapOverridesEntry(cachedOverrides, isLocalSave: false)
        keymapConfigIsCachedFallback = isCachedFallback
    }

    private func loadCachedKeymapFallback(
        notice: String,
        readGeneration: UInt64,
        writeStateAtStart: UInt64,
        endpointGeneration: UInt64
    ) {
        if keymapReadGeneration == readGeneration && syncEndpointGeneration == endpointGeneration {
            isLoadingKeymapConfig = false
        }
        guard keymapReadGeneration == readGeneration,
              keymapWriteStateVersion == writeStateAtStart,
              !isSavingKeymapConfig,
              syncEndpointGeneration == endpointGeneration,
              !isAppLocked else {
            return
        }
        syncKeymapFromLocalCache(fallbackMode: keymapMode, isCachedFallback: true)
        keymapConfigError = nil
        keymapConfigConflict = nil
        keymapConfigStatusMessage = notice
        refreshCachedConfigsQuietly()
        notifyKeymapUpdated()
    }

    private static func decodeKeymapMode(from valueJson: String) -> KeymapMode? {
        guard let data = valueJson.data(using: .utf8),
              let raw = try? JSONDecoder().decode(String.self, from: data) else {
            return nil
        }
        return KeymapMode(rawValue: raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased())
    }

    private func syncAiPolicyFromLocalCache(isCachedFallback: Bool) {
        guard !isAppLocked else {
            return
        }
        if let policy = try? bridge.getCachedAiGlobalEnabled() {
            aiGlobalPolicy = policy
            aiGlobalPolicyIsCachedFallback = isCachedFallback
        }
    }

    private func refreshCachedConfigsQuietly() {
        guard !isAppLocked else {
            return
        }
        if let entries = try? bridge.listCachedConfigs() {
            cachedConfigs = entries
        }
    }

    private func loadCachedAiPolicyFallback(
        notice: String,
        readGeneration: UInt64,
        writeStateAtStart: UInt64,
        endpointGeneration: UInt64
    ) -> WorkspaceAiGlobalPolicy {
        if aiGlobalPolicyReadGeneration == readGeneration && syncEndpointGeneration == endpointGeneration {
            isLoadingAiGlobalPolicy = false
        }
        guard aiGlobalPolicyReadGeneration == readGeneration,
              aiGlobalPolicyWriteStateVersion == writeStateAtStart,
              !isUpdatingAiGlobalPolicy,
              syncEndpointGeneration == endpointGeneration,
              !isAppLocked else {
            return isAppLocked ? WorkspaceAiGlobalPolicy() : aiGlobalPolicy
        }
        let cached = (try? bridge.getCachedAiGlobalEnabled()) ?? WorkspaceAiGlobalPolicy()
        aiGlobalPolicy = cached
        aiGlobalPolicyIsCachedFallback = true
        aiGlobalPolicyError = nil
        aiGlobalPolicyConflict = nil
        aiGlobalPolicyMessage = notice
        refreshCachedConfigsQuietly()
        return cached
    }

    private func loadCachedConfigFallback(
        key: String,
        noticePrefix: String,
        readGeneration: UInt64,
        writeStateAtStart: UInt64,
        endpointGeneration: UInt64
    ) -> WorkspaceConfigEntry? {
        if configReadGeneration == readGeneration && syncEndpointGeneration == endpointGeneration {
            isLoadingConfig = false
        }
        guard configReadGeneration == readGeneration,
              configWriteStateVersion == writeStateAtStart,
              !isSavingConfig,
              syncEndpointGeneration == endpointGeneration,
              !isAppLocked else {
            return nil
        }
        let cached = try? bridge.getCachedConfig(key: key)
        inspectedConfigEntry = cached
        inspectedConfigIsCachedFallback = true
        configError = nil
        configConflict = nil
        configStatusMessage = cached == nil
            ? "\(noticePrefix) — no cached config for '\(key)'."
            : "\(noticePrefix) — showing cached config for '\(key)'."
        refreshCachedConfigsQuietly()
        return cached
    }

    private static func normalizedSyncEndpointKey(_ raw: String) -> String {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if let url = URL(string: trimmed) {
            var s = url.absoluteString
            while s.hasSuffix("/") && s.count > 1 {
                s.removeLast()
            }
            return s.lowercased()
        }
        return trimmed.lowercased()
    }

    private func fetchTrashedItems(limit: Int) throws -> [WorkspaceItem] {
        let pageSize: UInt32 = 200
        var offset: UInt32 = 0
        var trashed: [WorkspaceItem] = []

        while trashed.count < limit {
            let page = try bridge.listItems(
                WorkspaceItemFilter(includeDeleted: true, limit: pageSize, offset: offset)
            )
            if page.isEmpty {
                break
            }
            for item in page where item.deletedAt != nil {
                trashed.append(item)
                if trashed.count >= limit {
                    break
                }
            }
            if page.count < Int(pageSize) {
                break
            }
            offset += pageSize
        }

        return trashed
    }

    private func reloadFilteredItems() throws {
        let displayLimit = 200
        if trashOnlyFilter {
            items = try fetchTrashedItems(limit: displayLimit)
            deletedFolders = try bridge.listFolders(includeDeleted: true).filter { $0.deletedAt != nil }
            deletedTags = try bridge.listTags(includeDeleted: true).filter { $0.deletedAt != nil }
            return
        }

        deletedFolders = []
        deletedTags = []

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

    @discardableResult
    public func approvePendingRemoteKeymapOverrides() throws -> PendingRemoteKeymapOverrides? {
        if isAppLocked {
            throw WorkspaceError.auth("Workspace is locked")
        }
        guard let pending = pendingRemoteKeymapOverrides else {
            return nil
        }
        try TypicaWorkspaceBridge.validateRemoteKeymapOverridesJSON(
            pending.valueJson,
            locallyApproved: true
        )
        var state = loadPersistedKeymapApprovalState()
        state.approved = KeymapApprovalRecord(
            revision: pending.revision,
            payloadDigest: pending.payloadDigest
        )
        state.rejected = nil
        state.approvedOverridesJson = pending.valueJson
        state.activeOverridesLocallyApproved = true
        state.pendingLocalSavePayloadDigest = nil
        savePersistedKeymapApprovalState(state)

        pendingRemoteKeymapOverrides = nil
        keymapOverridesJson = pending.valueJson
        isActiveKeymapOverridesLocallyApproved = true
        keymapConfigError = nil
        keymapConfigConflict = nil
        keymapConfigStatusMessage = "Approved remote keymap.overrides (rev \(pending.revision))."
        notifyKeymapUpdated()
        return pending
    }

    @discardableResult
    public func rejectPendingRemoteKeymapOverrides() -> PendingRemoteKeymapOverrides? {
        guard !isAppLocked, let pending = pendingRemoteKeymapOverrides else {
            return nil
        }
        var state = loadPersistedKeymapApprovalState()
        state.rejected = KeymapApprovalRecord(
            revision: pending.revision,
            payloadDigest: pending.payloadDigest
        )
        savePersistedKeymapApprovalState(state)

        pendingRemoteKeymapOverrides = nil
        keymapOverridesJson = state.approvedOverridesJson
        isActiveKeymapOverridesLocallyApproved = state.activeOverridesLocallyApproved
        keymapConfigError = nil
        keymapConfigConflict = nil
        keymapConfigStatusMessage = "Rejected remote keymap.overrides (rev \(pending.revision)); keeping previous overrides."
        notifyKeymapUpdated()
        return pending
    }

    private var keymapApprovalDefaultsKey: String {
        let digest = SHA256.hash(data: Data(bridge.localWorkspaceIdentifier.utf8))
        let hex = digest.map { String(format: "%02x", $0) }.joined()
        return "typica.keymap_approval.\(hex)"
    }

    private func loadPersistedKeymapApprovalState() -> PersistedKeymapApprovalState {
        guard let data = defaults.data(forKey: keymapApprovalDefaultsKey),
              let state = try? JSONDecoder().decode(PersistedKeymapApprovalState.self, from: data) else {
            return PersistedKeymapApprovalState()
        }
        return state
    }

    private func savePersistedKeymapApprovalState(_ state: PersistedKeymapApprovalState) {
        if let data = try? JSONEncoder().encode(state) {
            defaults.set(data, forKey: keymapApprovalDefaultsKey)
        }
    }

    private static func canonicalKeymapPayloadDigest(_ rawJson: String) -> String {
        let trimmed = rawJson.trimmingCharacters(in: .whitespacesAndNewlines)
        let canonicalBytes: Data
        if let data = trimmed.data(using: .utf8),
           let jsonObject = try? JSONSerialization.jsonObject(with: data, options: [.fragmentsAllowed]),
           JSONSerialization.isValidJSONObject(jsonObject),
           let sorted = try? JSONSerialization.data(withJSONObject: jsonObject, options: [.sortedKeys]) {
            canonicalBytes = sorted
        } else {
            canonicalBytes = Data(trimmed.utf8)
        }
        let digest = SHA256.hash(data: canonicalBytes)
        return digest.map { String(format: "%02x", $0) }.joined()
    }

    private func applyKeymapOverridesEntry(_ entry: WorkspaceConfigEntry?, isLocalSave: Bool) {
        keymapOverridesEntry = entry
        var state = loadPersistedKeymapApprovalState()

        guard let entry else {
            pendingRemoteKeymapOverrides = nil
            keymapOverridesJson = nil
            isActiveKeymapOverridesLocallyApproved = false
            state.approvedOverridesJson = nil
            state.activeOverridesLocallyApproved = false
            state.pendingLocalSavePayloadDigest = nil
            savePersistedKeymapApprovalState(state)
            return
        }

        let trimmed = entry.valueJson.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed != "null" else {
            pendingRemoteKeymapOverrides = nil
            keymapOverridesJson = nil
            isActiveKeymapOverridesLocallyApproved = false
            state.approvedOverridesJson = nil
            state.activeOverridesLocallyApproved = false
            state.pendingLocalSavePayloadDigest = nil
            savePersistedKeymapApprovalState(state)
            return
        }

        guard (try? TypicaWorkspaceBridge.validateKeymapOverridesJSON(trimmed)) != nil else {
            pendingRemoteKeymapOverrides = nil
            keymapOverridesJson = state.approvedOverridesJson
            isActiveKeymapOverridesLocallyApproved = state.activeOverridesLocallyApproved
            return
        }

        let digest = Self.canonicalKeymapPayloadDigest(trimmed)
        let record = KeymapApprovalRecord(revision: entry.revision, payloadDigest: digest)

        if isLocalSave {
            pendingRemoteKeymapOverrides = nil
            keymapOverridesJson = trimmed
            isActiveKeymapOverridesLocallyApproved = true
            state.approved = record
            state.rejected = nil
            state.approvedOverridesJson = trimmed
            state.activeOverridesLocallyApproved = true
            state.pendingLocalSavePayloadDigest = syncStatus.isConfigured ? nil : digest
            savePersistedKeymapApprovalState(state)
            return
        }

        if state.pendingLocalSavePayloadDigest == digest {
            pendingRemoteKeymapOverrides = nil
            keymapOverridesJson = trimmed
            isActiveKeymapOverridesLocallyApproved = true
            state.approved = record
            state.rejected = nil
            state.approvedOverridesJson = trimmed
            state.activeOverridesLocallyApproved = true
            if (try? bridge.outboxPendingCount()) == 0 {
                state.pendingLocalSavePayloadDigest = nil
            }
            savePersistedKeymapApprovalState(state)
            return
        }

        let sensitiveCommands = (try? TypicaWorkspaceBridge.listSensitiveRemoteKeymapCommands(trimmed)) ?? []
        let isRemoteValidUnapproved: Bool
        do {
            try TypicaWorkspaceBridge.validateRemoteKeymapOverridesJSON(trimmed, locallyApproved: false)
            isRemoteValidUnapproved = true
        } catch {
            isRemoteValidUnapproved = false
        }

        if isRemoteValidUnapproved && sensitiveCommands.isEmpty {
            pendingRemoteKeymapOverrides = nil
            keymapOverridesJson = trimmed
            isActiveKeymapOverridesLocallyApproved = false
            state.approvedOverridesJson = trimmed
            state.activeOverridesLocallyApproved = false
            state.pendingLocalSavePayloadDigest = nil
            savePersistedKeymapApprovalState(state)
            return
        }

        if state.approved == record {
            do {
                try TypicaWorkspaceBridge.validateRemoteKeymapOverridesJSON(trimmed, locallyApproved: true)
                pendingRemoteKeymapOverrides = nil
                keymapOverridesJson = trimmed
                isActiveKeymapOverridesLocallyApproved = true
                state.approvedOverridesJson = trimmed
                state.activeOverridesLocallyApproved = true
                savePersistedKeymapApprovalState(state)
                return
            } catch {
                pendingRemoteKeymapOverrides = nil
                keymapOverridesJson = state.approvedOverridesJson
                isActiveKeymapOverridesLocallyApproved = state.activeOverridesLocallyApproved
                return
            }
        }

        if state.rejected == record {
            pendingRemoteKeymapOverrides = nil
            keymapOverridesJson = state.approvedOverridesJson
            isActiveKeymapOverridesLocallyApproved = state.activeOverridesLocallyApproved
            return
        }

        pendingRemoteKeymapOverrides = PendingRemoteKeymapOverrides(
            valueJson: trimmed,
            revision: entry.revision,
            updatedAt: entry.updatedAt,
            payloadDigest: digest,
            sensitiveCommands: sensitiveCommands
        )
        keymapOverridesJson = state.approvedOverridesJson
        isActiveKeymapOverridesLocallyApproved = state.activeOverridesLocallyApproved
    }
}

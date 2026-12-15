import Foundation
import Observation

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
}

public extension TypicaWorkspaceStoreObserver {
    func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didUpdateFilterSelectedFolderId folderId: String?
    ) {}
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
    public private(set) var syncStatus: WorkspaceSyncStatus = WorkspaceSyncStatus()
    public private(set) var coldStartLatencyMs: Double?
    public private(set) var searchQuery: String = ""
    public private(set) var searchHits: [WorkspaceSearchHit] = []
    public private(set) var commands: [WorkspaceCommand] = []
    public var lastError: String?

    private var refreshTask: Task<Void, Never>?
    @ObservationIgnored private var observers: [WeakStoreObserver] = []

    public init(bridge: TypicaWorkspaceBridge) {
        self.bridge = bridge
    }

    public func addObserver(_ observer: any TypicaWorkspaceStoreObserver) {
        observers.removeAll { $0.value == nil }
        if !observers.contains(where: { $0.value === observer }) {
            observers.append(WeakStoreObserver(observer))
        }
    }

    public func bootstrapColdStart(recentLimit: UInt32 = 50) throws {
        let timing = try bridge.loadColdStartSnapshot(recentLimit: recentLimit)
        applySnapshot(timing.snapshot)
        coldStartLatencyMs = timing.elapsedMilliseconds
        commands = TypicaWorkspaceBridge.listCommands()
        syncStatus.lastRefreshedAt = Date()
        lastError = nil
        notifySelectionUpdated()
    }

    public func refreshFromStorage(recentLimit: UInt32 = 50) async {
        do {
            let wasUnlocked = vaultUnlocked
            let snapshot = try await bridge.backgroundSnapshot(recentLimit: recentLimit)
            applySnapshot(snapshot)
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
        refreshTask?.cancel()
        refreshTask = Task { [weak self] in
            guard let self else {
                return
            }
            await self.refreshFromStorage()
            if self.syncStatus.isConfigured && !Task.isCancelled {
                await self.triggerSync()
            }
        }
    }

    public func selectFolder(_ folderId: String?) {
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
        searchQuery = query
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            searchHits = []
            return
        }
        do {
            searchHits = try bridge.search(query: trimmed, folderId: selectedFolderId)
            lastError = nil
        } catch {
            lastError = error.localizedDescription
        }
    }

    public func unlockVault(passphrase: String) throws -> Bool {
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
        searchQuery = ""
        searchHits = []
        do {
            try reloadFilteredItems()
        } catch {
            items = items.filter { $0.encryptionMode != .e2eeV1 }
            lastError = error.localizedDescription
        }
        if let selectedItemId {
            selectedItemDetail = try? bridge.getItem(id: selectedItemId)
        } else {
            selectedItemDetail = nil
        }
        notifyVaultLocked()
    }

    public func configureSync(_ config: WorkspaceSyncConfig) throws {
        try bridge.configureSync(config)
        syncStatus.isConfigured = true
        syncStatus.lastError = nil
    }

    public func triggerSync() async {
        if syncStatus.isSyncing {
            return
        }
        syncStatus.isSyncing = true
        syncStatus.lastError = nil
        defer { syncStatus.isSyncing = false }

        do {
            let report = try await bridge.triggerSyncAsync()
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

    private func applySnapshot(_ snapshot: WorkspaceColdStartSnapshot) {
        let wasUnlocked = vaultUnlocked
        folders = snapshot.folders
        tags = snapshot.tags
        items = snapshot.recentItems
        activeTheme = snapshot.theme
        keymapMode = snapshot.keymapMode
        vaultConfigured = snapshot.vaultConfigured
        vaultUnlocked = snapshot.vaultUnlocked
        pinConfigured = snapshot.pinConfigured
        syncStatus.outboxPending = snapshot.outboxPending
        syncStatus.lastSyncedSeq = snapshot.lastSyncedSeq

        if !snapshot.vaultUnlocked {
            if wasUnlocked {
                searchQuery = ""
                searchHits = []
            } else if searchHits.contains(where: { $0.fromVault }) {
                searchHits.removeAll { $0.fromVault }
            }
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
            return
        }
        searchHits = try bridge.search(query: trimmed, folderId: selectedFolderId)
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
}

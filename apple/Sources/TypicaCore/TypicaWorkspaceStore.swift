import Foundation
import Observation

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

    public init(bridge: TypicaWorkspaceBridge) {
        self.bridge = bridge
    }

    public func bootstrapColdStart(recentLimit: UInt32 = 50) throws {
        let timing = try bridge.loadColdStartSnapshot(recentLimit: recentLimit)
        applySnapshot(timing.snapshot)
        coldStartLatencyMs = timing.elapsedMilliseconds
        commands = TypicaWorkspaceBridge.listCommands()
        syncStatus.lastRefreshedAt = Date()
        lastError = nil
    }

    public func refreshFromStorage(recentLimit: UInt32 = 50) async {
        do {
            let snapshot = try await bridge.backgroundSnapshot(recentLimit: recentLimit)
            applySnapshot(snapshot)
            try reloadFilteredItems()
            if let currentId = selectedItemId {
                selectedItemDetail = try bridge.getItem(id: currentId)
            }
            syncStatus.lastRefreshedAt = Date()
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
            lastError = nil
        } catch {
            lastError = error.localizedDescription
        }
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
    }

    public func selectItem(_ itemId: String?) {
        selectedItemId = itemId
        do {
            try bridge.setLastOpenItemId(itemId)
            if let itemId {
                selectedItemDetail = try bridge.getItem(id: itemId)
            } else {
                selectedItemDetail = nil
            }
            lastError = nil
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
        return created
    }

    @discardableResult
    public func createQuickCapture(text: String, kind: ItemKind = .markdown) throws -> WorkspaceItemDetail {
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
            folderId: selectedFolderId
        )
    }

    public func updateSelectedItem(
        title: String?,
        content: String?,
        pinned: Bool? = nil
    ) throws {
        guard let current = selectedItemDetail else {
            return
        }
        let updated = try bridge.patchItem(
            id: current.item.id,
            patch: WorkspaceItemPatch(
                title: title,
                contentInline: content,
                pinned: pinned,
                baseRevision: current.item.revision
            )
        )
        selectedItemDetail = updated
        try reloadFilteredItems()
        syncStatus.outboxPending = try bridge.outboxPendingCount()
        lastError = nil
    }

    public func deleteItem(id: String, permanent: Bool = false) throws {
        try bridge.deleteItem(id: id, permanent: permanent)
        if selectedItemId == id {
            selectedItemId = nil
            selectedItemDetail = nil
            try? bridge.setLastOpenItemId(nil)
        }
        try reloadFilteredItems()
        syncStatus.outboxPending = try bridge.outboxPendingCount()
        lastError = nil
    }

    @discardableResult
    public func createFolder(
        name: String,
        parentId: String? = nil,
        isVault: Bool = false
    ) throws -> WorkspaceFolder {
        let created = try bridge.createFolder(name: name, parentId: parentId, isVault: isVault)
        folders = try bridge.listFolders()
        syncStatus.outboxPending = try bridge.outboxPendingCount()
        lastError = nil
        return created
    }

    @discardableResult
    public func createTag(name: String, color: String? = nil) throws -> WorkspaceTag {
        let created = try bridge.createTag(name: name, color: color)
        tags = try bridge.listTags()
        syncStatus.outboxPending = try bridge.outboxPendingCount()
        lastError = nil
        return created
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
        let unlocked = try bridge.unlockVault(passphrase: passphrase)
        vaultUnlocked = bridge.isVaultUnlocked()
        if unlocked {
            try reloadFilteredItems()
            if let selectedItemId {
                selectedItemDetail = try bridge.getItem(id: selectedItemId)
            }
        }
        return unlocked
    }

    public func lockVault() {
        bridge.lockVault()
        vaultUnlocked = bridge.isVaultUnlocked()
        try? reloadFilteredItems()
        if let selectedItemId {
            selectedItemDetail = try? bridge.getItem(id: selectedItemId)
        }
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

    private func reloadFilteredItems() throws {
        if let tagName = selectedTagName {
            let all = try bridge.listItems(WorkspaceItemFilter(limit: 200))
            var matched: [WorkspaceItem] = []
            for item in all {
                if let detail = try bridge.getItem(id: item.id),
                   detail.tags.contains(where: { $0.name == tagName }) {
                    matched.append(detail.item)
                }
            }
            items = matched
            return
        }

        items = try bridge.listItems(
            WorkspaceItemFilter(
                folderId: selectedFolderId,
                pinnedOnly: pinnedOnlyFilter,
                limit: 200
            )
        )
    }
}

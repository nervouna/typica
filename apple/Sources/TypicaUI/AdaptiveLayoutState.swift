import Foundation
import Observation
import TypicaCore
import TypicaEditor

public enum WorkspaceLayoutMode: String, Equatable, Sendable {
    case compact
    case medium
    case regular
}

public enum WorkspaceSplitVisibility: String, Equatable, Sendable {
    case all
    case doubleColumn
    case detailOnly
}

public enum CompactNavigationRoute: Hashable, Sendable {
    case folder(String?)
    case item(String)
}

public enum WorkspacePaneFocus: String, Equatable, Sendable {
    case sidebar
    case list
    case editor
    case inspector
}

public enum EditorPresentationMode: String, CaseIterable, Equatable, Sendable {
    case livePreview
    case source
    case split

    public var displayTitle: String {
        switch self {
        case .livePreview: return "Live"
        case .source: return "Source"
        case .split: return "Split"
        }
    }
}

public enum WorkspaceSplitOrientation: String, Equatable, Sendable {
    case none
    case horizontal
    case vertical
}

public enum VimSearchDirection: String, Equatable, Sendable {
    case forward
    case backward
}

public struct SplitPaneEditorState: Equatable, Sendable {
    public var itemId: String?
    public var selectionStart: Int
    public var selectionLength: Int
    public var scrollOffset: Double
    public var splitPreviewScrollOffset: Double

    public init(
        itemId: String? = nil,
        selectionStart: Int = 0,
        selectionLength: Int = 0,
        scrollOffset: Double = 0,
        splitPreviewScrollOffset: Double = 0
    ) {
        self.itemId = itemId
        self.selectionStart = selectionStart
        self.selectionLength = selectionLength
        self.scrollOffset = scrollOffset
        self.splitPreviewScrollOffset = splitPreviewScrollOffset
    }
}

@MainActor
@Observable
public final class WorkspaceLayoutState: TypicaWorkspaceStoreObserver {
    public private(set) var mode: WorkspaceLayoutMode
    public var splitVisibility: WorkspaceSplitVisibility
    public var selectedFolderId: String?
    public var selectedItemId: String?
    public var editorTitleDraft: String = ""
    public var editorContentDraft: String = "" {
        didSet {
            if isEditorFindPresented || !editorFindQuery.isEmpty {
                refreshEditorFindMatches(syncSelection: false)
            }
        }
    }
    public private(set) var editorDraftBaseRevision: UInt64?
    public private(set) var editorCleanTitle: String = ""
    public private(set) var editorCleanContent: String = ""
    public private(set) var editorDraftLocked: Bool = false
    public var editorSelectionStart: Int = 0
    public var editorSelectionLength: Int = 0
    public var editorScrollOffset: Double = 0
    public var editorSplitPreviewScrollOffset: Double = 0
    public var isEditorFocused: Bool = false {
        didSet {
            if isEditorFocused {
                focusedPane = .editor
                isSearchFocused = false
            }
        }
    }
    public var editorPresentationMode: EditorPresentationMode = .livePreview {
        didSet {
            if editorPresentationMode != .split {
                lastNonSplitEditorMode = editorPresentationMode
            }
        }
    }
    public var isEditorFindPresented: Bool = false
    public var isEditorReplacePresented: Bool = false
    public var editorFindQuery: String = ""
    public var editorReplaceQuery: String = ""
    public var isEditorFindCaseSensitive: Bool = false
    public private(set) var editorFindMatchRanges: [NSRange] = []
    public private(set) var editorFindActiveMatchIndex: Int?
    public private(set) var editorFindActiveMatchRange: NSRange?
    public private(set) var editorFindRevealToken: Int = 0
    public private(set) var editorFindFocusToken: Int = 0
    public var vimSearchDirection: VimSearchDirection = .forward
    public var isEditorFindPromptBackward: Bool = false
    public var isInspectorPresented: Bool = false
    public var isCommandPalettePresented: Bool = false
    public var isSettingsPresented: Bool = false
    public var isAuthPresented: Bool = false
    #if os(macOS)
    public internal(set) var collectionSession: MacCollectionSession?
    #endif
    public var isShareSheetPresented: Bool = false
    public var isExportSheetPresented: Bool = false
    public var isGraphPresented: Bool = false
    public var isConfigPresented: Bool = false
    public var commandPaletteQuery: String = ""
    public var isSearchFocused: Bool = false {
        didSet {
            if isSearchFocused {
                focusedPane = .list
                isEditorFocused = false
            }
        }
    }
    public var focusedPane: WorkspacePaneFocus?
    public private(set) var focusRequestToken: Int = 0
    public private(set) var openTabItemIds: [String] = []
    public private(set) var navigationBackStack: [String] = []
    public private(set) var navigationForwardStack: [String] = []
    public private(set) var tabTitlesByItemId: [String: String] = [:]
    public var lastDispatchedCommandId: String?
    public var compactPath: [CompactNavigationRoute] = []
    public private(set) var splitOrientation: WorkspaceSplitOrientation = .none
    public private(set) var activeSplitPaneIndex: Int = 0
    public private(set) var primaryPaneItemId: String?
    public private(set) var secondaryPaneItemId: String?
    public private(set) var primaryPaneEditorState = SplitPaneEditorState()
    public private(set) var secondaryPaneEditorState = SplitPaneEditorState()

    @ObservationIgnored public let editorReplaceBridge = TypicaEditorReplaceBridge()
    @ObservationIgnored private var isApplyingHistoryOrTabTransition: Bool = false
    @ObservationIgnored private var isApplyingSplitPaneTransition: Bool = false
    private var userHidSidebar: Bool = false
    private var lastNonSplitEditorMode: EditorPresentationMode = .livePreview

    public var canNavigateBack: Bool {
        !navigationBackStack.isEmpty
    }

    public var canNavigateForward: Bool {
        !navigationForwardStack.isEmpty
    }

    public var isSplitActive: Bool {
        splitOrientation != .none
    }

    public var activeSplitPaneItemId: String? {
        guard isSplitActive else {
            return selectedItemId
        }
        return activeSplitPaneIndex == 0 ? primaryPaneItemId : secondaryPaneItemId
    }

    public var inactiveSplitPaneItemId: String? {
        guard isSplitActive else {
            return nil
        }
        return activeSplitPaneIndex == 0 ? secondaryPaneItemId : primaryPaneItemId
    }

    public var editorFindMatchCount: Int {
        editorFindMatchRanges.count
    }

    public var hasPresentedModal: Bool {
        #if os(macOS)
        if collectionSession != nil { return true }
        #endif
        return isCommandPalettePresented
            || isSettingsPresented
            || isAuthPresented
            || isShareSheetPresented
            || isExportSheetPresented
            || isGraphPresented
            || isConfigPresented
    }

    public var isEditorDraftDirty: Bool {
        guard selectedItemId != nil, !editorDraftLocked else {
            return false
        }
        return editorTitleDraft != editorCleanTitle || editorContentDraft != editorCleanContent
    }

    public init(initialWidth: Double = 1200) {
        let initialMode = Self.resolveMode(width: initialWidth, isCompactSizeClass: false)
        self.mode = initialMode
        self.splitVisibility = Self.defaultVisibility(for: initialMode)
    }

    public func bind(to store: TypicaWorkspaceStore) {
        store.addObserver(self)
        guard !store.isAppLocked else {
            withoutHistoryRecording {
                selectItem(nil)
            }
            resetNavigationAndFocusState()
            #if os(macOS)
            collectionSession = nil
            #endif
            selectedFolderId = nil
            isCommandPalettePresented = false
            isInspectorPresented = false
            isSettingsPresented = false
            isAuthPresented = false
            isShareSheetPresented = false
            isExportSheetPresented = false
            isGraphPresented = false
            isConfigPresented = false
            return
        }
        selectedFolderId = store.selectedFolderId
        reconcile(with: store.selectedItemDetail)
        workspaceStoreDidReloadItems(store)
    }

    public func updateContainerMetrics(width: Double, isCompactSizeClass: Bool = false) {
        let nextMode = Self.resolveMode(width: width, isCompactSizeClass: isCompactSizeClass)
        if nextMode == mode {
            return
        }
        mode = nextMode
        if !userHidSidebar {
            splitVisibility = Self.defaultVisibility(for: nextMode)
        }
        if nextMode == .compact, let activeId = selectedItemId {
            if compactPath.last != .item(activeId) {
                compactPath.append(.item(activeId))
            }
        }
    }

    public func selectFolder(_ folderId: String?) {
        selectedFolderId = folderId
        if mode == .compact {
            compactPath = [.folder(folderId)]
        }
    }

    public func selectItem(
        _ itemId: String?,
        title: String = "",
        content: String = "",
        baseRevision: UInt64? = nil,
        isLocked: Bool = false
    ) {
        let previousItemId = selectedItemId
        let changed = previousItemId != itemId
        if changed && !isApplyingHistoryOrTabTransition {
            navigationForwardStack.removeAll()
            if let previousItemId, navigationBackStack.last != previousItemId {
                navigationBackStack.append(previousItemId)
            }
        }
        selectedItemId = itemId
        if isSplitActive {
            if activeSplitPaneIndex == 0 {
                primaryPaneItemId = itemId
            } else {
                secondaryPaneItemId = itemId
            }
        } else {
            primaryPaneItemId = itemId
            secondaryPaneItemId = nil
            activeSplitPaneIndex = 0
        }
        if let itemId {
            if !openTabItemIds.contains(itemId) {
                openTabItemIds.append(itemId)
            }
            if !isLocked && (!title.isEmpty || tabTitlesByItemId[itemId] == nil) {
                tabTitlesByItemId[itemId] = title
            }
        }
        if itemId == nil || isLocked {
            editorTitleDraft = ""
            editorContentDraft = ""
            editorCleanTitle = ""
            editorCleanContent = ""
            editorDraftBaseRevision = itemId == nil ? nil : baseRevision
            editorDraftLocked = itemId != nil && isLocked
            if isEditorFocused {
                isEditorFocused = false
            }
        } else {
            editorTitleDraft = title
            editorContentDraft = content
            editorCleanTitle = title
            editorCleanContent = content
            editorDraftBaseRevision = baseRevision
            editorDraftLocked = false
        }
        if isApplyingSplitPaneTransition {
            let targetPaneState = activeSplitPaneIndex == 0 ? primaryPaneEditorState : secondaryPaneEditorState
            restoreEditorState(from: targetPaneState, expectedItemId: itemId)
        } else if changed {
            editorSelectionStart = 0
            editorSelectionLength = 0
            editorScrollOffset = 0
            editorSplitPreviewScrollOffset = 0
            let resetState = SplitPaneEditorState(itemId: itemId)
            if isSplitActive {
                setSplitPaneEditorState(resetState, for: activeSplitPaneIndex)
            } else {
                primaryPaneEditorState = resetState
                secondaryPaneEditorState = SplitPaneEditorState()
            }
        } else {
            saveActiveSplitPaneEditorState()
        }
        if itemId == nil || isLocked {
            clearEditorFindState(closeBar: true, clearQueries: false)
        } else if changed || isEditorFindPresented || !editorFindQuery.isEmpty {
            refreshEditorFindMatches(syncSelection: false)
        }
        if let itemId {
            ensureCompactItemRouteIfNeeded(itemId)
        }
    }

    public func applyItemDetail(_ detail: WorkspaceItemDetail?) {
        guard let detail else {
            selectItem(nil)
            return
        }
        tabTitlesByItemId[detail.item.id] = detail.item.title
        selectItem(
            detail.item.id,
            title: detail.item.title,
            content: detail.item.contentInline ?? "",
            baseRevision: detail.item.revision,
            isLocked: detail.item.decryptionLocked
        )
    }

    public func ensureCompactItemRouteIfNeeded(_ itemId: String) {
        if mode == .compact, compactPath.last != .item(itemId) {
            compactPath.removeAll {
                if case .item = $0 { return true }
                return false
            }
            compactPath.append(.item(itemId))
        }
    }

    public func redactLockedDraft(baseRevision: UInt64? = nil) {
        editorTitleDraft = ""
        editorContentDraft = ""
        editorCleanTitle = ""
        editorCleanContent = ""
        editorDraftLocked = true
        if isEditorFocused {
            isEditorFocused = false
        }
        if let baseRevision {
            editorDraftBaseRevision = baseRevision
        }
        clearEditorFindState(closeBar: true, clearQueries: false)
    }

    public func reconcile(with detail: WorkspaceItemDetail?) {
        guard let detail else {
            if selectedItemId != nil && (!isEditorDraftDirty || editorDraftLocked) {
                selectItem(nil)
            }
            return
        }

        if detail.item.id != selectedItemId {
            applyItemDetail(detail)
            return
        }

        tabTitlesByItemId[detail.item.id] = detail.item.title

        if detail.item.decryptionLocked {
            if !editorDraftLocked
                || !editorTitleDraft.isEmpty
                || !editorContentDraft.isEmpty
                || !editorCleanTitle.isEmpty
                || !editorCleanContent.isEmpty
                || editorDraftBaseRevision != detail.item.revision {
                redactLockedDraft(baseRevision: detail.item.revision)
            }
            return
        }

        let nextTitle = detail.item.title
        let nextContent = detail.item.contentInline ?? ""

        if editorDraftLocked {
            editorTitleDraft = nextTitle
            editorContentDraft = nextContent
            editorCleanTitle = nextTitle
            editorCleanContent = nextContent
            editorDraftBaseRevision = detail.item.revision
            editorDraftLocked = false
            return
        }

        if !isEditorDraftDirty {
            if editorTitleDraft != nextTitle
                || editorContentDraft != nextContent
                || editorCleanTitle != nextTitle
                || editorCleanContent != nextContent
                || editorDraftBaseRevision != detail.item.revision {
                editorTitleDraft = nextTitle
                editorContentDraft = nextContent
                editorCleanTitle = nextTitle
                editorCleanContent = nextContent
                editorDraftBaseRevision = detail.item.revision
            }
        }
    }

    public func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didUpdateSelection detail: WorkspaceItemDetail?,
        vaultUnlocked: Bool
    ) {
        if !vaultUnlocked && detail == nil && selectedItemId != nil {
            redactLockedDraft()
            editorDraftBaseRevision = nil
            return
        }
        reconcile(with: detail)
    }

    public func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didCommitItem detail: WorkspaceItemDetail
    ) {
        tabTitlesByItemId[detail.item.id] = detail.item.title
        if selectedItemId == detail.item.id {
            applyItemDetail(detail)
        }
    }

    public func workspaceStore(
        _ store: TypicaWorkspaceStore,
        prepareForRevisionRestoreOfItem itemId: String
    ) throws {
        guard selectedItemId == itemId,
              let detail = store.selectedItemDetail,
              detail.item.id == itemId else {
            return
        }
        if detail.item.decryptionLocked || editorDraftLocked {
            throw WorkspaceError.vaultLocked("Unlock Privacy Vault before restoring this item.")
        }
        guard isEditorDraftDirty else {
            return
        }
        let updated = try store.updateSelectedItem(
            title: editorTitleDraft,
            content: editorContentDraft,
            baseRevision: editorDraftBaseRevision ?? detail.item.revision
        )
        if let updated {
            applyItemDetail(updated)
        }
    }

    public func workspaceStoreDidLockVault(_ store: TypicaWorkspaceStore) {
        let paneIds = [primaryPaneItemId, secondaryPaneItemId].compactMap { $0 }
        for trackedId in Set(openTabItemIds).union(paneIds) {
            if let detail = try? store.bridge.getItem(id: trackedId) {
                tabTitlesByItemId[trackedId] = detail.item.title
            } else if store.isItemIdVaultIsolated(trackedId) {
                tabTitlesByItemId.removeValue(forKey: trackedId)
            }
        }
        if let detail = store.selectedItemDetail {
            if detail.item.decryptionLocked || detail.item.encryptionMode == .e2eeV1 {
                redactLockedDraft(baseRevision: detail.item.revision)
            } else {
                reconcile(with: detail)
            }
        } else {
            redactLockedDraft()
            editorDraftBaseRevision = nil
        }
    }

    public func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didDeleteItems itemIds: Set<String>,
        permanent: Bool
    ) {
        for itemId in itemIds {
            removeItemFromNavigation(itemId)
            if selectedItemId == itemId {
                withoutHistoryRecording {
                    selectItem(nil)
                }
            }
        }
    }

    public func workspaceStoreDidReloadItems(_ store: TypicaWorkspaceStore) {
        let itemsById = Dictionary(uniqueKeysWithValues: store.items.map { ($0.id, $0) })
        let paneIds = [primaryPaneItemId, secondaryPaneItemId].compactMap { $0 }
        let trackedIds = Set(openTabItemIds)
            .union(navigationBackStack)
            .union(navigationForwardStack)
            .union(paneIds)
        for itemId in trackedIds {
            if let item = itemsById[itemId] {
                if item.deletedAt != nil && !store.trashOnlyFilter {
                    removeItemFromNavigation(itemId)
                    if selectedItemId == itemId {
                        withoutHistoryRecording {
                            selectItem(nil)
                        }
                    }
                } else {
                    tabTitlesByItemId[itemId] = item.title
                }
            } else if let detail = try? store.bridge.getItem(id: itemId),
                      detail.item.deletedAt == nil || store.trashOnlyFilter {
                tabTitlesByItemId[itemId] = detail.item.title
            } else {
                removeItemFromNavigation(itemId)
                if selectedItemId == itemId {
                    withoutHistoryRecording {
                        selectItem(nil)
                    }
                }
            }
        }
        if let selectedId = selectedItemId,
           !trackedIds.contains(selectedId) {
            if let detail = try? store.bridge.getItem(id: selectedId),
               detail.item.deletedAt == nil || store.trashOnlyFilter {
                tabTitlesByItemId[selectedId] = detail.item.title
            } else {
                withoutHistoryRecording {
                    selectItem(nil)
                }
            }
        }
    }

    public func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didUpdateFilterSelectedFolderId folderId: String?
    ) {
        selectedFolderId = folderId
    }

    public func workspaceStoreDidLockApp(_ store: TypicaWorkspaceStore) {
        withoutHistoryRecording {
            selectItem(nil)
        }
        resetNavigationAndFocusState()
        #if os(macOS)
        collectionSession = nil
        #endif
        selectedFolderId = nil
        isCommandPalettePresented = false
        isInspectorPresented = false
        isSettingsPresented = false
        isAuthPresented = false
        isShareSheetPresented = false
        isExportSheetPresented = false
        isGraphPresented = false
        isConfigPresented = false
        clearEditorFindState(closeBar: true, clearQueries: true)
    }

    public func toggleSidebar() {
        if splitVisibility == .detailOnly {
            userHidSidebar = false
            splitVisibility = Self.defaultVisibility(for: mode)
        } else {
            userHidSidebar = true
            splitVisibility = .detailOnly
            if focusedPane == .sidebar || focusedPane == .list {
                focusedPane = selectedItemId != nil ? .editor : nil
            }
        }
    }

    public func toggleInspector() {
        isInspectorPresented.toggle()
        if !isInspectorPresented && focusedPane == .inspector {
            focusedPane = selectedItemId != nil ? .editor : nil
        }
    }

    public func focusPane(_ pane: WorkspacePaneFocus) {
        focusedPane = pane
        focusRequestToken &+= 1
        switch pane {
        case .sidebar:
            isEditorFocused = false
            isSearchFocused = false
            if mode == .compact {
                compactPath = []
            } else if splitVisibility == .detailOnly {
                userHidSidebar = false
                splitVisibility = Self.defaultVisibility(for: mode)
            }
        case .list:
            isEditorFocused = false
            isSearchFocused = false
            if mode == .compact {
                compactPath = [.folder(selectedFolderId)]
            } else if splitVisibility == .detailOnly {
                userHidSidebar = false
                splitVisibility = Self.defaultVisibility(for: mode)
            }
        case .editor:
            isSearchFocused = false
            isEditorFocused = selectedItemId != nil && !editorDraftLocked
            if mode == .compact, let activeId = selectedItemId {
                ensureCompactItemRouteIfNeeded(activeId)
            }
        case .inspector:
            isEditorFocused = false
            isSearchFocused = false
            isInspectorPresented = true
        }
    }

    @discardableResult
    public func withoutHistoryRecording<T>(_ body: () -> T) -> T {
        let previous = isApplyingHistoryOrTabTransition
        isApplyingHistoryOrTabTransition = true
        defer { isApplyingHistoryOrTabTransition = previous }
        return body()
    }

    @discardableResult
    public func navigateBack(using selectHandler: ((String) -> Bool)? = nil) -> Bool {
        navigateHistory(forward: false, using: selectHandler)
    }

    @discardableResult
    public func navigateForward(using selectHandler: ((String) -> Bool)? = nil) -> Bool {
        navigateHistory(forward: true, using: selectHandler)
    }

    public func tabTargetId(forward: Bool) -> String? {
        guard !openTabItemIds.isEmpty else {
            return nil
        }
        guard let currentId = selectedItemId,
              let currentIndex = openTabItemIds.firstIndex(of: currentId) else {
            return forward ? openTabItemIds.first : openTabItemIds.last
        }
        let step = forward ? 1 : -1
        let nextIndex = (currentIndex + step + openTabItemIds.count) % openTabItemIds.count
        return openTabItemIds[nextIndex]
    }

    @discardableResult
    public func closeTab(
        _ itemId: String? = nil,
        using selectHandler: ((String?) -> Bool)? = nil
    ) -> Bool {
        guard let targetId = itemId ?? selectedItemId else {
            return false
        }
        if let removedIndex = openTabItemIds.firstIndex(of: targetId) {
            var remaining = openTabItemIds
            remaining.remove(at: removedIndex)
            openTabItemIds = remaining
            tabTitlesByItemId.removeValue(forKey: targetId)
            if targetId != selectedItemId {
                clearPaneItemMatching(targetId)
                return true
            }
            var searchIndex = removedIndex
            while !remaining.isEmpty {
                let fallbackIndex = min(searchIndex, remaining.count - 1)
                let fallbackId = remaining[fallbackIndex]
                let accepted = withoutHistoryRecording {
                    if let selectHandler {
                        return selectHandler(fallbackId)
                    }
                    selectItem(fallbackId)
                    return true
                }
                if accepted {
                    clearInactivePaneItemMatching(targetId)
                    trimAdjacentTopHistoryMatchingCurrentSelection()
                    return true
                }
                remaining.remove(at: fallbackIndex)
                openTabItemIds = remaining
                tabTitlesByItemId.removeValue(forKey: fallbackId)
                navigationBackStack = Self.filteringHistory(navigationBackStack, removing: fallbackId)
                navigationForwardStack = Self.filteringHistory(navigationForwardStack, removing: fallbackId)
                searchIndex = fallbackIndex
            }
            return withoutHistoryRecording {
                let cleared: Bool
                if let selectHandler {
                    cleared = selectHandler(nil)
                } else {
                    selectItem(nil)
                    cleared = true
                }
                clearInactivePaneItemMatching(targetId)
                return cleared
            }
        }
        guard targetId == selectedItemId else {
            return false
        }
        tabTitlesByItemId.removeValue(forKey: targetId)
        return withoutHistoryRecording {
            let cleared: Bool
            if let selectHandler {
                cleared = selectHandler(nil)
            } else {
                selectItem(nil)
                cleared = true
            }
            clearInactivePaneItemMatching(targetId)
            return cleared
        }
    }

    public func tabTitle(for itemId: String, store: TypicaWorkspaceStore) -> String {
        if store.selectedItemDetail?.item.id == itemId {
            if selectedItemId == itemId && !editorDraftLocked {
                let draftTitle = editorTitleDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                return draftTitle.isEmpty ? "Untitled" : draftTitle
            }
            let detailTitle = store.selectedItemDetail?.item.title.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            return detailTitle.isEmpty ? "Untitled" : detailTitle
        }
        if let item = store.items.first(where: { $0.id == itemId }) {
            let title = item.title.trimmingCharacters(in: .whitespacesAndNewlines)
            return title.isEmpty ? "Untitled" : title
        }
        if let cachedTitle = tabTitlesByItemId[itemId] {
            let title = cachedTitle.trimmingCharacters(in: .whitespacesAndNewlines)
            return title.isEmpty ? "Untitled" : title
        }
        if let item = (try? store.bridge.getItem(id: itemId))?.item {
            let title = item.title.trimmingCharacters(in: .whitespacesAndNewlines)
            return title.isEmpty ? "Untitled" : title
        }
        return "Item"
    }

    public func removeItemFromNavigation(_ itemId: String) {
        openTabItemIds.removeAll { $0 == itemId }
        tabTitlesByItemId.removeValue(forKey: itemId)
        clearPaneItemMatching(itemId)
        navigationBackStack = Self.filteringHistory(navigationBackStack, removing: itemId)
        navigationForwardStack = Self.filteringHistory(navigationForwardStack, removing: itemId)
        trimAdjacentTopHistoryMatchingCurrentSelection()
    }

    public func splitPaneEditorState(for paneIndex: Int) -> SplitPaneEditorState {
        let paneItemId = paneIndex == 0 ? primaryPaneItemId : (paneIndex == 1 ? secondaryPaneItemId : nil)
        if !isSplitActive || paneIndex == activeSplitPaneIndex {
            return SplitPaneEditorState(
                itemId: paneItemId ?? selectedItemId,
                selectionStart: editorSelectionStart,
                selectionLength: editorSelectionLength,
                scrollOffset: editorScrollOffset,
                splitPreviewScrollOffset: editorSplitPreviewScrollOffset
            )
        }
        if paneIndex == 0 {
            return primaryPaneEditorState
        }
        if paneIndex == 1 {
            return secondaryPaneEditorState
        }
        return SplitPaneEditorState()
    }

    public func updateSplitPaneEditorState(
        paneIndex: Int,
        selectionStart: Int? = nil,
        selectionLength: Int? = nil,
        scrollOffset: Double? = nil,
        splitPreviewScrollOffset: Double? = nil
    ) {
        guard paneIndex == 0 || paneIndex == 1 else {
            return
        }
        if !isSplitActive || paneIndex == activeSplitPaneIndex {
            if let selectionStart {
                editorSelectionStart = selectionStart
            }
            if let selectionLength {
                editorSelectionLength = selectionLength
            }
            if let scrollOffset {
                editorScrollOffset = scrollOffset
            }
            if let splitPreviewScrollOffset {
                editorSplitPreviewScrollOffset = splitPreviewScrollOffset
            }
            let updated = SplitPaneEditorState(
                itemId: paneIndex == 0 ? (primaryPaneItemId ?? selectedItemId) : (secondaryPaneItemId ?? selectedItemId),
                selectionStart: editorSelectionStart,
                selectionLength: editorSelectionLength,
                scrollOffset: editorScrollOffset,
                splitPreviewScrollOffset: editorSplitPreviewScrollOffset
            )
            setSplitPaneEditorState(updated, for: paneIndex)
            return
        }
        var state = paneIndex == 0 ? primaryPaneEditorState : secondaryPaneEditorState
        state.itemId = paneIndex == 0 ? primaryPaneItemId : secondaryPaneItemId
        if let selectionStart {
            state.selectionStart = selectionStart
        }
        if let selectionLength {
            state.selectionLength = selectionLength
        }
        if let scrollOffset {
            state.scrollOffset = scrollOffset
        }
        if let splitPreviewScrollOffset {
            state.splitPreviewScrollOffset = splitPreviewScrollOffset
        }
        setSplitPaneEditorState(state, for: paneIndex)
    }

    public func splitWindowBelow() {
        applySplit(orientation: .vertical)
    }

    public func splitWindowRight() {
        applySplit(orientation: .horizontal)
    }

    @discardableResult
    public func deleteOtherWindows(
        using selectHandler: ((String?) -> Bool)? = nil
    ) -> Bool {
        guard splitOrientation != .none else {
            return false
        }
        saveActiveSplitPaneEditorState()
        let survivingPaneIndex = activeSplitPaneIndex
        let survivingItemId = survivingPaneIndex == 0
            ? (primaryPaneItemId ?? selectedItemId)
            : (secondaryPaneItemId ?? selectedItemId)
        var survivingState = survivingPaneIndex == 0 ? primaryPaneEditorState : secondaryPaneEditorState
        if survivingState.itemId != survivingItemId {
            survivingState = SplitPaneEditorState(itemId: survivingItemId)
        }
        splitOrientation = .none
        activeSplitPaneIndex = 0
        primaryPaneItemId = survivingItemId
        secondaryPaneItemId = nil
        primaryPaneEditorState = survivingState
        secondaryPaneEditorState = SplitPaneEditorState()
        applySplitPaneSelection(survivingItemId, paneIndex: 0, using: selectHandler)
        focusActiveEditorPane()
        return true
    }

    @discardableResult
    public func otherWindow(
        using selectHandler: ((String?) -> Bool)? = nil
    ) -> Bool {
        guard splitOrientation != .none else {
            return false
        }
        let nextIndex = activeSplitPaneIndex == 0 ? 1 : 0
        return focusSplitPane(index: nextIndex, using: selectHandler)
    }

    @discardableResult
    public func focusSplitPane(
        index: Int,
        using selectHandler: ((String?) -> Bool)? = nil
    ) -> Bool {
        guard splitOrientation != .none, index == 0 || index == 1 else {
            return false
        }
        let targetItemId = index == 0 ? primaryPaneItemId : secondaryPaneItemId
        if activeSplitPaneIndex == index {
            focusActiveEditorPane()
            return true
        }
        saveActiveSplitPaneEditorState()
        activeSplitPaneIndex = index
        applySplitPaneSelection(targetItemId, paneIndex: index, using: selectHandler)
        focusActiveEditorPane()
        return true
    }

    @discardableResult
    public func closeSplitPane(
        index: Int,
        using selectHandler: ((String?) -> Bool)? = nil
    ) -> Bool {
        guard splitOrientation != .none, index == 0 || index == 1 else {
            return false
        }
        saveActiveSplitPaneEditorState()
        let survivingPaneIndex = index == 0 ? 1 : 0
        let survivingItemId = survivingPaneIndex == 0 ? primaryPaneItemId : secondaryPaneItemId
        var survivingState = survivingPaneIndex == 0 ? primaryPaneEditorState : secondaryPaneEditorState
        if survivingState.itemId != survivingItemId {
            survivingState = SplitPaneEditorState(itemId: survivingItemId)
        }
        splitOrientation = .none
        activeSplitPaneIndex = 0
        primaryPaneItemId = survivingItemId
        secondaryPaneItemId = nil
        primaryPaneEditorState = survivingState
        secondaryPaneEditorState = SplitPaneEditorState()
        applySplitPaneSelection(survivingItemId, paneIndex: 0, using: selectHandler)
        focusActiveEditorPane()
        return true
    }

    private func applySplit(orientation: WorkspaceSplitOrientation) {
        guard orientation != .none else {
            return
        }
        if splitOrientation == .none {
            primaryPaneItemId = selectedItemId
            secondaryPaneItemId = selectedItemId
            activeSplitPaneIndex = 0
            let initialPaneState = SplitPaneEditorState(
                itemId: selectedItemId,
                selectionStart: editorSelectionStart,
                selectionLength: editorSelectionLength,
                scrollOffset: editorScrollOffset,
                splitPreviewScrollOffset: editorSplitPreviewScrollOffset
            )
            primaryPaneEditorState = initialPaneState
            secondaryPaneEditorState = initialPaneState
        } else {
            saveActiveSplitPaneEditorState()
        }
        splitOrientation = orientation
        focusActiveEditorPane()
    }

    private func applySplitPaneSelection(
        _ targetItemId: String?,
        paneIndex: Int,
        using selectHandler: ((String?) -> Bool)?
    ) {
        let targetPaneState = paneIndex == 0 ? primaryPaneEditorState : secondaryPaneEditorState
        let previousSplitTransition = isApplyingSplitPaneTransition
        isApplyingSplitPaneTransition = true
        defer { isApplyingSplitPaneTransition = previousSplitTransition }

        guard selectedItemId != targetItemId else {
            restoreEditorState(from: targetPaneState, expectedItemId: targetItemId)
            return
        }
        let accepted = withoutHistoryRecording {
            if let selectHandler {
                return selectHandler(targetItemId)
            }
            selectItem(targetItemId)
            return true
        }
        if accepted {
            restoreEditorState(from: targetPaneState, expectedItemId: targetItemId)
        } else if let targetItemId {
            if paneIndex == 0 {
                primaryPaneItemId = nil
                primaryPaneEditorState = SplitPaneEditorState()
            } else {
                secondaryPaneItemId = nil
                secondaryPaneEditorState = SplitPaneEditorState()
            }
            removeItemFromNavigation(targetItemId)
            _ = withoutHistoryRecording {
                if let selectHandler {
                    return selectHandler(nil)
                }
                selectItem(nil)
                return true
            }
            restoreEditorState(from: SplitPaneEditorState(), expectedItemId: nil)
        }
    }

    private func saveActiveSplitPaneEditorState() {
        let paneIndex = isSplitActive ? activeSplitPaneIndex : 0
        let paneItemId = isSplitActive
            ? (paneIndex == 0 ? primaryPaneItemId : secondaryPaneItemId)
            : selectedItemId
        let snapshot = SplitPaneEditorState(
            itemId: paneItemId,
            selectionStart: editorSelectionStart,
            selectionLength: editorSelectionLength,
            scrollOffset: editorScrollOffset,
            splitPreviewScrollOffset: editorSplitPreviewScrollOffset
        )
        setSplitPaneEditorState(snapshot, for: paneIndex)
    }

    private func setSplitPaneEditorState(_ state: SplitPaneEditorState, for paneIndex: Int) {
        if paneIndex == 0 {
            primaryPaneEditorState = state
        } else if paneIndex == 1 {
            secondaryPaneEditorState = state
        }
    }

    private func restoreEditorState(from state: SplitPaneEditorState, expectedItemId: String?) {
        if expectedItemId != nil && state.itemId == expectedItemId {
            editorSelectionStart = state.selectionStart
            editorSelectionLength = state.selectionLength
            editorScrollOffset = state.scrollOffset
            editorSplitPreviewScrollOffset = state.splitPreviewScrollOffset
        } else {
            editorSelectionStart = 0
            editorSelectionLength = 0
            editorScrollOffset = 0
            editorSplitPreviewScrollOffset = 0
        }
    }

    private func focusActiveEditorPane() {
        focusedPane = .editor
        isSearchFocused = false
        isEditorFocused = selectedItemId != nil && !editorDraftLocked
        focusRequestToken &+= 1
    }

    private func clearPaneItemMatching(_ itemId: String) {
        if primaryPaneItemId == itemId {
            primaryPaneItemId = nil
            primaryPaneEditorState = SplitPaneEditorState()
        }
        if secondaryPaneItemId == itemId {
            secondaryPaneItemId = nil
            secondaryPaneEditorState = SplitPaneEditorState()
        }
    }

    private func clearInactivePaneItemMatching(_ itemId: String) {
        if activeSplitPaneIndex == 0 && secondaryPaneItemId == itemId {
            secondaryPaneItemId = nil
            secondaryPaneEditorState = SplitPaneEditorState()
        } else if activeSplitPaneIndex == 1 && primaryPaneItemId == itemId {
            primaryPaneItemId = nil
            primaryPaneEditorState = SplitPaneEditorState()
        }
    }

    public func openCommandPalette() {
        commandPaletteQuery = ""
        isCommandPalettePresented = true
    }

    public func closeCommandPalette() {
        isCommandPalettePresented = false
    }

    public func toggleEditorPreview() {
        switch editorPresentationMode {
        case .livePreview:
            editorPresentationMode = .source
            lastNonSplitEditorMode = .source
        case .source, .split:
            editorPresentationMode = .livePreview
            lastNonSplitEditorMode = .livePreview
        }
    }

    public func toggleEditorSplit() {
        if editorPresentationMode == .split {
            editorPresentationMode = lastNonSplitEditorMode
        } else {
            lastNonSplitEditorMode = editorPresentationMode
            editorPresentationMode = .split
        }
    }

    public func openEditorFind(includeReplace: Bool = false, backward: Bool = false) {
        guard selectedItemId != nil, !editorDraftLocked else {
            return
        }
        isSearchFocused = false
        if isEditorFocused {
            isEditorFocused = false
        }
        isEditorFindPresented = true
        isEditorFindPromptBackward = backward
        if includeReplace {
            isEditorReplacePresented = true
        }
        editorFindRevealToken &+= 1
        editorFindFocusToken &+= 1
        refreshEditorFindMatches(syncSelection: !editorFindQuery.isEmpty)
    }

    public func closeEditorFind() {
        isEditorFindPresented = false
        isEditorReplacePresented = false
        isEditorFindPromptBackward = false
    }

    public func updateEditorFindQuery(_ query: String) {
        editorFindQuery = query
        refreshEditorFindMatches(syncSelection: true)
    }

    public func setEditorFindCaseSensitive(_ caseSensitive: Bool) {
        isEditorFindCaseSensitive = caseSensitive
        refreshEditorFindMatches(syncSelection: true)
    }

    public func refreshEditorFindMatches(syncSelection: Bool = false) {
        guard selectedItemId != nil, !editorDraftLocked, !editorFindQuery.isEmpty else {
            editorFindMatchRanges = []
            editorFindActiveMatchIndex = nil
            editorFindActiveMatchRange = nil
            return
        }
        let matches = computeEditorFindMatches(
            in: editorContentDraft,
            query: editorFindQuery,
            caseSensitive: isEditorFindCaseSensitive
        )
        editorFindMatchRanges = matches
        guard !matches.isEmpty else {
            editorFindActiveMatchIndex = nil
            editorFindActiveMatchRange = nil
            return
        }
        let chosenIndex = resolveActiveMatchIndex(
            in: matches,
            preferredSelection: NSRange(location: editorSelectionStart, length: editorSelectionLength),
            backward: syncSelection && isEditorFindPromptBackward
        )
        editorFindActiveMatchIndex = chosenIndex
        editorFindActiveMatchRange = matches[chosenIndex]
        if syncSelection {
            editorSelectionStart = matches[chosenIndex].location
            editorSelectionLength = matches[chosenIndex].length
        }
    }

    @discardableResult
    public func findNextEditorMatch() -> Bool {
        guard selectedItemId != nil, !editorDraftLocked, !editorFindQuery.isEmpty else {
            refreshEditorFindMatches(syncSelection: false)
            return false
        }
        let matches = computeEditorFindMatches(
            in: editorContentDraft,
            query: editorFindQuery,
            caseSensitive: isEditorFindCaseSensitive
        )
        editorFindMatchRanges = matches
        guard !matches.isEmpty else {
            editorFindActiveMatchIndex = nil
            editorFindActiveMatchRange = nil
            return false
        }
        let currentSel = NSRange(location: editorSelectionStart, length: editorSelectionLength)
        let nextIndex: Int
        if let activeIdx = editorFindActiveMatchIndex,
           activeIdx < matches.count,
           matches[activeIdx] == currentSel {
            nextIndex = (activeIdx + 1) % matches.count
        } else if let idx = matches.firstIndex(where: { $0.location >= editorSelectionStart }) {
            nextIndex = idx
        } else {
            nextIndex = 0
        }
        let range = matches[nextIndex]
        editorFindActiveMatchIndex = nextIndex
        editorFindActiveMatchRange = range
        editorSelectionStart = range.location
        editorSelectionLength = range.length
        editorFindRevealToken &+= 1
        return true
    }

    @discardableResult
    public func findPreviousEditorMatch() -> Bool {
        guard selectedItemId != nil, !editorDraftLocked, !editorFindQuery.isEmpty else {
            refreshEditorFindMatches(syncSelection: false)
            return false
        }
        let matches = computeEditorFindMatches(
            in: editorContentDraft,
            query: editorFindQuery,
            caseSensitive: isEditorFindCaseSensitive
        )
        editorFindMatchRanges = matches
        guard !matches.isEmpty else {
            editorFindActiveMatchIndex = nil
            editorFindActiveMatchRange = nil
            return false
        }
        let currentSel = NSRange(location: editorSelectionStart, length: editorSelectionLength)
        let prevIndex: Int
        if let activeIdx = editorFindActiveMatchIndex,
           activeIdx < matches.count,
           matches[activeIdx] == currentSel {
            prevIndex = (activeIdx - 1 + matches.count) % matches.count
        } else if let idx = matches.lastIndex(where: { $0.location < editorSelectionStart }) {
            prevIndex = idx
        } else {
            prevIndex = matches.count - 1
        }
        let range = matches[prevIndex]
        editorFindActiveMatchIndex = prevIndex
        editorFindActiveMatchRange = range
        editorSelectionStart = range.location
        editorSelectionLength = range.length
        editorFindRevealToken &+= 1
        return true
    }

    @discardableResult
    public func replaceCurrentEditorMatch() -> Bool {
        guard selectedItemId != nil, !editorDraftLocked, !editorFindQuery.isEmpty else {
            refreshEditorFindMatches(syncSelection: false)
            return false
        }
        let matches = computeEditorFindMatches(
            in: editorContentDraft,
            query: editorFindQuery,
            caseSensitive: isEditorFindCaseSensitive
        )
        editorFindMatchRanges = matches
        guard !matches.isEmpty else {
            editorFindActiveMatchIndex = nil
            editorFindActiveMatchRange = nil
            return false
        }
        let currentSel = NSRange(location: editorSelectionStart, length: editorSelectionLength)
        let targetIndex: Int
        if let activeIdx = editorFindActiveMatchIndex,
           activeIdx < matches.count,
           matches[activeIdx] == currentSel {
            targetIndex = activeIdx
        } else {
            targetIndex = resolveActiveMatchIndex(in: matches, preferredSelection: currentSel)
        }
        let targetRange = matches[targetIndex]
        let ns = editorContentDraft as NSString
        let updated = ns.replacingCharacters(in: targetRange, with: editorReplaceQuery)
        let replacementLength = (editorReplaceQuery as NSString).length
        let postCursor = targetRange.location + replacementLength
        editorFindRevealToken &+= 1

        let nextMatches = computeEditorFindMatches(
            in: updated,
            query: editorFindQuery,
            caseSensitive: isEditorFindCaseSensitive
        )
        let nextSelection: NSRange
        let nextActiveIndex: Int?
        let nextActiveRange: NSRange?
        if nextMatches.isEmpty {
            nextActiveIndex = nil
            nextActiveRange = nil
            nextSelection = NSRange(location: min(postCursor, (updated as NSString).length), length: 0)
        } else {
            let nextIdx = nextMatches.firstIndex(where: { $0.location >= postCursor }) ?? 0
            let nextRange = nextMatches[nextIdx]
            nextActiveIndex = nextIdx
            nextActiveRange = nextRange
            nextSelection = nextRange
        }

        if updated != editorContentDraft {
            if let itemId = selectedItemId {
                _ = editorReplaceBridge.applyReplacements(
                    itemId: itemId,
                    expectedText: editorContentDraft,
                    ranges: [targetRange],
                    with: editorReplaceQuery,
                    actionName: "Replace",
                    resultingSelection: nextSelection
                )
            }
            editorContentDraft = updated
        }
        editorFindMatchRanges = nextMatches
        editorFindActiveMatchIndex = nextActiveIndex
        editorFindActiveMatchRange = nextActiveRange
        editorSelectionStart = nextSelection.location
        editorSelectionLength = nextSelection.length
        return true
    }

    @discardableResult
    public func replaceAllEditorMatches() -> Int {
        guard selectedItemId != nil, !editorDraftLocked, !editorFindQuery.isEmpty else {
            refreshEditorFindMatches(syncSelection: false)
            return 0
        }
        let matches = computeEditorFindMatches(
            in: editorContentDraft,
            query: editorFindQuery,
            caseSensitive: isEditorFindCaseSensitive
        )
        editorFindMatchRanges = matches
        guard !matches.isEmpty else {
            editorFindActiveMatchIndex = nil
            editorFindActiveMatchRange = nil
            return 0
        }
        let ns = editorContentDraft as NSString
        let mutable = NSMutableString()
        var cursor = 0
        for range in matches {
            if range.location > cursor {
                mutable.append(ns.substring(with: NSRange(location: cursor, length: range.location - cursor)))
            }
            mutable.append(editorReplaceQuery)
            cursor = NSMaxRange(range)
        }
        if cursor < ns.length {
            mutable.append(ns.substring(from: cursor))
        }
        let updated = mutable as String
        let remaining = computeEditorFindMatches(
            in: updated,
            query: editorFindQuery,
            caseSensitive: isEditorFindCaseSensitive
        )
        let nextSelection: NSRange
        let nextActiveIndex: Int?
        let nextActiveRange: NSRange?
        if remaining.isEmpty {
            nextActiveIndex = nil
            nextActiveRange = nil
            nextSelection = NSRange(location: min(editorSelectionStart, (updated as NSString).length), length: 0)
        } else {
            nextActiveIndex = 0
            nextActiveRange = remaining[0]
            nextSelection = remaining[0]
        }
        if updated != editorContentDraft {
            if let itemId = selectedItemId {
                _ = editorReplaceBridge.applyReplacements(
                    itemId: itemId,
                    expectedText: editorContentDraft,
                    ranges: matches,
                    with: editorReplaceQuery,
                    actionName: "Replace All",
                    resultingSelection: nextSelection
                )
            }
            editorContentDraft = updated
        }
        editorFindMatchRanges = remaining
        editorFindActiveMatchIndex = nextActiveIndex
        editorFindActiveMatchRange = nextActiveRange
        editorSelectionStart = nextSelection.location
        editorSelectionLength = nextSelection.length
        return matches.count
    }

    private func clearEditorFindState(closeBar: Bool, clearQueries: Bool) {
        if closeBar {
            isEditorFindPresented = false
            isEditorReplacePresented = false
            isEditorFindPromptBackward = false
        }
        if clearQueries {
            editorFindQuery = ""
            editorReplaceQuery = ""
        }
        editorFindMatchRanges = []
        editorFindActiveMatchIndex = nil
        editorFindActiveMatchRange = nil
    }

    private func computeEditorFindMatches(in text: String, query: String, caseSensitive: Bool) -> [NSRange] {
        guard !query.isEmpty, !text.isEmpty else {
            return []
        }
        let ns = text as NSString
        let length = ns.length
        let options: NSString.CompareOptions = caseSensitive ? [] : [.caseInsensitive]
        var ranges: [NSRange] = []
        var searchStart = 0
        while searchStart < length {
            let searchRange = NSRange(location: searchStart, length: length - searchStart)
            let found = ns.range(of: query, options: options, range: searchRange)
            if found.location == NSNotFound || found.length == 0 {
                break
            }
            ranges.append(found)
            searchStart = NSMaxRange(found)
        }
        return ranges
    }

    private func resolveActiveMatchIndex(
        in matches: [NSRange],
        preferredSelection: NSRange,
        backward: Bool = false
    ) -> Int {
        if let exact = matches.firstIndex(of: preferredSelection) {
            return exact
        }
        if backward {
            if let preceding = matches.lastIndex(where: { $0.location <= preferredSelection.location }) {
                return preceding
            }
            return matches.count - 1
        }
        if let forward = matches.firstIndex(where: { $0.location >= preferredSelection.location }) {
            return forward
        }
        return 0
    }

    private func navigateHistory(
        forward: Bool,
        using selectHandler: ((String) -> Bool)?
    ) -> Bool {
        let previousId = selectedItemId
        while let candidate = (forward ? navigationForwardStack.popLast() : navigationBackStack.popLast()) {
            if candidate == previousId {
                continue
            }
            let accepted = withoutHistoryRecording {
                if let selectHandler {
                    return selectHandler(candidate)
                }
                selectItem(candidate)
                return true
            }
            if accepted {
                if let previousId {
                    if forward {
                        if navigationBackStack.last != previousId {
                            navigationBackStack.append(previousId)
                        }
                    } else {
                        if navigationForwardStack.last != previousId {
                            navigationForwardStack.append(previousId)
                        }
                    }
                }
                return true
            }
            removeItemFromNavigation(candidate)
        }
        return false
    }

    private func trimAdjacentTopHistoryMatchingCurrentSelection() {
        guard let currentId = selectedItemId else {
            return
        }
        while navigationBackStack.last == currentId {
            navigationBackStack.removeLast()
        }
        while navigationForwardStack.last == currentId {
            navigationForwardStack.removeLast()
        }
    }

    private func resetNavigationAndFocusState() {
        focusedPane = nil
        isEditorFocused = false
        isSearchFocused = false
        vimSearchDirection = .forward
        isEditorFindPromptBackward = false
        openTabItemIds = []
        tabTitlesByItemId = [:]
        navigationBackStack = []
        navigationForwardStack = []
        compactPath = []
        splitOrientation = .none
        activeSplitPaneIndex = 0
        primaryPaneItemId = nil
        secondaryPaneItemId = nil
        primaryPaneEditorState = SplitPaneEditorState()
        secondaryPaneEditorState = SplitPaneEditorState()
    }

    private static func filteringHistory(_ stack: [String], removing targetId: String) -> [String] {
        var filtered: [String] = []
        for id in stack where id != targetId {
            if filtered.last != id {
                filtered.append(id)
            }
        }
        return filtered
    }

    private static func resolveMode(width: Double, isCompactSizeClass: Bool) -> WorkspaceLayoutMode {
        if width <= 0 {
            return isCompactSizeClass ? .compact : .regular
        }
        if width < 600 || (isCompactSizeClass && width < 700) {
            return .compact
        }
        if width < 960 {
            return .medium
        }
        return .regular
    }

    private static func defaultVisibility(for mode: WorkspaceLayoutMode) -> WorkspaceSplitVisibility {
        switch mode {
        case .compact:
            return .all
        case .medium:
            return .doubleColumn
        case .regular:
            return .all
        }
    }
}

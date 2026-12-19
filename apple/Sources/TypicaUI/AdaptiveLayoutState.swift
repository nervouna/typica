import Foundation
import Observation
import TypicaCore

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

@MainActor
@Observable
public final class WorkspaceLayoutState: TypicaWorkspaceStoreObserver {
    public private(set) var mode: WorkspaceLayoutMode
    public var splitVisibility: WorkspaceSplitVisibility
    public var selectedFolderId: String?
    public var selectedItemId: String?
    public var editorTitleDraft: String = ""
    public var editorContentDraft: String = ""
    public private(set) var editorDraftBaseRevision: UInt64?
    public private(set) var editorCleanTitle: String = ""
    public private(set) var editorCleanContent: String = ""
    public private(set) var editorDraftLocked: Bool = false
    public var editorSelectionStart: Int = 0
    public var editorSelectionLength: Int = 0
    public var editorScrollOffset: Double = 0
    public var isEditorFocused: Bool = false
    public var isInspectorPresented: Bool = false
    public var isCommandPalettePresented: Bool = false
    public var isSettingsPresented: Bool = false
    public var isAuthPresented: Bool = false
    public var isShareSheetPresented: Bool = false
    public var isExportSheetPresented: Bool = false
    public var isGraphPresented: Bool = false
    public var isConfigPresented: Bool = false
    public var commandPaletteQuery: String = ""
    public var isSearchFocused: Bool = false
    public var lastDispatchedCommandId: String?
    public var compactPath: [CompactNavigationRoute] = []

    private var userHidSidebar: Bool = false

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
            selectItem(nil)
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
        let changed = selectedItemId != itemId
        selectedItemId = itemId
        if itemId == nil || isLocked {
            editorTitleDraft = ""
            editorContentDraft = ""
            editorCleanTitle = ""
            editorCleanContent = ""
            editorDraftBaseRevision = itemId == nil ? nil : baseRevision
            editorDraftLocked = itemId != nil && isLocked
        } else {
            editorTitleDraft = title
            editorContentDraft = content
            editorCleanTitle = title
            editorCleanContent = content
            editorDraftBaseRevision = baseRevision
            editorDraftLocked = false
        }
        if changed {
            editorSelectionStart = 0
            editorSelectionLength = 0
            editorScrollOffset = 0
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
        if let baseRevision {
            editorDraftBaseRevision = baseRevision
        }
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
        didUpdateFilterSelectedFolderId folderId: String?
    ) {
        selectedFolderId = folderId
    }

    public func workspaceStoreDidLockApp(_ store: TypicaWorkspaceStore) {
        selectItem(nil)
        selectedFolderId = nil
        isCommandPalettePresented = false
        isInspectorPresented = false
        isSettingsPresented = false
        isAuthPresented = false
        isShareSheetPresented = false
        isExportSheetPresented = false
        isGraphPresented = false
        isConfigPresented = false
    }

    public func toggleSidebar() {
        if splitVisibility == .detailOnly {
            userHidSidebar = false
            splitVisibility = Self.defaultVisibility(for: mode)
        } else {
            userHidSidebar = true
            splitVisibility = .detailOnly
        }
    }

    public func toggleInspector() {
        isInspectorPresented.toggle()
    }

    public func openCommandPalette() {
        commandPaletteQuery = ""
        isCommandPalettePresented = true
    }

    public func closeCommandPalette() {
        isCommandPalettePresented = false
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

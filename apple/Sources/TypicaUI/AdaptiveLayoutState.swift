import Foundation
import Observation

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
public final class WorkspaceLayoutState {
    public private(set) var mode: WorkspaceLayoutMode
    public var splitVisibility: WorkspaceSplitVisibility
    public var selectedFolderId: String?
    public var selectedItemId: String?
    public var editorTitleDraft: String = ""
    public var editorContentDraft: String = ""
    public var editorSelectionStart: Int = 0
    public var editorSelectionLength: Int = 0
    public var editorScrollOffset: Double = 0
    public var isEditorFocused: Bool = false
    public var isInspectorPresented: Bool = false
    public var isCommandPalettePresented: Bool = false
    public var commandPaletteQuery: String = ""
    public var isSearchFocused: Bool = false
    public var lastDispatchedCommandId: String?
    public var compactPath: [CompactNavigationRoute] = []

    private var userHidSidebar: Bool = false

    public init(initialWidth: Double = 1200) {
        let initialMode = Self.resolveMode(width: initialWidth, isCompactSizeClass: false)
        self.mode = initialMode
        self.splitVisibility = Self.defaultVisibility(for: initialMode)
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
        content: String = ""
    ) {
        let changed = selectedItemId != itemId
        selectedItemId = itemId
        editorTitleDraft = title
        editorContentDraft = content
        if changed {
            editorSelectionStart = 0
            editorSelectionLength = 0
            editorScrollOffset = 0
        }
        if mode == .compact, let itemId {
            if compactPath.last != .item(itemId) {
                compactPath.removeAll {
                    if case .item = $0 { return true }
                    return false
                }
                compactPath.append(.item(itemId))
            }
        }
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

import Foundation
import TypicaCore

@MainActor
public struct WorkspaceCommandDispatcher {
    private let store: TypicaWorkspaceStore
    private let layout: WorkspaceLayoutState

    public init(store: TypicaWorkspaceStore, layout: WorkspaceLayoutState) {
        self.store = store
        self.layout = layout
    }

    public func execute(commandId: String) {
        layout.lastDispatchedCommandId = commandId

        switch commandId {
        case "nav.command_palette", "emacs.execute_extended_command":
            layout.openCommandPalette()
            return
        case "nav.toggle_sidebar":
            layout.toggleSidebar()
        case "nav.toggle_inspector":
            layout.toggleInspector()
        case "nav.quick_open", "nav.search", "editor.find":
            layout.isSearchFocused = true
        case "item.new":
            if let created = try? store.createItem(
                title: "Untitled Note",
                content: "",
                folderId: layout.selectedFolderId
            ) {
                layout.selectItem(
                    created.item.id,
                    title: created.item.title,
                    content: created.item.contentInline ?? ""
                )
            }
        case "item.save", "emacs.save_buffer":
            try? store.updateSelectedItem(
                title: layout.editorTitleDraft,
                content: layout.editorContentDraft
            )
        case "item.pin_toggle":
            if let current = store.selectedItemDetail {
                try? store.updateSelectedItem(
                    title: nil,
                    content: nil,
                    pinned: !current.item.pinned
                )
            }
        case "item.delete":
            if let id = store.selectedItemId {
                try? store.deleteItem(id: id)
                layout.selectItem(nil)
            }
        case "sync.trigger":
            let storeRef = store
            Task { @MainActor in
                await storeRef.triggerSync()
            }
        case "app.lock_vault":
            store.lockVault()
        default:
            break
        }

        layout.closeCommandPalette()
    }
}

import SwiftUI
import TypicaCore
import TypicaUI

@main
struct TypicaApp: App {
    private let store: TypicaWorkspaceStore?
    private let startupError: String?
    @State private var layout: WorkspaceLayoutState

    init() {
        let locations = TypicaWorkspaceBridge.defaultStorageLocations()
        do {
            let bridge = try TypicaWorkspaceBridge(
                databaseURL: locations.databaseURL,
                blobsDirectoryURL: locations.blobsDirectoryURL
            )
            let workspaceStore = TypicaWorkspaceStore(bridge: bridge)
            try workspaceStore.bootstrapColdStart()
            self.store = workspaceStore
            self.startupError = nil
        } catch {
            self.store = nil
            self.startupError = error.localizedDescription
        }
        self._layout = State(initialValue: WorkspaceLayoutState())
    }

    var body: some Scene {
        WindowGroup {
            if let store {
                TypicaWorkspaceView(store: store, layout: layout)
                    .task {
                        store.scheduleBackgroundRefresh()
                    }
            } else {
                ContentUnavailableView(
                    "Workspace Unavailable",
                    systemImage: "exclamationmark.triangle",
                    description: Text(startupError ?? "Unable to open local workspace.")
                )
            }
        }
        .commands {
            CommandGroup(replacing: .newItem) {
                Button("New Note") {
                    if let store {
                        WorkspaceCommandDispatcher(store: store, layout: layout)
                            .execute(commandId: "item.new")
                    }
                }
                .keyboardShortcut("n", modifiers: .command)
                .disabled(store == nil)
            }
            CommandMenu("Workspace") {
                Button("Command Palette...") {
                    layout.openCommandPalette()
                }
                .keyboardShortcut("k", modifiers: .command)
                .disabled(store == nil)

                Button("Toggle Sidebar") {
                    layout.toggleSidebar()
                }
                .keyboardShortcut("s", modifiers: [.command, .control])

                Button("Toggle Inspector") {
                    layout.toggleInspector()
                }
                .keyboardShortcut("i", modifiers: [.command, .option])

                Button("Sync Now") {
                    if let store {
                        WorkspaceCommandDispatcher(store: store, layout: layout)
                            .execute(commandId: "sync.trigger")
                    }
                }
                .keyboardShortcut("s", modifiers: [.command, .shift])
                .disabled(store == nil)
            }
        }
    }
}

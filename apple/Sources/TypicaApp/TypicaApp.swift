import SwiftUI
import TypicaAuth
import TypicaCore
import TypicaSettings
import TypicaShareExtension
import TypicaUI

@main
struct TypicaApp: App {
    private let store: TypicaWorkspaceStore?
    private let authStore: TypicaAuthStore?
    private let startupError: String?
    @State private var layout: WorkspaceLayoutState

    init() {
        let baseURL = TypicaAppIdentity.resolveStorageBaseURL()
        let locations = TypicaWorkspaceBridge.defaultStorageLocations(appGroupOrSupportBase: baseURL)
        do {
            let bridge = try TypicaWorkspaceBridge(
                databaseURL: locations.databaseURL,
                blobsDirectoryURL: locations.blobsDirectoryURL
            )
            let workspaceStore = TypicaWorkspaceStore(bridge: bridge)
            try workspaceStore.bootstrapColdStart()
            let auth = TypicaAuthStore(workspaceStore: workspaceStore)
            if !workspaceStore.isAppLocked {
                auth.loadPersistedSessionIfUnlocked()
            }
            self.store = workspaceStore
            self.authStore = auth
            self.startupError = nil
        } catch {
            self.store = nil
            self.authStore = nil
            self.startupError = error.localizedDescription
        }
        self._layout = State(initialValue: WorkspaceLayoutState())
    }

    var body: some Scene {
        WindowGroup {
            if let store, let authStore {
                TypicaWorkspaceView(store: store, layout: layout, authStore: authStore)
                    .task {
                        if !store.isAppLocked {
                            authStore.loadPersistedSessionIfUnlocked()
                            store.scheduleBackgroundRefresh()
                            await flushPendingShareBlobsIfSignedIn(store: store, authStore: authStore)
                        }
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
                    if let store, !store.isAppLocked {
                        WorkspaceCommandDispatcher(store: store, layout: layout)
                            .execute(commandId: "item.new")
                    }
                }
                .keyboardShortcut("n", modifiers: .command)
                .disabled(store == nil || store?.isAppLocked == true)
            }
            CommandGroup(replacing: .appSettings) {
                Button("Theme & Typography Studio...") {
                    if let store, !store.isAppLocked {
                        layout.isSettingsPresented = true
                    }
                }
                .keyboardShortcut(",", modifiers: .command)
                .disabled(store == nil || store?.isAppLocked == true)
            }
            CommandMenu("Workspace") {
                Button("Command Palette...") {
                    if let store, !store.isAppLocked {
                        layout.openCommandPalette()
                    }
                }
                .keyboardShortcut("k", modifiers: .command)
                .disabled(store == nil || store?.isAppLocked == true)

                Button("Toggle Sidebar") {
                    if let store, !store.isAppLocked {
                        layout.toggleSidebar()
                    }
                }
                .keyboardShortcut("s", modifiers: [.command, .control])
                .disabled(store == nil || store?.isAppLocked == true)

                Button("Toggle Inspector") {
                    if let store, !store.isAppLocked {
                        layout.toggleInspector()
                    }
                }
                .keyboardShortcut("i", modifiers: [.command, .option])
                .disabled(store == nil || store?.isAppLocked == true)

                Button("Sync Now") {
                    if let store, !store.isAppLocked {
                        WorkspaceCommandDispatcher(store: store, layout: layout)
                            .execute(commandId: "sync.trigger")
                    }
                }
                .keyboardShortcut("s", modifiers: [.command, .shift])
                .disabled(store == nil || store?.isAppLocked == true)

                Divider()

                Button("Auth & Privacy Vault...") {
                    if let store, !store.isAppLocked {
                        layout.isAuthPresented = true
                    }
                }
                .disabled(store == nil || store?.isAppLocked == true)

                Button("Lock Privacy Vault") {
                    store?.lockVault()
                }
                .disabled(store == nil || store?.isAppLocked == true || store?.vaultUnlocked != true)

                Button("Lock Workspace") {
                    try? store?.lockApp()
                }
                .keyboardShortcut("l", modifiers: [.command, .control])
                .disabled(store == nil || store?.isAppLocked == true || store?.pinConfigured != true)
            }
        }
    }

    private func flushPendingShareBlobsIfSignedIn(
        store: TypicaWorkspaceStore,
        authStore: TypicaAuthStore
    ) async {
        guard !store.isAppLocked,
              authStore.isSignedIn,
              let token = try? authStore.keychain.readString(account: TypicaKeychainAccounts.bearerToken),
              !token.isEmpty else {
            return
        }
        if let uploader = try? ShareBackgroundUploader() {
            _ = try? await uploader.uploadPendingBlobs(
                endpointURL: authStore.normalizedEndpointURL,
                bearerToken: token
            )
        }
    }
}

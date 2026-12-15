import Foundation
import TypicaAuth
import TypicaCore
import TypicaShareExtension

@MainActor
public final class ShareBlobFlushCoordinator {
    private let containerBaseURL: URL?
    private let transport: any ShareBlobUploadTransport
    private var inFlightFlushTask: Task<Int, Never>?

    public init(
        containerBaseURL: URL? = nil,
        transport: any ShareBlobUploadTransport = URLSessionShareBlobUploadTransport()
    ) {
        self.containerBaseURL = containerBaseURL
        self.transport = transport
    }

    @discardableResult
    public func flushPendingShareBlobsIfSignedIn(
        store: TypicaWorkspaceStore,
        authStore: TypicaAuthStore
    ) async -> Int {
        if let existingTask = inFlightFlushTask {
            return await existingTask.value
        }
        guard !store.isAppLocked,
              authStore.isSignedIn,
              let token = try? authStore.keychain.readString(account: TypicaKeychainAccounts.bearerToken),
              !token.isEmpty else {
            return 0
        }
        let endpointURL = authStore.normalizedEndpointURL
        let baseURL = containerBaseURL
        let uploadTransport = transport
        let task = Task.detached(priority: .utility) { () -> Int in
            guard let uploader = try? ShareBackgroundUploader(
                containerBaseURL: baseURL,
                transport: uploadTransport
            ) else {
                return 0
            }
            return (try? await uploader.uploadPendingBlobs(
                endpointURL: endpointURL,
                bearerToken: token
            )) ?? 0
        }
        inFlightFlushTask = task
        let uploadedCount = await task.value
        inFlightFlushTask = nil
        return uploadedCount
    }

    @discardableResult
    public func activateUnlockedWorkspace(
        store: TypicaWorkspaceStore,
        authStore: TypicaAuthStore
    ) async -> Int {
        guard !store.isAppLocked else {
            return 0
        }
        authStore.loadPersistedSessionIfUnlocked()
        store.scheduleBackgroundRefresh()
        return await flushPendingShareBlobsIfSignedIn(store: store, authStore: authStore)
    }

    @discardableResult
    public func handleLockStateChange(
        wasLocked: Bool,
        isLocked: Bool,
        store: TypicaWorkspaceStore,
        layout: WorkspaceLayoutState,
        authStore: TypicaAuthStore
    ) -> Task<Int, Never>? {
        if isLocked {
            layout.workspaceStoreDidLockApp(store)
            return nil
        }
        layout.bind(to: store)
        guard wasLocked else {
            return nil
        }
        return Task { @MainActor in
            await activateUnlockedWorkspace(store: store, authStore: authStore)
        }
    }
}

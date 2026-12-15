import Foundation
import TypicaAuth
import TypicaCore
import TypicaShareExtension

@MainActor
public final class ShareBlobFlushCoordinator {
    private let containerBaseURL: URL?
    private let transport: any ShareBlobUploadTransport
    private var inFlightFlushTask: Task<(uploadedCount: Int, errorMessage: String?), Never>?
    public private(set) var lastFlushError: String?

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
            return await existingTask.value.uploadedCount
        }
        guard !store.isAppLocked,
              authStore.isSignedIn,
              let token = try? authStore.keychain.readString(account: TypicaKeychainAccounts.bearerToken),
              !token.isEmpty else {
            return 0
        }
        lastFlushError = nil
        let endpointURL = authStore.normalizedEndpointURL
        let baseURL = containerBaseURL
        let uploadTransport = transport
        let task = Task.detached(priority: .utility) { () -> (uploadedCount: Int, errorMessage: String?) in
            do {
                let uploader = try ShareBackgroundUploader(
                    containerBaseURL: baseURL,
                    transport: uploadTransport
                )
                let count = try await uploader.uploadPendingBlobs(
                    endpointURL: endpointURL,
                    bearerToken: token
                )
                return (count, nil)
            } catch {
                return (0, error.localizedDescription)
            }
        }
        inFlightFlushTask = task
        let result = await task.value
        inFlightFlushTask = nil
        lastFlushError = result.errorMessage
        return result.uploadedCount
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
        let uploadedCount = await flushPendingShareBlobsIfSignedIn(store: store, authStore: authStore)
        await store.refreshFromStorage()
        if !store.isAppLocked && store.syncStatus.isConfigured {
            if hasRemainingPendingStagedBlobs() {
                if let lastFlushError {
                    store.recordSyncError(lastFlushError)
                }
            } else {
                await store.triggerSync()
            }
        }
        return uploadedCount
    }

    public func syncWithPendingShareFlush(
        store: TypicaWorkspaceStore,
        authStore: TypicaAuthStore
    ) async {
        guard !store.isAppLocked else {
            return
        }
        authStore.loadPersistedSessionIfUnlocked()
        _ = await flushPendingShareBlobsIfSignedIn(store: store, authStore: authStore)
        await store.refreshFromStorage()
        guard !store.isAppLocked else {
            return
        }
        if hasRemainingPendingStagedBlobs() {
            if let lastFlushError {
                store.recordSyncError(lastFlushError)
            }
            return
        }
        await store.triggerSync()
    }

    @discardableResult
    public func handleScenePhaseActive(
        isActive: Bool,
        store: TypicaWorkspaceStore,
        authStore: TypicaAuthStore
    ) -> Task<Int, Never>? {
        guard isActive, !store.isAppLocked else {
            return nil
        }
        return Task { @MainActor in
            await activateUnlockedWorkspace(store: store, authStore: authStore)
        }
    }

    private func hasRemainingPendingStagedBlobs() -> Bool {
        do {
            return !(try ShareIngestionCoordinator.pendingStagedBlobs(containerBaseURL: containerBaseURL).isEmpty)
        } catch {
            return true
        }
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

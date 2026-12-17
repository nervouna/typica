import Foundation
import Observation
import SwiftUI
import TypicaAuth
import TypicaCore
#if canImport(AppKit)
import AppKit
#elseif canImport(UIKit)
import UIKit
#endif

public enum ShareExpiryPreset: String, CaseIterable, Identifiable, Hashable, Sendable {
    case never
    case oneHour
    case twentyFourHours
    case sevenDays
    case thirtyDays

    public var id: String { rawValue }

    public var displayTitle: String {
        switch self {
        case .never: return "Never"
        case .oneHour: return "1 Hour"
        case .twentyFourHours: return "24 Hours"
        case .sevenDays: return "7 Days"
        case .thirtyDays: return "30 Days"
        }
    }

    public var seconds: Int? {
        switch self {
        case .never: return nil
        case .oneHour: return 3_600
        case .twentyFourHours: return 86_400
        case .sevenDays: return 604_800
        case .thirtyDays: return 2_592_000
        }
    }
}

public protocol SharePasteboardWriting: Sendable {
    func copyString(_ value: String)
}

public struct SystemSharePasteboardWriter: SharePasteboardWriting {
    public init() {}

    public func copyString(_ value: String) {
        #if os(macOS)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(value, forType: .string)
        #elseif canImport(UIKit)
        UIPasteboard.general.string = value
        #endif
    }
}

@MainActor
@Observable
public final class PublicShareSheetModel {
    public private(set) var activeShares: [PublicShareRecord] = []
    public private(set) var isLoading: Bool = false
    public private(set) var isSubmitting: Bool = false
    public private(set) var revokingSlugs: Set<String> = []
    public var isRevokingSlug: String? { revokingSlugs.sorted().first }
    public var customSlug: String = ""
    public var password: String = ""
    public var expiryPreset: ShareExpiryPreset = .never
    public var allowDownload: Bool = true
    public var statusMessage: String?
    public var errorMessage: String?
    public private(set) var lastCopiedShareURL: String?

    private let pasteboard: any SharePasteboardWriting
    private var activeItemId: String?
    private var itemEpoch: UInt64 = 0
    private var loadGeneration: UInt64 = 0
    private var submitGeneration: UInt64 = 0
    private var revokeGenerationsBySlug: [String: UInt64] = [:]

    public init(pasteboard: any SharePasteboardWriting = SystemSharePasteboardWriter()) {
        self.pasteboard = pasteboard
    }

    public func resetForItemChange() {
        itemEpoch &+= 1
        loadGeneration &+= 1
        submitGeneration &+= 1
        revokeGenerationsBySlug.removeAll()
        activeItemId = nil
        activeShares = []
        isLoading = false
        isSubmitting = false
        revokingSlugs.removeAll()
        statusMessage = nil
        errorMessage = nil
        lastCopiedShareURL = nil
        customSlug = ""
        password = ""
        expiryPreset = .never
        allowDownload = true
    }

    public func loadShares(for item: WorkspaceItem, authStore: TypicaAuthStore) async {
        prepareActiveItemContext(for: item.id, preserveDraftInputs: false)
        loadGeneration &+= 1
        errorMessage = nil
        guard item.encryptionMode != .e2eeV1 else {
            activeShares = []
            isLoading = false
            return
        }
        let credentials: (endpoint: URL, token: String)
        do {
            credentials = try resolveCredentials(authStore: authStore)
        } catch {
            activeShares = []
            isLoading = false
            errorMessage = error.localizedDescription
            return
        }

        let targetItemId = item.id
        let capturedEpoch = itemEpoch
        let capturedLoadGeneration = loadGeneration

        isLoading = true
        defer {
            if itemEpoch == capturedEpoch && loadGeneration == capturedLoadGeneration {
                isLoading = false
            }
        }

        do {
            let client = authStore.makeShareAPIClient()
            let allShares = try await client.listShares(
                endpoint: credentials.endpoint,
                token: credentials.token,
                itemId: targetItemId
            )
            guard isCurrentLoad(
                itemId: targetItemId,
                epoch: capturedEpoch,
                generation: capturedLoadGeneration
            ), !Task.isCancelled else {
                return
            }
            activeShares = allShares.filter { $0.isActive() }
        } catch is CancellationError {
            return
        } catch {
            guard isCurrentLoad(
                itemId: targetItemId,
                epoch: capturedEpoch,
                generation: capturedLoadGeneration
            ), !Task.isCancelled else {
                return
            }
            errorMessage = error.localizedDescription
        }
    }

    @discardableResult
    public func createShare(
        for item: WorkspaceItem,
        authStore: TypicaAuthStore,
        layout: WorkspaceLayoutState? = nil,
        shareFlushCoordinator: ShareBlobFlushCoordinator? = nil
    ) async -> PublicShareRecord? {
        prepareActiveItemContext(for: item.id, preserveDraftInputs: true)
        submitGeneration &+= 1
        statusMessage = nil
        errorMessage = nil

        guard item.encryptionMode != .e2eeV1 else {
            errorMessage = ShareFlowError.vaultItemNotShareable.localizedDescription
            return nil
        }

        let trimmedSlug = customSlug.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmedSlug.isEmpty && !TypicaShareAPIClient.isValidSlug(trimmedSlug) {
            errorMessage = ShareFlowError.invalidInput(
                "Custom slug must be 4-64 characters using letters, numbers, '-' or '_'."
            ).localizedDescription
            return nil
        }

        let credentials: (endpoint: URL, token: String)
        do {
            credentials = try resolveCredentials(authStore: authStore)
        } catch {
            errorMessage = error.localizedDescription
            return nil
        }

        let targetItemId = item.id
        let capturedEpoch = itemEpoch
        let capturedSubmitGeneration = submitGeneration
        let requestedSlug = customSlug
        let requestedPassword = password
        let requestedExpirySeconds = expiryPreset.seconds
        let requestedAllowDownload = allowDownload

        isSubmitting = true
        defer {
            if itemEpoch == capturedEpoch && submitGeneration == capturedSubmitGeneration {
                isSubmitting = false
            }
        }

        do {
            let preparedItem = try await prepareItemForShare(
                item,
                authStore: authStore,
                layout: layout,
                shareFlushCoordinator: shareFlushCoordinator
            )
            guard isCurrentSubmit(
                itemId: targetItemId,
                epoch: capturedEpoch,
                generation: capturedSubmitGeneration
            ), !Task.isCancelled else {
                return nil
            }
            guard preparedItem.encryptionMode != .e2eeV1 else {
                errorMessage = ShareFlowError.vaultItemNotShareable.localizedDescription
                return nil
            }

            let client = authStore.makeShareAPIClient()
            let created = try await client.createShare(
                endpoint: credentials.endpoint,
                token: credentials.token,
                item: preparedItem,
                slug: requestedSlug,
                password: requestedPassword,
                expiresInSeconds: requestedExpirySeconds,
                allowDownload: requestedAllowDownload
            )
            guard isCurrentSubmit(
                itemId: targetItemId,
                epoch: capturedEpoch,
                generation: capturedSubmitGeneration
            ), !Task.isCancelled else {
                return nil
            }
            loadGeneration &+= 1
            isLoading = false
            activeShares.removeAll { $0.slug == created.slug }
            activeShares.insert(created, at: 0)
            customSlug = ""
            password = ""
            statusMessage = "Share link created: \(created.resolvedURL(endpoint: credentials.endpoint).absoluteString)"
            return created
        } catch is CancellationError {
            return nil
        } catch {
            guard isCurrentSubmit(
                itemId: targetItemId,
                epoch: capturedEpoch,
                generation: capturedSubmitGeneration
            ), !Task.isCancelled else {
                return nil
            }
            errorMessage = error.localizedDescription
            return nil
        }
    }

    @discardableResult
    public func revokeShare(slug: String, authStore: TypicaAuthStore) async -> Bool {
        statusMessage = nil
        errorMessage = nil

        let credentials: (endpoint: URL, token: String)
        do {
            credentials = try resolveCredentials(authStore: authStore)
        } catch {
            errorMessage = error.localizedDescription
            return false
        }

        let capturedItemId = activeItemId
        let capturedEpoch = itemEpoch
        let capturedSlugGeneration = (revokeGenerationsBySlug[slug] ?? 0) &+ 1
        revokeGenerationsBySlug[slug] = capturedSlugGeneration

        revokingSlugs.insert(slug)
        defer {
            if itemEpoch == capturedEpoch && revokeGenerationsBySlug[slug] == capturedSlugGeneration {
                revokingSlugs.remove(slug)
            }
        }

        do {
            let client = authStore.makeShareAPIClient()
            _ = try await client.revokeShare(
                endpoint: credentials.endpoint,
                token: credentials.token,
                slug: slug
            )
            guard isCurrentRevoke(
                itemId: capturedItemId,
                epoch: capturedEpoch,
                slug: slug,
                generation: capturedSlugGeneration
            ), !Task.isCancelled else {
                return false
            }
            loadGeneration &+= 1
            isLoading = false
            activeShares.removeAll { $0.slug == slug }
            statusMessage = "Revoked share link \(slug)."
            return true
        } catch is CancellationError {
            return false
        } catch {
            guard isCurrentRevoke(
                itemId: capturedItemId,
                epoch: capturedEpoch,
                slug: slug,
                generation: capturedSlugGeneration
            ), !Task.isCancelled else {
                return false
            }
            errorMessage = error.localizedDescription
            return false
        }
    }

    public func resolvedURL(for share: PublicShareRecord, authStore: TypicaAuthStore) -> URL? {
        guard let endpoint = try? TypicaAuthAPIClient.normalizeEndpoint(authStore.endpointURL) else {
            return nil
        }
        return share.resolvedURL(endpoint: endpoint)
    }

    public func resolvedURLString(for share: PublicShareRecord, authStore: TypicaAuthStore) -> String {
        resolvedURL(for: share, authStore: authStore)?.absoluteString ?? share.shareUrl
    }

    public func copyShareLink(_ share: PublicShareRecord, authStore: TypicaAuthStore) {
        let value = resolvedURLString(for: share, authStore: authStore)
        pasteboard.copyString(value)
        lastCopiedShareURL = value
        statusMessage = "Copied share link: \(value)"
        errorMessage = nil
    }

    private func prepareActiveItemContext(for itemId: String, preserveDraftInputs: Bool) {
        if activeItemId != itemId {
            if activeItemId != nil {
                itemEpoch &+= 1
                loadGeneration &+= 1
                submitGeneration &+= 1
                revokeGenerationsBySlug.removeAll()
                activeShares = []
                isLoading = false
                isSubmitting = false
                revokingSlugs.removeAll()
                statusMessage = nil
                errorMessage = nil
                lastCopiedShareURL = nil
                if !preserveDraftInputs {
                    customSlug = ""
                    password = ""
                    expiryPreset = .never
                    allowDownload = true
                }
            }
            activeItemId = itemId
        }
    }

    private func isCurrentLoad(itemId: String, epoch: UInt64, generation: UInt64) -> Bool {
        activeItemId == itemId && itemEpoch == epoch && loadGeneration == generation
    }

    private func isCurrentSubmit(itemId: String, epoch: UInt64, generation: UInt64) -> Bool {
        activeItemId == itemId && itemEpoch == epoch && submitGeneration == generation
    }

    private func isCurrentRevoke(
        itemId: String?,
        epoch: UInt64,
        slug: String,
        generation: UInt64
    ) -> Bool {
        activeItemId == itemId && itemEpoch == epoch && revokeGenerationsBySlug[slug] == generation
    }

    private func prepareItemForShare(
        _ item: WorkspaceItem,
        authStore: TypicaAuthStore,
        layout: WorkspaceLayoutState?,
        shareFlushCoordinator: ShareBlobFlushCoordinator?
    ) async throws -> WorkspaceItem {
        let store = authStore.workspaceStore
        guard !store.isAppLocked else {
            throw ShareFlowError.syncFailed("Workspace is locked.")
        }

        if let layout,
           let detail = store.selectedItemDetail,
           detail.item.id == item.id,
           layout.selectedItemId == item.id,
           !detail.item.decryptionLocked,
           !layout.editorDraftLocked,
           layout.isEditorDraftDirty {
            let updated = try store.updateSelectedItem(
                title: layout.editorTitleDraft,
                content: layout.editorContentDraft,
                baseRevision: layout.editorDraftBaseRevision ?? detail.item.revision
            )
            if let updated {
                layout.applyItemDetail(updated)
            }
        }

        let latestItem: WorkspaceItem
        if let selected = store.selectedItemDetail, selected.item.id == item.id {
            latestItem = selected.item
        } else if let fetched = try? store.bridge.getItem(id: item.id) {
            latestItem = fetched.item
        } else {
            latestItem = item
        }

        guard latestItem.encryptionMode != .e2eeV1 else {
            throw ShareFlowError.vaultItemNotShareable
        }

        if store.syncStatus.isSyncing {
            throw ShareFlowError.syncFailed("A sync is already in progress. Please try again.")
        }

        let previousSyncedAt = store.syncStatus.lastSyncedAt
        if let shareFlushCoordinator {
            await shareFlushCoordinator.syncWithPendingShareFlush(store: store, authStore: authStore)
        } else {
            await store.triggerSync()
        }

        guard !store.isAppLocked else {
            throw ShareFlowError.syncFailed("Workspace is locked.")
        }
        if let syncError = store.syncStatus.lastError, !syncError.isEmpty {
            throw ShareFlowError.syncFailed(syncError)
        }
        if store.syncStatus.lastSyncedAt == previousSyncedAt {
            if store.syncStatus.outboxPending > 0 {
                throw ShareFlowError.syncFailed("Local changes are still pending sync.")
            }
        } else if let report = store.syncStatus.lastReport {
            if report.pushedRejected > 0 {
                throw ShareFlowError.syncFailed("Local changes were rejected during sync.")
            }
            if report.outboxPending > 0 {
                throw ShareFlowError.syncFailed("Local changes are still pending sync.")
            }
        } else if store.syncStatus.outboxPending > 0 {
            throw ShareFlowError.syncFailed("Local changes are still pending sync.")
        }

        if let refreshed = store.selectedItemDetail, refreshed.item.id == item.id {
            return refreshed.item
        }
        if let fetched = try? store.bridge.getItem(id: item.id) {
            return fetched.item
        }
        return latestItem
    }

    private func resolveCredentials(authStore: TypicaAuthStore) throws -> (endpoint: URL, token: String) {
        do {
            return try authStore.authenticatedEndpointAndToken()
        } catch AuthFlowError.notSignedIn {
            throw ShareFlowError.notSignedIn
        } catch AuthFlowError.invalidEndpoint {
            throw ShareFlowError.invalidEndpoint
        } catch {
            throw error
        }
    }
}

public struct PublicShareSheetView: View {
    let item: WorkspaceItem
    let theme: WorkspaceTheme
    @Bindable var authStore: TypicaAuthStore
    @Bindable var model: PublicShareSheetModel
    let layout: WorkspaceLayoutState?
    let shareFlushCoordinator: ShareBlobFlushCoordinator?
    let onOpenAuth: () -> Void
    @Environment(\.dismiss) private var dismiss

    public init(
        item: WorkspaceItem,
        theme: WorkspaceTheme,
        authStore: TypicaAuthStore,
        model: PublicShareSheetModel,
        layout: WorkspaceLayoutState? = nil,
        shareFlushCoordinator: ShareBlobFlushCoordinator? = nil,
        onOpenAuth: @escaping () -> Void = {}
    ) {
        self.item = item
        self.theme = theme
        self.authStore = authStore
        self.model = model
        self.layout = layout
        self.shareFlushCoordinator = shareFlushCoordinator
        self.onOpenAuth = onOpenAuth
    }

    public var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    itemHeaderCard

                    if let errorMessage = model.errorMessage {
                        HStack(alignment: .top, spacing: 8) {
                            Image(systemName: "exclamationmark.triangle.fill")
                            Text(errorMessage)
                                .font(.caption)
                            Spacer()
                            if authStore.isSignedIn && item.encryptionMode != .e2eeV1 {
                                Button("Retry") {
                                    Task {
                                        await model.loadShares(for: item, authStore: authStore)
                                    }
                                }
                                .buttonStyle(.borderless)
                                .font(.caption)
                            }
                        }
                        .padding(10)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Color(typicaHex: theme.tokens.error).opacity(0.12))
                        .foregroundStyle(Color(typicaHex: theme.tokens.error))
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                    }

                    if let statusMessage = model.statusMessage {
                        Label(statusMessage, systemImage: "checkmark.circle.fill")
                            .font(.caption)
                            .foregroundStyle(Color(typicaHex: theme.tokens.success))
                            .padding(10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(Color(typicaHex: theme.tokens.success).opacity(0.12))
                            .clipShape(RoundedRectangle(cornerRadius: 8))
                    }

                    if item.encryptionMode == .e2eeV1 {
                        vaultBlockedCard
                    } else if !authStore.isSignedIn {
                        unauthenticatedCard
                    } else {
                        createShareSection
                        activeSharesSection
                    }
                }
                .padding(16)
            }
            .background(Color(typicaHex: theme.tokens.bgPrimary))
            .navigationTitle("Public Share Links")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Done") {
                        dismiss()
                    }
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 460, idealWidth: 540, minHeight: 440, idealHeight: 580)
        #endif
        .task(id: item.id) {
            await model.loadShares(for: item, authStore: authStore)
        }
    }

    private var itemHeaderCard: some View {
        HStack(spacing: 10) {
            Image(systemName: item.kind.systemImageName)
                .foregroundStyle(Color(typicaHex: theme.tokens.accent))
            VStack(alignment: .leading, spacing: 2) {
                Text(item.title.isEmpty ? "Untitled" : item.title)
                    .font(.headline)
                    .foregroundStyle(Color(typicaHex: theme.tokens.fgPrimary))
                Text("\(item.kind.displayTitle) • \(item.encryptionMode.rawValue)")
                    .font(.caption)
                    .foregroundStyle(Color(typicaHex: theme.tokens.fgMuted))
            }
            Spacer()
        }
        .padding(12)
        .background(Color(typicaHex: theme.tokens.bgSecondary))
        .clipShape(RoundedRectangle(cornerRadius: 10))
    }

    private var vaultBlockedCard: some View {
        GroupBox("Sharing Unavailable for Privacy Vault Items") {
            VStack(alignment: .leading, spacing: 8) {
                Label(
                    "Encrypted Privacy Vault items (e2ee_v1) cannot be publicly shared.",
                    systemImage: "lock.shield.fill"
                )
                .font(.subheadline)
                .foregroundStyle(Color(typicaHex: theme.tokens.warning))
                Text("Move or duplicate content outside the Privacy Vault if you want to publish a read-only link.")
                    .font(.caption)
                    .foregroundStyle(Color(typicaHex: theme.tokens.fgSecondary))
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.vertical, 4)
        }
    }

    private var unauthenticatedCard: some View {
        GroupBox("Sign-In Required") {
            VStack(alignment: .leading, spacing: 10) {
                Label(
                    "Sign in or configure a bearer token and endpoint before managing public share links.",
                    systemImage: "person.crop.circle.badge.exclamationmark"
                )
                .font(.subheadline)
                .foregroundStyle(Color(typicaHex: theme.tokens.fgPrimary))
                Button("Open Auth & Sync Settings") {
                    dismiss()
                    onOpenAuth()
                }
                .buttonStyle(.borderedProminent)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.vertical, 4)
        }
    }

    private var createShareSection: some View {
        GroupBox("Create Share Link") {
            VStack(alignment: .leading, spacing: 10) {
                TextField("Optional custom slug (4-64 chars: A-Z, 0-9, -, _)", text: $model.customSlug)
                    .textFieldStyle(.roundedBorder)
                    #if os(iOS)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled(true)
                    #endif

                SecureField("Optional share password", text: $model.password)
                    .textFieldStyle(.roundedBorder)

                Picker("Expiration", selection: $model.expiryPreset) {
                    ForEach(ShareExpiryPreset.allCases) { preset in
                        Text(preset.displayTitle).tag(preset)
                    }
                }

                Toggle("Allow Download", isOn: $model.allowDownload)

                HStack {
                    Button {
                        Task {
                            await model.createShare(
                                for: item,
                                authStore: authStore,
                                layout: layout,
                                shareFlushCoordinator: shareFlushCoordinator
                            )
                        }
                    } label: {
                        if model.isSubmitting {
                            ProgressView()
                                .controlSize(.small)
                        } else {
                            Label("Create Share Link", systemImage: "link.badge.plus")
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(model.isSubmitting)

                    Spacer()
                }
            }
            .padding(.vertical, 4)
        }
    }

    private var activeSharesSection: some View {
        GroupBox {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Text("Active Share Links (\(model.activeShares.count))")
                        .font(.subheadline.weight(.semibold))
                    Spacer()
                    Button {
                        Task {
                            await model.loadShares(for: item, authStore: authStore)
                        }
                    } label: {
                        Label("Refresh", systemImage: "arrow.clockwise")
                    }
                    .buttonStyle(.borderless)
                    .disabled(model.isLoading)
                }

                if model.isLoading && model.activeShares.isEmpty {
                    HStack(spacing: 8) {
                        ProgressView()
                            .controlSize(.small)
                        Text("Loading share links...")
                            .font(.caption)
                            .foregroundStyle(Color(typicaHex: theme.tokens.fgMuted))
                    }
                } else if model.activeShares.isEmpty {
                    Text("No active share links for this item.")
                        .font(.caption)
                        .foregroundStyle(Color(typicaHex: theme.tokens.fgMuted))
                } else {
                    ForEach(model.activeShares) { share in
                        shareRow(share)
                    }
                }
            }
            .padding(.vertical, 4)
        }
    }

    private func shareRow(_ share: PublicShareRecord) -> some View {
        let resolvedURL = model.resolvedURLString(for: share, authStore: authStore)
        return VStack(alignment: .leading, spacing: 6) {
            Text(resolvedURL)
                .font(.caption.monospaced())
                .textSelection(.enabled)
                .foregroundStyle(Color(typicaHex: theme.tokens.fgPrimary))

            HStack(spacing: 8) {
                Label(
                    share.hasPassword ? "Password" : "No Password",
                    systemImage: share.hasPassword ? "lock.fill" : "lock.open"
                )
                Text("•")
                Text(share.allowDownload ? "Download On" : "View Only")
                if let expiresAt = share.expiresAt {
                    Text("•")
                    Text("Expires \(Date(timeIntervalSince1970: Double(expiresAt) / 1000.0), style: .relative)")
                }
            }
            .font(.caption2)
            .foregroundStyle(Color(typicaHex: theme.tokens.fgMuted))

            HStack(spacing: 8) {
                Button {
                    model.copyShareLink(share, authStore: authStore)
                } label: {
                    Label("Copy Link", systemImage: "doc.on.doc")
                }
                .buttonStyle(.bordered)

                Button(role: .destructive) {
                    Task {
                        await model.revokeShare(slug: share.slug, authStore: authStore)
                    }
                } label: {
                    if model.revokingSlugs.contains(share.slug) {
                        ProgressView()
                            .controlSize(.small)
                    } else {
                        Label("Revoke", systemImage: "trash")
                    }
                }
                .buttonStyle(.bordered)
                .disabled(model.revokingSlugs.contains(share.slug))
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(typicaHex: theme.tokens.bgSecondary))
        .clipShape(RoundedRectangle(cornerRadius: 8))
    }
}

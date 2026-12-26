import Foundation
import TypicaAuth
import TypicaCore
#if os(macOS)
import TypicaShareExtension
#endif

@MainActor
public struct WorkspaceCommandDispatcher {
    private let store: TypicaWorkspaceStore
    private let layout: WorkspaceLayoutState
    private let authStore: TypicaAuthStore?
    private let shareFlushCoordinator: ShareBlobFlushCoordinator?

    public init(
        store: TypicaWorkspaceStore,
        layout: WorkspaceLayoutState,
        authStore: TypicaAuthStore? = nil,
        shareFlushCoordinator: ShareBlobFlushCoordinator? = nil
    ) {
        self.store = store
        self.layout = layout
        self.authStore = authStore
        self.shareFlushCoordinator = shareFlushCoordinator
        store.addObserver(layout)
    }

    @discardableResult
    public func commitPendingDraftIfNeeded() -> Bool {
        guard let detail = store.selectedItemDetail,
              layout.selectedItemId == detail.item.id else {
            return true
        }
        if detail.item.decryptionLocked || layout.editorDraftLocked {
            return true
        }
        guard layout.isEditorDraftDirty else {
            return true
        }
        do {
            let updated = try store.updateSelectedItem(
                title: layout.editorTitleDraft,
                content: layout.editorContentDraft,
                baseRevision: layout.editorDraftBaseRevision ?? detail.item.revision
            )
            if let updated {
                layout.applyItemDetail(updated)
            }
            return true
        } catch {
            store.lastError = error.localizedDescription
            return false
        }
    }

    @discardableResult
    public func saveCurrentDraft() -> Bool {
        guard !store.isAppLocked else {
            return false
        }
        guard let detail = store.selectedItemDetail,
              layout.selectedItemId == detail.item.id,
              !detail.item.decryptionLocked,
              !layout.editorDraftLocked else {
            return false
        }
        if !layout.isEditorDraftDirty && detail.item.revision != layout.editorDraftBaseRevision {
            layout.reconcile(with: detail)
        }
        do {
            let updated = try store.updateSelectedItem(
                title: layout.editorTitleDraft,
                content: layout.editorContentDraft,
                baseRevision: layout.editorDraftBaseRevision ?? detail.item.revision
            )
            if let updated {
                layout.applyItemDetail(updated)
            }
            return true
        } catch {
            store.lastError = error.localizedDescription
            return false
        }
    }

    @discardableResult
    public func restoreItemRevision(itemId: String, revision: UInt64) -> WorkspaceItemDetail? {
        guard !store.isAppLocked else {
            return nil
        }
        do {
            return try store.restoreItemRevision(itemId: itemId, revision: revision)
        } catch {
            store.lastError = error.localizedDescription
            return nil
        }
    }

    @discardableResult
    public func restoreTrashedItem(id: String) -> WorkspaceItemDetail? {
        guard !store.isAppLocked else {
            return nil
        }
        do {
            let restored = try store.restoreTrashedItem(id: id)
            if let restored, store.selectedItemId == restored.item.id {
                layout.applyItemDetail(restored)
            }
            return restored
        } catch {
            store.lastError = error.localizedDescription
            return nil
        }
    }

    @discardableResult
    public func selectItem(_ itemId: String?) -> Bool {
        guard !store.isAppLocked else {
            return false
        }
        guard let itemId else {
            if layout.selectedItemId == nil && store.selectedItemId == nil {
                return true
            }
            guard commitPendingDraftIfNeeded() else {
                return false
            }
            store.selectItem(nil)
            layout.applyItemDetail(nil)
            return true
        }
        guard isSelectableItem(itemId) else {
            pruneInvalidItem(itemId)
            return false
        }
        if itemId == layout.selectedItemId && store.selectedItemId == itemId {
            if let detail = store.selectedItemDetail {
                layout.reconcile(with: detail)
            }
            layout.ensureCompactItemRouteIfNeeded(itemId)
            return true
        }
        guard commitPendingDraftIfNeeded() else {
            return false
        }
        if applyValidatedStoreSelection(itemId) {
            return true
        }
        pruneInvalidItem(itemId)
        return false
    }

    @discardableResult
    public func selectTab(_ itemId: String) -> Bool {
        selectItem(itemId)
    }

    @discardableResult
    public func deleteItem(id: String, permanent: Bool = false) -> Bool {
        guard !store.isAppLocked else {
            return false
        }
        do {
            let wasSelected = layout.selectedItemId == id
            try store.deleteItem(id: id, permanent: permanent)
            layout.removeItemFromNavigation(id)
            if wasSelected {
                layout.withoutHistoryRecording {
                    layout.selectItem(nil)
                }
            }
            return true
        } catch {
            store.lastError = error.localizedDescription
            return false
        }
    }

    public func focusPane(_ pane: WorkspacePaneFocus) {
        guard !store.isAppLocked else {
            return
        }
        layout.focusPane(pane)
    }

    @discardableResult
    public func navigateBack() -> Bool {
        navigateHistory(forward: false)
    }

    @discardableResult
    public func navigateForward() -> Bool {
        navigateHistory(forward: true)
    }

    @discardableResult
    public func cycleTab(forward: Bool) -> Bool {
        guard !store.isAppLocked else {
            return false
        }
        guard let targetId = layout.tabTargetId(forward: forward) else {
            return false
        }
        if targetId == layout.selectedItemId && store.selectedItemId == targetId {
            if let detail = store.selectedItemDetail {
                layout.reconcile(with: detail)
            }
            return true
        }
        guard commitPendingDraftIfNeeded() else {
            return false
        }
        if applyValidatedStoreSelection(targetId) {
            return true
        }
        layout.removeItemFromNavigation(targetId)
        guard let fallbackId = layout.tabTargetId(forward: forward) else {
            return false
        }
        if applyValidatedStoreSelection(fallbackId) {
            return true
        }
        layout.removeItemFromNavigation(fallbackId)
        return false
    }

    @discardableResult
    public func closeTab(itemId: String? = nil) -> Bool {
        guard !store.isAppLocked else {
            return false
        }
        guard let targetId = itemId ?? layout.selectedItemId else {
            return false
        }
        if targetId == layout.selectedItemId {
            guard commitPendingDraftIfNeeded() else {
                return false
            }
        }
        return layout.closeTab(targetId) { nextId in
            applyValidatedStoreSelection(nextId)
        }
    }

    @discardableResult
    public func splitWindowBelow() -> Bool {
        guard !store.isAppLocked else {
            return false
        }
        guard commitPendingDraftIfNeeded() else {
            return false
        }
        layout.splitWindowBelow()
        return true
    }

    @discardableResult
    public func splitWindowRight() -> Bool {
        guard !store.isAppLocked else {
            return false
        }
        guard commitPendingDraftIfNeeded() else {
            return false
        }
        layout.splitWindowRight()
        return true
    }

    @discardableResult
    public func deleteOtherWindows() -> Bool {
        guard !store.isAppLocked else {
            return false
        }
        guard commitPendingDraftIfNeeded() else {
            return false
        }
        return layout.deleteOtherWindows { nextId in
            applyValidatedStoreSelection(nextId)
        }
    }

    @discardableResult
    public func otherWindow() -> Bool {
        guard !store.isAppLocked else {
            return false
        }
        guard commitPendingDraftIfNeeded() else {
            return false
        }
        return layout.otherWindow { nextId in
            applyValidatedStoreSelection(nextId)
        }
    }

    @discardableResult
    public func focusSplitPane(index: Int) -> Bool {
        guard !store.isAppLocked else {
            return false
        }
        if layout.activeSplitPaneIndex != index {
            guard commitPendingDraftIfNeeded() else {
                return false
            }
        }
        return layout.focusSplitPane(index: index) { nextId in
            applyValidatedStoreSelection(nextId)
        }
    }

    @discardableResult
    public func closeSplitPane(index: Int) -> Bool {
        guard !store.isAppLocked else {
            return false
        }
        guard commitPendingDraftIfNeeded() else {
            return false
        }
        return layout.closeSplitPane(index: index) { nextId in
            applyValidatedStoreSelection(nextId)
        }
    }

    private func navigateHistory(forward: Bool) -> Bool {
        guard !store.isAppLocked else {
            return false
        }
        let hasHistory = forward ? layout.canNavigateForward : layout.canNavigateBack
        guard hasHistory else {
            return false
        }
        guard commitPendingDraftIfNeeded() else {
            return false
        }
        if forward {
            return layout.navigateForward { candidate in
                applyValidatedStoreSelection(candidate)
            }
        }
        return layout.navigateBack { candidate in
            applyValidatedStoreSelection(candidate)
        }
    }

    private func isSelectableItem(_ itemId: String) -> Bool {
        guard let existing = try? store.bridge.getItem(id: itemId) else {
            return false
        }
        return existing.item.deletedAt == nil || store.trashOnlyFilter
    }

    private func pruneInvalidItem(_ itemId: String) {
        layout.removeItemFromNavigation(itemId)
        if layout.selectedItemId == itemId {
            layout.withoutHistoryRecording {
                layout.selectItem(nil)
            }
        }
        if store.selectedItemId == itemId {
            store.selectItem(nil)
        }
    }

    private func applyValidatedStoreSelection(_ itemId: String?) -> Bool {
        guard let itemId else {
            store.selectItem(nil)
            layout.applyItemDetail(nil)
            return true
        }
        guard isSelectableItem(itemId) else {
            return false
        }
        store.selectItem(itemId)
        guard store.selectedItemDetail?.item.id == itemId else {
            return false
        }
        layout.applyItemDetail(store.selectedItemDetail)
        return true
    }

    public func selectFolder(_ folderId: String?) {
        guard !store.isAppLocked else {
            return
        }
        store.selectFolder(folderId)
        layout.selectFolder(folderId)
    }

    #if os(macOS)
    @discardableResult
    public func beginCollection() -> MacCollectionSession? {
        guard !store.isAppLocked, !layout.hasPresentedModal else { return nil }
        let destination: MacCollectionSession.Destination
        if let folderId = store.selectedFolderId {
            destination = store.isFolderVaultIsolated(folderId) ? .unspecified : .folder(folderId)
        } else {
            destination = .root
        }
        let session = MacCollectionSession(destination: destination)
        layout.collectionSession = session
        return session
    }

    typealias PreparedCollection = (
        ingestion: ShareIngestionCoordinator,
        content: ShareIngestionCoordinator.PreparedIngestion
    )

    static func prepareCollection(
        bridge: TypicaWorkspaceBridge,
        payload: ShareIngestionPayload,
        title: String
    ) async throws -> PreparedCollection {
        let task = Task.detached(priority: .userInitiated) {
            try Task.checkCancellation()
            let ingestion = try ShareIngestionCoordinator(
                bridge: bridge,
                containerBaseURL: bridge.blobsDirectoryURL.deletingLastPathComponent()
            )
            let prepared = try ingestion.prepareIngestion(payload, titleOverride: title, preserveInlineUTF8BOM: true)
            return (ingestion, prepared)
        }
        return try await withTaskCancellationHandler {
            try await task.value
        } onCancel: {
            task.cancel()
        }
    }

    func saveCollection(
        _ session: MacCollectionSession,
        prepare: @MainActor (TypicaWorkspaceBridge, ShareIngestionPayload, String) async throws -> PreparedCollection
            = WorkspaceCommandDispatcher.prepareCollection
    ) async throws -> (item: WorkspaceItemDetail, opened: Bool, uploadStagingError: String?) {
        guard session.isCurrent(store: store, layout: layout), !session.isSaved, !session.isSaving else {
            throw WorkspaceError.invalidInput(macCollectionText("This collection sheet cannot save another item."))
        }
        let destination = session.destination
        let sourceRevision = session.sourceRevision
        try validateCollectionDestination(destination)

        let payload = try session.payloadForSave()
        let tags = session.tagNames

        session.isSaving = true
        defer { session.isSaving = false }
        let prepared = try await prepare(store.bridge, payload, session.title)

        try Task.checkCancellation()
        guard session.isCurrent(store: store, layout: layout), session.destination == destination,
              session.sourceRevision == sourceRevision else {
            throw WorkspaceError.invalidInput(macCollectionText("The collection sheet or folder changed before saving."))
        }
        try validateCollectionDestination(destination)
        let folderId = session.folderId
        let item = try prepared.ingestion.createPreparedItem(
            prepared.content,
            folderId: folderId,
            tagNames: tags,
            actor: "owner",
            recoverPersistedItem: true
        )
        session.isSaved = true

        let uploadStagingError = await Task.detached(priority: .utility) { () -> String? in
            do {
                try prepared.ingestion.publishUploadManifest(for: prepared.content)
                return nil
            } catch {
                return error.localizedDescription
            }
        }.value

        guard !store.isAppLocked else { return (item, false, uploadStagingError) }
        let canOpen = !Task.isCancelled && session.isCurrent(store: store, layout: layout)
            && commitPendingDraftIfNeeded()
        store.refreshAfterLocalIngestion()
        if canOpen {
            store.performSearch("")
            selectFolder(folderId)
        }
        let opened = canOpen && selectItem(item.item.id)
        if opened && uploadStagingError == nil { layout.collectionSession = nil }
        return (item, opened, uploadStagingError)
    }

    private func validateCollectionDestination(_ destination: MacCollectionSession.Destination) throws {
        guard destination != .unspecified else {
            throw WorkspaceError.invalidInput(macCollectionText("Choose a destination outside the Privacy Vault."))
        }
        guard case .folder(let folderId) = destination else { return }
        let folders = Dictionary(uniqueKeysWithValues: try store.bridge.listFolders().map { ($0.id, $0) })
        var ancestorId: String? = folderId
        var visited: Set<String> = []
        while let id = ancestorId {
            guard visited.insert(id).inserted, let folder = folders[id], !folder.isVault else {
                throw WorkspaceError.invalidInput(macCollectionText("Choose an available folder outside the Privacy Vault."))
            }
            ancestorId = folder.parentId
        }
    }
    #endif

    @discardableResult
    public func submitQuickCapture(text: String, kind: ItemKind = .markdown) -> Bool {
        guard !store.isAppLocked else {
            return false
        }
        guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            return false
        }
        guard commitPendingDraftIfNeeded() else {
            return false
        }
        do {
            let created = try store.createQuickCapture(
                text: text,
                kind: kind,
                folderId: store.selectedFolderId
            )
            layout.selectedFolderId = store.selectedFolderId
            layout.applyItemDetail(created)
            return true
        } catch {
            store.lastError = error.localizedDescription
            return false
        }
    }

    public static func supportsInEditorFind(_ item: WorkspaceItem) -> Bool {
        guard !item.decryptionLocked else {
            return false
        }
        switch item.kind {
        case .markdown, .plaintext, .html, .json, .xml:
            return true
        case .jsonl:
            return item.blobSha256 == nil
        case .link, .image, .audio, .video, .file:
            return false
        }
    }

    private var activeFindableItem: WorkspaceItem? {
        guard let detail = store.selectedItemDetail,
              layout.selectedItemId == detail.item.id,
              !layout.editorDraftLocked,
              Self.supportsInEditorFind(detail.item) else {
            return nil
        }
        return detail.item
    }

    private func handleEmacsIsearch(forward: Bool) {
        layout.isEditorFindPromptBackward = false
        guard activeFindableItem != nil else {
            layout.closeEditorFind()
            layout.isSearchFocused = true
            return
        }
        if !layout.isEditorFindPresented || layout.editorFindQuery.isEmpty {
            layout.openEditorFind(includeReplace: false)
            return
        }
        if forward {
            _ = layout.findNextEditorMatch()
        } else {
            _ = layout.findPreviousEditorMatch()
        }
    }

    private func handleVimSearchPrompt(direction: VimSearchDirection) {
        layout.vimSearchDirection = direction
        if activeFindableItem != nil {
            layout.openEditorFind(includeReplace: false, backward: direction == .backward)
        } else {
            layout.closeEditorFind()
            layout.isSearchFocused = true
        }
    }

    private func handleVimSearchStep(reverse: Bool) {
        guard activeFindableItem != nil else {
            return
        }
        if layout.editorFindQuery.isEmpty {
            let backward = (layout.vimSearchDirection == .forward) == reverse
            layout.openEditorFind(includeReplace: false, backward: backward)
            return
        }
        let moveForward = (layout.vimSearchDirection == .forward) != reverse
        if moveForward {
            _ = layout.findNextEditorMatch()
        } else {
            _ = layout.findPreviousEditorMatch()
        }
    }

    public func execute(commandId: String) {
        guard !store.isAppLocked else {
            return
        }
        layout.lastDispatchedCommandId = commandId

        switch commandId {
        case "nav.command_palette", "emacs.execute_extended_command":
            layout.openCommandPalette()
            return
        case "app.settings":
            layout.isSettingsPresented = true
        case "app.auth":
            layout.isAuthPresented = true
        case "app.lock_app":
            try? store.lockApp()
            return
        case "nav.toggle_sidebar":
            layout.toggleSidebar()
        case "nav.toggle_inspector":
            layout.toggleInspector()
        case "nav.focus_sidebar":
            focusPane(.sidebar)
        case "nav.focus_list":
            focusPane(.list)
        case "nav.focus_editor":
            focusPane(.editor)
        case "nav.focus_inspector":
            focusPane(.inspector)
        case "nav.back":
            _ = navigateBack()
        case "nav.forward":
            _ = navigateForward()
        case "nav.next_tab", "emacs.switch_buffer":
            _ = cycleTab(forward: true)
        case "nav.prev_tab":
            _ = cycleTab(forward: false)
        case "nav.close_tab", "emacs.kill_buffer":
            _ = closeTab()
        case "nav.quick_open", "nav.search", "emacs.find_file":
            layout.isSearchFocused = true
        case "editor.find":
            if activeFindableItem != nil {
                layout.openEditorFind(includeReplace: false)
            } else {
                layout.closeEditorFind()
                layout.isSearchFocused = true
            }
        case "editor.find_next":
            if activeFindableItem != nil {
                if layout.editorFindQuery.isEmpty {
                    layout.openEditorFind(includeReplace: false)
                } else {
                    _ = layout.findNextEditorMatch()
                }
            }
        case "editor.find_prev":
            if activeFindableItem != nil {
                if layout.editorFindQuery.isEmpty {
                    layout.openEditorFind(includeReplace: false)
                } else {
                    _ = layout.findPreviousEditorMatch()
                }
            }
        case "emacs.isearch_forward":
            handleEmacsIsearch(forward: true)
        case "emacs.isearch_backward":
            handleEmacsIsearch(forward: false)
        case "vim.search_forward":
            handleVimSearchPrompt(direction: .forward)
        case "vim.search_backward":
            handleVimSearchPrompt(direction: .backward)
        case "vim.search_next":
            handleVimSearchStep(reverse: false)
        case "vim.search_prev":
            handleVimSearchStep(reverse: true)
        case "editor.replace":
            if activeFindableItem != nil {
                if !layout.isEditorFindPresented {
                    layout.openEditorFind(includeReplace: true)
                } else {
                    layout.isEditorReplacePresented = true
                    if !layout.editorFindQuery.isEmpty {
                        _ = layout.replaceCurrentEditorMatch()
                    }
                }
            }
        case "editor.toggle_preview", "emacs.toggle_preview":
            layout.toggleEditorPreview()
        case "editor.toggle_split":
            layout.toggleEditorSplit()
        case "emacs.split_window_below":
            _ = splitWindowBelow()
        case "emacs.split_window_right":
            _ = splitWindowRight()
        case "emacs.delete_other_windows":
            _ = deleteOtherWindows()
        case "emacs.other_window":
            _ = otherWindow()
        case "item.new":
            if commitPendingDraftIfNeeded() {
                do {
                    let created = try store.createItem(
                        title: "Untitled Note",
                        content: "",
                        folderId: store.selectedFolderId
                    )
                    layout.selectedFolderId = store.selectedFolderId
                    layout.applyItemDetail(created)
                } catch {
                    store.lastError = error.localizedDescription
                }
            }
        case "item.save", "emacs.save_buffer":
            _ = saveCurrentDraft()
        case "item.pin_toggle":
            if commitPendingDraftIfNeeded(), let current = store.selectedItemDetail {
                if !layout.isEditorDraftDirty && layout.selectedItemId == current.item.id {
                    layout.reconcile(with: current)
                }
                let baseRevision = (layout.selectedItemId == current.item.id ? layout.editorDraftBaseRevision : nil)
                    ?? current.item.revision
                do {
                    if let updated = try store.updateSelectedItem(
                        title: nil,
                        content: nil,
                        pinned: !current.item.pinned,
                        baseRevision: baseRevision
                    ), layout.selectedItemId == updated.item.id {
                        layout.applyItemDetail(updated)
                    }
                } catch {
                    store.lastError = error.localizedDescription
                }
            }
        case "item.delete":
            if let id = store.selectedItemId {
                _ = deleteItem(id: id, permanent: false)
            }
        case "item.revisions":
            layout.isInspectorPresented = true
            if let targetId = store.selectedItemDetail?.item.id ?? store.selectedItemId {
                let storeRef = store
                Task { @MainActor in
                    await storeRef.refreshSelectedItemRevisions(for: targetId)
                }
            }
        case "item.share":
            if store.selectedItemDetail != nil, commitPendingDraftIfNeeded() {
                layout.isShareSheetPresented = true
            }
        case "item.export":
            if let pending = store.pendingRemoteKeymapOverrides {
                let commandsText = pending.sensitiveCommands.isEmpty
                    ? "sensitive commands"
                    : pending.sensitiveCommands.joined(separator: ", ")
                store.lastError = "Remote keymap overrides pending approval (\(commandsText)) block item.export."
                break
            }
            if store.selectedItemDetail != nil, commitPendingDraftIfNeeded() {
                layout.isExportSheetPresented = true
            }
        case "sync.trigger":
            let storeRef = store
            let authRef = authStore
            let flushRef = shareFlushCoordinator
            Task { @MainActor in
                if let flushRef, let authRef {
                    await flushRef.syncWithPendingShareFlush(store: storeRef, authStore: authRef)
                } else {
                    await storeRef.triggerSync()
                }
            }
        case "app.lock_vault":
            store.lockVault()
            if let detail = store.selectedItemDetail {
                if detail.item.decryptionLocked || detail.item.encryptionMode == .e2eeV1 {
                    layout.redactLockedDraft(baseRevision: detail.item.revision)
                } else {
                    layout.reconcile(with: detail)
                }
            } else if store.selectedItemId == nil {
                layout.selectItem(nil)
            } else {
                layout.redactLockedDraft()
            }
        default:
            break
        }

        layout.closeCommandPalette()
    }
}

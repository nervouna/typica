import SwiftUI
import TypicaAuth
import TypicaCore
import TypicaEditor
import TypicaSettings
import TypicaViewers

public struct TypicaWorkspaceView: View {
    @Bindable var store: TypicaWorkspaceStore
    @State private var layout: WorkspaceLayoutState
    @State private var authStore: TypicaAuthStore
    @State private var quickCaptureText: String = ""
    @State private var newFolderName: String = ""
    @State private var isCreatingFolder: Bool = false
    @State private var shareModel = PublicShareSheetModel()
    private let shareFlushCoordinator: ShareBlobFlushCoordinator
    @FocusState private var isDetailEditorFocused: Bool
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @Environment(\.scenePhase) private var scenePhase

    public init(
        store: TypicaWorkspaceStore,
        layout: WorkspaceLayoutState? = nil,
        authStore: TypicaAuthStore? = nil,
        shareFlushCoordinator: ShareBlobFlushCoordinator = ShareBlobFlushCoordinator()
    ) {
        self.store = store
        self._layout = State(initialValue: layout ?? WorkspaceLayoutState())
        self._authStore = State(initialValue: authStore ?? TypicaAuthStore(workspaceStore: store))
        self.shareFlushCoordinator = shareFlushCoordinator
    }

    public static func shouldShowLockGate(for store: TypicaWorkspaceStore) -> Bool {
        store.isAppLocked
    }

    private var dispatcher: WorkspaceCommandDispatcher {
        WorkspaceCommandDispatcher(
            store: store,
            layout: layout,
            authStore: authStore,
            shareFlushCoordinator: shareFlushCoordinator
        )
    }

    private var splitVisibilityBinding: Binding<NavigationSplitViewVisibility> {
        Binding(
            get: {
                switch layout.splitVisibility {
                case .all:
                    return .all
                case .doubleColumn:
                    return .doubleColumn
                case .detailOnly:
                    return .detailOnly
                }
            },
            set: { next in
                if next == .detailOnly {
                    layout.splitVisibility = .detailOnly
                } else if next == .doubleColumn {
                    layout.splitVisibility = .doubleColumn
                } else {
                    layout.splitVisibility = .all
                }
            }
        )
    }

    public var body: some View {
        Group {
            if Self.shouldShowLockGate(for: store) {
                DeviceLockGateView(workspaceStore: store, authStore: authStore)
            } else {
                GeometryReader { proxy in
                    Group {
                        switch layout.mode {
                        case .compact:
                            compactShell
                        case .medium:
                            mediumTwoPaneShell
                        case .regular:
                            regularThreeColumnShell
                        }
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(Color(typicaHex: store.activeTheme.tokens.bgPrimary))
                    .onAppear {
                        layout.bind(to: store)
                        layout.updateContainerMetrics(
                            width: proxy.size.width,
                            isCompactSizeClass: horizontalSizeClass == .compact
                        )
                    }
                    .onChange(of: store.selectedItemDetail) { _, newDetail in
                        layout.reconcile(with: newDetail)
                    }
                    .onChange(of: store.selectedItemId) { _, _ in
                        shareModel.resetForItemChange()
                    }
                    .onChange(of: store.vaultUnlocked) { _, unlocked in
                        if !unlocked && store.selectedItemDetail == nil {
                            layout.redactLockedDraft()
                        } else {
                            layout.reconcile(with: store.selectedItemDetail)
                        }
                    }
                    .onChange(of: proxy.size.width) { _, newWidth in
                        layout.updateContainerMetrics(
                            width: newWidth,
                            isCompactSizeClass: horizontalSizeClass == .compact
                        )
                    }
                    .onChange(of: horizontalSizeClass) { _, newClass in
                        layout.updateContainerMetrics(
                            width: proxy.size.width,
                            isCompactSizeClass: newClass == .compact
                        )
                    }
                }
                .sheet(isPresented: $layout.isCommandPalettePresented) {
                    CommandPaletteView(
                        layout: layout,
                        commands: store.commands,
                        theme: store.activeTheme,
                        onSelectCommand: { commandId in
                            dispatcher.execute(commandId: commandId)
                        }
                    )
                }
                .sheet(isPresented: $layout.isSettingsPresented) {
                    ThemeStudioView(store: store)
                }
                .sheet(isPresented: $layout.isAuthPresented) {
                    TypicaAuthView(workspaceStore: store, authStore: authStore)
                }
                .sheet(isPresented: $layout.isShareSheetPresented) {
                    if let detail = store.selectedItemDetail {
                        PublicShareSheetView(
                            item: detail.item,
                            theme: store.activeTheme,
                            authStore: authStore,
                            model: shareModel,
                            layout: layout,
                            shareFlushCoordinator: shareFlushCoordinator,
                            onOpenAuth: {
                                layout.isAuthPresented = true
                            }
                        )
                    } else {
                        ContentUnavailableView(
                            "No Item Selected",
                            systemImage: "square.and.arrow.up",
                            description: Text("Select an item before managing public share links.")
                        )
                    }
                }
                .background(
                    Button("") {
                        layout.openCommandPalette()
                    }
                    .keyboardShortcut("k", modifiers: .command)
                    .opacity(0)
                    .frame(width: 0, height: 0)
                )
                .alert("New Folder", isPresented: $isCreatingFolder) {
                    TextField("Folder name", text: $newFolderName)
                    Button("Create") {
                        let trimmed = newFolderName.trimmingCharacters(in: .whitespacesAndNewlines)
                        if !trimmed.isEmpty, let folder = try? store.createFolder(name: trimmed) {
                            selectFolder(folder.id)
                        }
                        newFolderName = ""
                    }
                    Button("Cancel", role: .cancel) {
                        newFolderName = ""
                    }
                }
            }
        }
        .onChange(of: store.isAppLocked) { wasLocked, locked in
            _ = shareFlushCoordinator.handleLockStateChange(
                wasLocked: wasLocked,
                isLocked: locked,
                store: store,
                layout: layout,
                authStore: authStore
            )
        }
        .onChange(of: scenePhase) { _, newPhase in
            _ = shareFlushCoordinator.handleScenePhaseActive(
                isActive: newPhase == .active,
                store: store,
                authStore: authStore
            )
        }
    }

    private var regularThreeColumnShell: some View {
        NavigationSplitView(columnVisibility: splitVisibilityBinding) {
            sidebarView
        } content: {
            itemListView
        } detail: {
            detailEditorView
        }
        .inspector(isPresented: $layout.isInspectorPresented) {
            inspectorView
        }
    }

    private var mediumTwoPaneShell: some View {
        NavigationSplitView(columnVisibility: splitVisibilityBinding) {
            VStack(spacing: 0) {
                sidebarSummaryStrip
                Divider()
                itemListView
            }
            .navigationTitle("Workspace")
        } detail: {
            detailEditorView
        }
        .inspector(isPresented: $layout.isInspectorPresented) {
            inspectorView
        }
    }

    private var compactShell: some View {
        NavigationStack(path: $layout.compactPath) {
            List {
                Section("Quick Filters") {
                    Button {
                        selectFolder(nil)
                        layout.compactPath = [.folder(nil)]
                    } label: {
                        Label("All Items", systemImage: "tray.full")
                    }
                    Button {
                        store.selectPinnedFilter()
                        layout.compactPath = [.folder(nil)]
                    } label: {
                        Label("Pinned", systemImage: "pin")
                    }
                }
                Section("Folders") {
                    ForEach(store.folders) { folder in
                        Button {
                            selectFolder(folder.id)
                            layout.compactPath = [.folder(folder.id)]
                        } label: {
                            Label(
                                folder.name,
                                systemImage: folder.isVault ? "lock.shield" : "folder"
                            )
                        }
                    }
                }
                Section("Recent Items") {
                    ForEach(store.items) { item in
                        Button {
                            selectItem(item.id)
                        } label: {
                            itemRowLabel(item)
                        }
                    }
                }
            }
            .navigationTitle("Typica")
            .toolbar {
                ToolbarItemGroup(placement: .primaryAction) {
                    Button {
                        layout.isSettingsPresented = true
                    } label: {
                        Image(systemName: "paintpalette")
                    }
                    Button {
                        layout.isAuthPresented = true
                    } label: {
                        Image(systemName: "lock.shield")
                    }
                    Button {
                        layout.openCommandPalette()
                    } label: {
                        Image(systemName: "command")
                    }
                }
            }
            .navigationDestination(for: CompactNavigationRoute.self) { route in
                switch route {
                case .folder:
                    itemListView
                case .item:
                    detailEditorView
                }
            }
        }
        .safeAreaInset(edge: .bottom) {
            quickCaptureBar
        }
    }

    private var sidebarSummaryStrip: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                Button("All") {
                    selectFolder(nil)
                }
                .buttonStyle(.bordered)
                ForEach(store.folders) { folder in
                    Button(folder.name) {
                        selectFolder(folder.id)
                    }
                    .buttonStyle(.bordered)
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
        }
        .background(Color(typicaHex: store.activeTheme.tokens.bgSecondary))
    }

    private var sidebarView: some View {
        List {
            Section("Library") {
                Button {
                    selectFolder(nil)
                } label: {
                    Label("All Items", systemImage: "tray.full")
                }
                .buttonStyle(.plain)
                Button {
                    store.selectPinnedFilter()
                } label: {
                    Label("Pinned", systemImage: "pin")
                }
                .buttonStyle(.plain)
            }

            Section("Folders") {
                ForEach(store.folders) { folder in
                    Button {
                        selectFolder(folder.id)
                    } label: {
                        HStack {
                            Label(
                                folder.name,
                                systemImage: folder.isVault ? "lock.shield" : "folder"
                            )
                            Spacer()
                            if store.selectedFolderId == folder.id {
                                Image(systemName: "checkmark")
                                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.accent))
                            }
                        }
                    }
                    .buttonStyle(.plain)
                }
            }

            Section("Tags") {
                ForEach(store.tags) { tag in
                    Button {
                        store.selectTag(tag.name)
                    } label: {
                        Label(tag.name, systemImage: "tag")
                    }
                    .buttonStyle(.plain)
                }
            }

            Section("Status") {
                HStack {
                    Image(systemName: store.syncStatus.isSyncing ? "arrow.triangle.2.circlepath" : "icloud")
                    Text("Outbox: \(store.syncStatus.outboxPending)")
                    Spacer()
                    if store.syncStatus.isConfigured {
                        Button("Watch") {
                            Task {
                                await store.watchSyncOnce(maxEvents: 10, timeoutSecs: 15, pullOnly: false)
                            }
                        }
                        .buttonStyle(.borderless)
                        .disabled(store.syncStatus.isSyncing)
                    }
                    Button("Sync") {
                        Task {
                            await shareFlushCoordinator.syncWithPendingShareFlush(
                                store: store,
                                authStore: authStore
                            )
                        }
                    }
                    .buttonStyle(.borderless)
                }
                Button {
                    layout.isSettingsPresented = true
                } label: {
                    Label("Theme & Typography Studio", systemImage: "paintpalette")
                }
                .buttonStyle(.plain)

                Button {
                    layout.isAuthPresented = true
                } label: {
                    Label(
                        store.vaultUnlocked ? "Auth & Vault (Unlocked)" : "Auth & Privacy Vault",
                        systemImage: store.vaultUnlocked ? "lock.open" : "lock.shield"
                    )
                }
                .buttonStyle(.plain)

                if store.pinConfigured {
                    Button {
                        try? store.lockApp()
                    } label: {
                        Label("Lock Workspace", systemImage: "lock.fill")
                    }
                    .buttonStyle(.plain)
                }

                if let latency = store.coldStartLatencyMs {
                    Text(String(format: "Cold start: %.1f ms", latency))
                        .font(.caption)
                        .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                }
            }
        }
        .navigationTitle("Typica")
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button {
                    isCreatingFolder = true
                } label: {
                    Image(systemName: "folder.badge.plus")
                }
            }
        }
    }

    private var itemListView: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Image(systemName: "magnifyingglass")
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                TextField(
                    "Search FTS5 & Vault...",
                    text: Binding(
                        get: { store.searchQuery },
                        set: { store.performSearch($0) }
                    )
                )
                .textFieldStyle(.plain)
            }
            .padding(10)
            .background(Color(typicaHex: store.activeTheme.tokens.bgSecondary))

            Divider()

            if !store.searchQuery.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                List(store.searchHits) { hit in
                    Button {
                        selectItem(hit.itemId)
                    } label: {
                        VStack(alignment: .leading, spacing: 4) {
                            HStack {
                                Image(systemName: hit.kind.systemImageName)
                                Text(hit.title.isEmpty ? "Untitled" : hit.title)
                                    .font(.headline)
                                if hit.fromVault {
                                    Image(systemName: "lock.fill")
                                        .font(.caption)
                                }
                            }
                            if !hit.snippet.isEmpty {
                                Text(hit.snippet)
                                    .font(.caption)
                                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgSecondary))
                                    .lineLimit(2)
                            }
                        }
                    }
                    .buttonStyle(.plain)
                }
                .listStyle(.plain)
            } else {
                List(store.items) { item in
                    Button {
                        selectItem(item.id)
                    } label: {
                        itemRowLabel(item)
                    }
                    .buttonStyle(.plain)
                }
                .listStyle(.plain)
            }
        }
        .navigationTitle("Items")
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button {
                    dispatcher.execute(commandId: "item.new")
                } label: {
                    Image(systemName: "square.and.pencil")
                }
            }
        }
    }

    private func itemRowLabel(_ item: WorkspaceItem) -> some View {
        HStack {
            Image(systemName: item.kind.systemImageName)
                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.accent))
            VStack(alignment: .leading, spacing: 2) {
                Text(item.title.isEmpty ? "Untitled" : item.title)
                    .font(.body.weight(store.selectedItemId == item.id ? .semibold : .regular))
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgPrimary))
                Text(item.kind.displayTitle)
                    .font(.caption)
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
            }
            Spacer()
            if item.pinned {
                Image(systemName: "pin.fill")
                    .font(.caption)
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.accent))
            }
            if item.decryptionLocked {
                Image(systemName: "lock.fill")
                    .font(.caption)
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.warning))
            }
        }
        .contentShape(Rectangle())
    }

    private var detailEditorView: some View {
        VStack(spacing: 0) {
            if let errorMessage = store.lastError {
                HStack {
                    Image(systemName: "exclamationmark.triangle.fill")
                    Text(errorMessage)
                        .font(.caption)
                    Spacer()
                    Button("Dismiss") {
                        store.lastError = nil
                    }
                    .buttonStyle(.borderless)
                    .font(.caption)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .background(Color(typicaHex: store.activeTheme.tokens.error).opacity(0.12))
                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.error))
            }

            Group {
                if let detail = store.selectedItemDetail {
                    if detail.item.decryptionLocked {
                        ContentUnavailableView(
                            "Item Locked",
                            systemImage: "lock.fill",
                            description: Text("Unlock the vault to view and edit this encrypted item.")
                        )
                        .navigationTitle(detail.item.title)
                    } else {
                        VStack(alignment: .leading, spacing: 12) {
                            TextField("Title", text: $layout.editorTitleDraft)
                                .font(.title2.weight(.semibold))
                                .textFieldStyle(.plain)

                            Divider()

                            if detail.item.kind == .markdown {
                                TypicaTextKit2View(
                                    itemId: detail.item.id,
                                    text: $layout.editorContentDraft,
                                    selectionStart: $layout.editorSelectionStart,
                                    selectionLength: $layout.editorSelectionLength,
                                    scrollOffset: $layout.editorScrollOffset,
                                    isFocused: $layout.isEditorFocused,
                                    theme: store.activeTheme,
                                    keymapMode: store.keymapMode,
                                    onCommand: { commandId in
                                        dispatcher.execute(commandId: commandId)
                                    }
                                )
                                .background(Color(typicaHex: store.activeTheme.tokens.bgPrimary))
                                .frame(maxWidth: .infinity, maxHeight: .infinity)
                            } else if detail.item.kind == .plaintext {
                                TextEditor(text: $layout.editorContentDraft)
                                    .font(.body)
                                    .focused($isDetailEditorFocused)
                                    .scrollContentBackground(.hidden)
                                    .background(Color(typicaHex: store.activeTheme.tokens.bgPrimary))
                                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                                    .onChange(of: isDetailEditorFocused) { _, focused in
                                        layout.isEditorFocused = focused
                                    }
                                    .onChange(of: layout.mode) { _, _ in
                                        if layout.isEditorFocused {
                                            isDetailEditorFocused = true
                                        }
                                    }
                            } else {
                                TypicaViewerRouterView(
                                    detail: detail,
                                    contentDraft: $layout.editorContentDraft,
                                    bridge: store.bridge,
                                    theme: store.activeTheme,
                                    onUpdateTags: { updatedTags in
                                        let isDirty = layout.isEditorDraftDirty
                                        if let updated = try? store.updateSelectedItem(
                                            title: isDirty ? layout.editorTitleDraft : nil,
                                            content: isDirty ? layout.editorContentDraft : nil,
                                            tagNames: updatedTags,
                                            baseRevision: layout.editorDraftBaseRevision ?? detail.item.revision
                                        ) {
                                            layout.applyItemDetail(updated)
                                        }
                                    },
                                    onOpenLinkedItem: { targetItemId in
                                        selectItem(targetItemId)
                                    }
                                )
                                .frame(maxWidth: .infinity, maxHeight: .infinity)
                            }
                        }
                        .padding(16)
                        .navigationTitle(detail.item.title.isEmpty ? "Untitled" : detail.item.title)
                    }
                } else {
                    ContentUnavailableView(
                        "No Item Selected",
                        systemImage: "doc.text",
                        description: Text("Select an item or press Cmd+K to open the Command Palette.")
                    )
                }
            }
        }
        .toolbar {
            ToolbarItemGroup(placement: .primaryAction) {
                Button {
                    dispatcher.execute(commandId: "item.save")
                } label: {
                    Label("Save", systemImage: "checkmark.circle")
                }
                .disabled(store.selectedItemDetail == nil || store.selectedItemDetail?.item.decryptionLocked == true)

                Button {
                    dispatcher.execute(commandId: "item.share")
                } label: {
                    Label("Share", systemImage: "square.and.arrow.up")
                }
                .disabled(store.selectedItemDetail == nil || store.selectedItemDetail?.item.decryptionLocked == true)

                Button {
                    dispatcher.execute(commandId: "nav.toggle_inspector")
                } label: {
                    Label("Inspector", systemImage: "sidebar.right")
                }

                Button {
                    layout.openCommandPalette()
                } label: {
                    Label("Commands", systemImage: "command")
                }
            }
        }
    }

    private var inspectorView: some View {
        List {
            if let detail = store.selectedItemDetail {
                Section("Metadata") {
                    LabeledContent("Kind", value: detail.item.kind.displayTitle)
                    LabeledContent("Revision", value: "\(detail.item.revision)")
                    LabeledContent("Mode", value: detail.item.encryptionMode.rawValue)
                }
                Section("Tags") {
                    if detail.tags.isEmpty {
                        Text("No tags")
                            .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                    } else {
                        ForEach(detail.tags) { tag in
                            Text(tag.name)
                        }
                    }
                }
                Section("Backlinks") {
                    if detail.backlinks.isEmpty {
                        Text("No backlinks")
                            .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                    } else {
                        ForEach(detail.backlinks, id: \.item.id) { link in
                            Button(link.item.title) {
                                selectItem(link.item.id)
                            }
                        }
                    }
                }
                Section("Public Share") {
                    if detail.item.encryptionMode == .e2eeV1 {
                        Label(
                            "Encrypted Privacy Vault items (e2ee_v1) cannot be publicly shared.",
                            systemImage: "lock.shield"
                        )
                        .font(.caption)
                        .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.warning))
                    } else if !authStore.isSignedIn {
                        Text("Sign in or configure a bearer token to manage public share links.")
                            .font(.caption)
                            .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                        Button("Open Auth & Sync Settings") {
                            layout.isAuthPresented = true
                        }
                    } else {
                        if let errorMessage = shareModel.errorMessage {
                            Text(errorMessage)
                                .font(.caption)
                                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.error))
                        } else if let statusMessage = shareModel.statusMessage {
                            Text(statusMessage)
                                .font(.caption)
                                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.success))
                        }
                        if shareModel.activeShares.isEmpty {
                            Text("No active share links loaded.")
                                .font(.caption)
                                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                        } else {
                            ForEach(shareModel.activeShares) { share in
                                VStack(alignment: .leading, spacing: 4) {
                                    Text(shareModel.resolvedURLString(for: share, authStore: authStore))
                                        .font(.caption.monospaced())
                                        .textSelection(.enabled)
                                    HStack(spacing: 8) {
                                        Button("Copy") {
                                            shareModel.copyShareLink(share, authStore: authStore)
                                        }
                                        .buttonStyle(.bordered)
                                        .font(.caption)
                                        Button("Revoke", role: .destructive) {
                                            Task {
                                                await shareModel.revokeShare(slug: share.slug, authStore: authStore)
                                            }
                                        }
                                        .buttonStyle(.bordered)
                                        .font(.caption)
                                    }
                                }
                            }
                        }
                        HStack {
                            Button("Manage Share Links...") {
                                dispatcher.execute(commandId: "item.share")
                            }
                            Spacer()
                            Button {
                                Task {
                                    await shareModel.loadShares(for: detail.item, authStore: authStore)
                                }
                            } label: {
                                Image(systemName: "arrow.clockwise")
                            }
                            .buttonStyle(.borderless)
                        }
                    }
                }
                .task(id: "\(detail.item.id)-\(authStore.isSignedIn)-\(layout.isInspectorPresented)") {
                    if layout.isInspectorPresented && authStore.isSignedIn && detail.item.encryptionMode != .e2eeV1 && !detail.item.decryptionLocked {
                        await shareModel.loadShares(for: detail.item, authStore: authStore)
                    }
                }
            } else {
                Text("Select an item to inspect.")
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
            }
        }
        .navigationTitle("Inspector")
    }

    private var quickCaptureBar: some View {
        HStack(spacing: 8) {
            TextField("Quick capture note...", text: $quickCaptureText)
                .textFieldStyle(.roundedBorder)
                .onSubmit {
                    submitQuickCapture()
                }
            Button {
                submitQuickCapture()
            } label: {
                Image(systemName: "plus.circle.fill")
                    .font(.title2)
            }
            .disabled(quickCaptureText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(.ultraThinMaterial)
    }

    private func submitQuickCapture() {
        if dispatcher.submitQuickCapture(text: quickCaptureText) {
            quickCaptureText = ""
        }
    }

    private func selectFolder(_ folderId: String?) {
        dispatcher.selectFolder(folderId)
    }

    private func selectItem(_ itemId: String) {
        _ = dispatcher.selectItem(itemId)
    }
}

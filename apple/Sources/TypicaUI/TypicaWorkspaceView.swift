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
    @State private var configKeyInput: String = TypicaWorkspaceBridge.aiGlobalEnabledConfigKey
    @State private var configValueInput: String = "true"
    @State private var configBaseRevisionInput: String = ""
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
                .sheet(isPresented: $layout.isGraphPresented) {
                    KnowledgeGraphView(store: store) { selectedId in
                        selectItem(selectedId)
                    }
                }
                .sheet(isPresented: $layout.isConfigPresented) {
                    workspaceConfigSheetView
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
            if locked {
                configKeyInput = ""
                configValueInput = ""
                configBaseRevisionInput = ""
            }
            _ = shareFlushCoordinator.handleLockStateChange(
                wasLocked: wasLocked,
                isLocked: locked,
                store: store,
                layout: layout,
                authStore: authStore
            )
        }
        .onChange(of: store.inspectedConfigEntry) { _, entry in
            guard !store.isAppLocked, let entry else {
                return
            }
            configKeyInput = entry.key
            configValueInput = entry.valueJson
            configBaseRevisionInput = "\(entry.revision)"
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
                        layout.isGraphPresented = true
                    } label: {
                        Image(systemName: "point.3.connected.trianglepath.dotted")
                    }
                    Button {
                        layout.isSettingsPresented = true
                    } label: {
                        Image(systemName: "paintpalette")
                    }
                    Button {
                        layout.isConfigPresented = true
                    } label: {
                        Image(systemName: "slider.horizontal.3")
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
                Button {
                    layout.isGraphPresented = true
                } label: {
                    Label("Knowledge Graph", systemImage: "point.3.connected.trianglepath.dotted")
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
                    layout.isConfigPresented = true
                } label: {
                    HStack {
                        Label("Workspace Config & AI", systemImage: "slider.horizontal.3")
                        Spacer()
                        Text(store.aiGlobalPolicy.enabled ? "AI On" : "AI Off")
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(
                                Color(
                                    typicaHex: store.aiGlobalPolicy.enabled
                                        ? store.activeTheme.tokens.success
                                        : store.activeTheme.tokens.warning
                                )
                            )
                    }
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

    private var searchPlaceholder: String {
        switch store.searchMode {
        case .localFts:
            return "Search Local FTS5 & Vault..."
        case .hybrid:
            return "Search Hybrid (FTS5 + Semantic)..."
        case .semantic:
            return "Search Semantic Vectors..."
        }
    }

    private var itemListView: some View {
        VStack(spacing: 0) {
            VStack(spacing: 8) {
                HStack(spacing: 8) {
                    Image(systemName: "magnifyingglass")
                        .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                    TextField(
                        searchPlaceholder,
                        text: Binding(
                            get: { store.searchQuery },
                            set: { store.performSearch($0) }
                        )
                    )
                    .textFieldStyle(.plain)
                    if store.isSearching {
                        ProgressView()
                            .controlSize(.small)
                    } else if !store.searchQuery.isEmpty {
                        Button {
                            store.performSearch("")
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                        }
                        .buttonStyle(.plain)
                    }
                }

                Picker(
                    "Search Mode",
                    selection: Binding(
                        get: { store.searchMode },
                        set: { store.setSearchMode($0) }
                    )
                ) {
                    ForEach(SearchMode.allCases) { mode in
                        Text(mode.displayTitle).tag(mode)
                    }
                }
                .pickerStyle(.segmented)

                if let searchNotice = store.searchNotice {
                    HStack(spacing: 6) {
                        Image(systemName: "info.circle")
                        Text(searchNotice)
                            .lineLimit(2)
                        Spacer()
                    }
                    .font(.caption2)
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.warning))
                }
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
                                Spacer()
                                if hit.isRemote {
                                    Text(searchHitBadgeText(hit))
                                        .font(.caption2.monospaced())
                                        .padding(.horizontal, 5)
                                        .padding(.vertical, 2)
                                        .background(Color(typicaHex: store.activeTheme.tokens.bgElevated))
                                        .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                                        .clipShape(RoundedRectangle(cornerRadius: 4))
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

    private func searchHitBadgeText(_ hit: WorkspaceSearchHit) -> String {
        if let vRank = hit.vectorRank, let fRank = hit.ftsRank {
            return "F#\(fRank) V#\(vRank)"
        }
        if let vRank = hit.vectorRank {
            return "V#\(vRank)"
        }
        if let fRank = hit.ftsRank {
            return "F#\(fRank)"
        }
        return String(format: "%.2f", hit.score)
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
                    layout.isGraphPresented = true
                } label: {
                    Label("Graph", systemImage: "point.3.connected.trianglepath.dotted")
                }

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
                Section("Revisions") {
                    let isVaultLockedForItem = detail.item.decryptionLocked
                        || (store.isItemVaultIsolated(detail.item) && !store.vaultUnlocked)
                    if isVaultLockedForItem {
                        Label(
                            "Unlock the Privacy Vault to inspect and restore encrypted item revisions.",
                            systemImage: "lock.shield"
                        )
                        .font(.caption)
                        .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.warning))
                        HStack {
                            Button("Unlock Privacy Vault...") {
                                layout.isAuthPresented = true
                            }
                            .buttonStyle(.bordered)
                            .font(.caption)
                            Spacer()
                            Button("Restore") {}
                                .buttonStyle(.bordered)
                                .font(.caption)
                                .disabled(true)
                        }
                    } else {
                        if store.isLoadingItemRevisions && store.selectedItemRevisions.isEmpty {
                            HStack(spacing: 8) {
                                ProgressView()
                                    .controlSize(.small)
                                Text("Loading revisions...")
                                    .font(.caption)
                                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                            }
                        } else if let revError = store.itemRevisionsError {
                            Text(revError)
                                .font(.caption)
                                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.error))
                        } else if store.selectedItemRevisions.isEmpty {
                            Text("No saved revisions.")
                                .font(.caption)
                                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                        } else {
                            ForEach(store.selectedItemRevisions) { rev in
                                VStack(alignment: .leading, spacing: 4) {
                                    HStack(spacing: 6) {
                                        Text("r\(rev.revision)")
                                            .font(.caption.monospaced().weight(.semibold))
                                        Text(rev.actor)
                                            .font(.caption2)
                                            .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                                        Spacer()
                                        Text(
                                            Date(timeIntervalSince1970: TimeInterval(rev.createdAt) / 1000.0)
                                                .formatted(date: .abbreviated, time: .shortened)
                                        )
                                        .font(.caption2)
                                        .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                                    }
                                    if detail.item.encryptionMode == .e2eeV1 {
                                        Text("Encrypted revision")
                                            .font(.caption)
                                            .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgSecondary))
                                    } else {
                                        Text(rev.title.isEmpty ? "Untitled" : rev.title)
                                            .font(.caption.weight(.medium))
                                            .lineLimit(1)
                                        if let preview = rev.contentInline?.trimmingCharacters(in: .whitespacesAndNewlines),
                                           !preview.isEmpty {
                                            Text(preview)
                                                .font(.caption2)
                                                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgSecondary))
                                                .lineLimit(2)
                                        }
                                    }
                                    HStack {
                                        if rev.revision == detail.item.revision {
                                            Text("Current")
                                                .font(.caption2.weight(.semibold))
                                                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.accent))
                                        }
                                        Spacer()
                                        Button("Restore") {
                                            _ = dispatcher.restoreItemRevision(
                                                itemId: detail.item.id,
                                                revision: rev.revision
                                            )
                                        }
                                        .buttonStyle(.bordered)
                                        .font(.caption)
                                        .disabled(
                                            store.isAppLocked
                                                || isVaultLockedForItem
                                                || store.isRestoringItemRevision
                                        )
                                    }
                                }
                                .padding(.vertical, 2)
                            }
                        }

                        HStack {
                            Spacer()
                            Button {
                                Task {
                                    await store.refreshSelectedItemRevisions(for: detail.item.id)
                                }
                            } label: {
                                Image(systemName: "arrow.clockwise")
                            }
                            .buttonStyle(.borderless)
                            .disabled(
                                store.isAppLocked
                                    || store.isLoadingItemRevisions
                                    || store.isRestoringItemRevision
                            )
                        }
                    }
                }
                .task(id: "\(detail.item.id)-\(detail.item.revision)-\(layout.isInspectorPresented)-\(store.vaultUnlocked)") {
                    if layout.isInspectorPresented && !store.isAppLocked {
                        await store.refreshSelectedItemRevisions(for: detail.item.id)
                    }
                }
                Section("AI Index") {
                    if store.isItemVaultIsolated(detail.item) {
                        Label(
                            "AI indexing is disabled for Privacy Vault (e2ee_v1) items.",
                            systemImage: "lock.shield"
                        )
                        .font(.caption)
                        .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.warning))
                    } else {
                        if !store.aiGlobalPolicy.enabled {
                            VStack(alignment: .leading, spacing: 4) {
                                Label(
                                    "AI indexing is disabled by workspace policy (ai.global_enabled = false).",
                                    systemImage: "pause.circle.fill"
                                )
                                .font(.caption)
                                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.warning))
                                if store.aiGlobalPolicyIsCachedFallback {
                                    Text("Using cached offline workspace policy.")
                                        .font(.caption2)
                                        .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                                }
                            }
                        }
                        if let status = store.aiIndexStatus, status.itemId == detail.item.id {
                            HStack {
                                Text("Status")
                                Spacer()
                                aiStatusBadge(status.status)
                            }
                            if let reason = status.policyReason, !reason.isEmpty {
                                Text(reason)
                                    .font(.caption)
                                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                            }
                        } else if store.isLoadingAiStatus {
                            HStack(spacing: 8) {
                                ProgressView()
                                    .controlSize(.small)
                                Text("Checking AI index status...")
                                    .font(.caption)
                                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                            }
                        } else if !store.syncStatus.isConfigured {
                            Text("Configure sync to inspect or reindex AI vectors.")
                                .font(.caption)
                                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                        } else {
                            Text("AI status unavailable.")
                                .font(.caption)
                                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                        }

                        if let aiError = store.aiStatusError {
                            Text(aiError)
                                .font(.caption)
                                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.error))
                        } else if let aiMessage = store.aiStatusMessage {
                            Text(aiMessage)
                                .font(.caption)
                                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgSecondary))
                        }

                        HStack {
                            Button {
                                Task {
                                    _ = await store.triggerAiReindex(for: detail.item.id)
                                }
                            } label: {
                                if store.isReindexingAi {
                                    ProgressView()
                                        .controlSize(.small)
                                } else {
                                    Label("Reindex", systemImage: "sparkles")
                                }
                            }
                            .buttonStyle(.bordered)
                            .disabled(
                                !store.syncStatus.isConfigured
                                    || !store.aiGlobalPolicy.enabled
                                    || store.isLoadingAiStatus
                                    || store.isReindexingAi
                                    || detail.item.decryptionLocked
                            )

                            Spacer()

                            Button {
                                Task {
                                    _ = await store.getAiGlobalEnabled()
                                    await store.refreshAiIndexStatus(for: detail.item.id)
                                }
                            } label: {
                                Image(systemName: "arrow.clockwise")
                            }
                            .buttonStyle(.borderless)
                            .disabled(!store.syncStatus.isConfigured || store.isLoadingAiStatus || store.isReindexingAi)
                        }
                    }
                }
                .task(id: "\(detail.item.id)-\(layout.isInspectorPresented)-\(store.syncStatus.isConfigured)") {
                    if layout.isInspectorPresented && !store.isItemVaultIsolated(detail.item) {
                        _ = await store.getAiGlobalEnabled()
                        await store.refreshAiIndexStatus(for: detail.item.id)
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

            Section("Global AI & Remote Config") {
                globalAiPolicyControls
                remoteConfigInspectorControls
            }
            .task(id: "inspector-config-\(layout.isInspectorPresented)-\(store.syncStatus.isConfigured)") {
                if layout.isInspectorPresented && !store.isAppLocked {
                    _ = await store.getAiGlobalEnabled()
                }
            }
        }
        .navigationTitle("Inspector")
    }

    private var globalAiEnabledBinding: Binding<Bool> {
        Binding(
            get: { store.aiGlobalPolicy.enabled },
            set: { nextValue in
                Task {
                    _ = await store.setAiGlobalEnabled(nextValue)
                }
            }
        )
    }

    public enum ConfigBaseRevisionParseResult: Equatable, Sendable {
        case empty
        case valid(UInt64)
        case invalid(String)

        public var baseRevision: UInt64? {
            switch self {
            case .empty:
                return nil
            case .valid(let revision):
                return revision
            case .invalid:
                return nil
            }
        }

        public var isValid: Bool {
            switch self {
            case .empty, .valid:
                return true
            case .invalid:
                return false
            }
        }

        public var errorMessage: String? {
            switch self {
            case .empty, .valid:
                return nil
            case .invalid(let message):
                return message
            }
        }
    }

    public static func validateConfigBaseRevisionInput(_ raw: String) -> ConfigBaseRevisionParseResult {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return .empty
        }
        guard trimmed.allSatisfy(\.isASCII),
              trimmed.allSatisfy(\.isNumber),
              let revision = UInt64(trimmed),
              revision >= 1 else {
            return .invalid("Base revision must be a positive integer.")
        }
        return .valid(revision)
    }

    public static func canSaveRemoteConfig(
        isAppLocked: Bool,
        isSyncConfigured: Bool,
        isLoadingConfig: Bool,
        isSavingConfig: Bool,
        keyInput: String,
        baseRevisionInput: String
    ) -> Bool {
        !isAppLocked
            && isSyncConfigured
            && !isLoadingConfig
            && !isSavingConfig
            && !keyInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && validateConfigBaseRevisionInput(baseRevisionInput).isValid
    }

    private var configBaseRevisionValidation: ConfigBaseRevisionParseResult {
        Self.validateConfigBaseRevisionInput(configBaseRevisionInput)
    }

    private var workspaceConfigSheetView: some View {
        NavigationStack {
            List {
                Section("Global AI Indexing Policy (ai.global_enabled)") {
                    globalAiPolicyControls
                }
                Section("Remote Config (/v1/config/:key)") {
                    remoteConfigInspectorControls
                }
                if !store.cachedConfigs.isEmpty {
                    Section("Cached Config Entries") {
                        ForEach(store.cachedConfigs) { entry in
                            Button {
                                configKeyInput = entry.key
                                configValueInput = entry.valueJson
                                configBaseRevisionInput = "\(entry.revision)"
                            } label: {
                                VStack(alignment: .leading, spacing: 2) {
                                    HStack {
                                        Text(entry.key)
                                            .font(.caption.monospaced().weight(.semibold))
                                        Spacer()
                                        Text("rev \(entry.revision)")
                                            .font(.caption2.monospaced())
                                            .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                                    }
                                    Text(entry.valueJson)
                                        .font(.caption2.monospaced())
                                        .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgSecondary))
                                        .lineLimit(2)
                                }
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
            }
            .navigationTitle("Workspace Config & AI")
            .toolbar {
                ToolbarItem(placement: .primaryAction) {
                    Button("Done") {
                        layout.isConfigPresented = false
                    }
                }
            }
            .task(id: "sheet-config-\(layout.isConfigPresented)-\(store.syncStatus.isConfigured)") {
                if layout.isConfigPresented && !store.isAppLocked {
                    _ = await store.getAiGlobalEnabled()
                    let trimmedKey = configKeyInput.trimmingCharacters(in: .whitespacesAndNewlines)
                    if !trimmedKey.isEmpty {
                        _ = await store.getRemoteConfig(key: trimmedKey)
                    }
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 460, idealWidth: 560, minHeight: 420, idealHeight: 560)
        #endif
    }

    @ViewBuilder
    private var globalAiPolicyControls: some View {
        Toggle("Global AI Indexing", isOn: globalAiEnabledBinding)
            .disabled(store.isAppLocked || store.isLoadingAiGlobalPolicy || store.isUpdatingAiGlobalPolicy)

        HStack(spacing: 8) {
            Text(
                store.aiGlobalPolicy.revision.map { "rev \($0)" } ?? "unconfigured"
            )
            .font(.caption2.monospaced())
            .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))

            if store.aiGlobalPolicyIsCachedFallback {
                Text("Cached (Offline)")
                    .font(.caption2.weight(.semibold))
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(Color(typicaHex: store.activeTheme.tokens.warning).opacity(0.16))
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.warning))
                    .clipShape(Capsule())
            } else if store.syncStatus.isConfigured {
                Text("Synced")
                    .font(.caption2.weight(.semibold))
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(Color(typicaHex: store.activeTheme.tokens.success).opacity(0.16))
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.success))
                    .clipShape(Capsule())
            }

            Spacer()

            if store.isLoadingAiGlobalPolicy || store.isUpdatingAiGlobalPolicy {
                ProgressView()
                    .controlSize(.small)
            } else {
                Button {
                    Task {
                        _ = await store.getAiGlobalEnabled()
                    }
                } label: {
                    Image(systemName: "arrow.clockwise")
                }
                .buttonStyle(.borderless)
                .disabled(store.isAppLocked)
            }
        }

        if let conflict = store.aiGlobalPolicyConflict {
            VStack(alignment: .leading, spacing: 6) {
                Label("Revision Conflict (409): \(conflict)", systemImage: "exclamationmark.triangle.fill")
                    .font(.caption)
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.error))
                Button("Reload Latest Policy") {
                    Task {
                        _ = await store.getAiGlobalEnabled()
                    }
                }
                .buttonStyle(.bordered)
                .font(.caption)
            }
        } else if let error = store.aiGlobalPolicyError {
            HStack {
                Text(error)
                    .font(.caption)
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.error))
                Spacer()
                Button("Dismiss") {
                    store.clearAiGlobalPolicyError()
                }
                .buttonStyle(.borderless)
                .font(.caption)
            }
        } else if let message = store.aiGlobalPolicyMessage {
            Text(message)
                .font(.caption)
                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgSecondary))
        }
    }

    @ViewBuilder
    private var remoteConfigInspectorControls: some View {
        TextField("Config key (e.g. theme.active)", text: $configKeyInput)
            .textFieldStyle(.roundedBorder)
            .font(.caption.monospaced())

        TextField("Value JSON (e.g. \"dark\", true)", text: $configValueInput)
            .textFieldStyle(.roundedBorder)
            .font(.caption.monospaced())

        TextField("Base revision (optional)", text: $configBaseRevisionInput)
            .textFieldStyle(.roundedBorder)
            .font(.caption.monospaced())

        if let revisionError = configBaseRevisionValidation.errorMessage {
            Text(revisionError)
                .font(.caption)
                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.error))
        }

        HStack(spacing: 8) {
            Button("Fetch") {
                Task {
                    _ = await store.getRemoteConfig(key: configKeyInput)
                }
            }
            .buttonStyle(.bordered)
            .disabled(
                store.isAppLocked
                    || store.isLoadingConfig
                    || store.isSavingConfig
                    || configKeyInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            )

            Button("Save") {
                let validation = configBaseRevisionValidation
                guard validation.isValid else {
                    return
                }
                Task {
                    _ = await store.putRemoteConfig(
                        key: configKeyInput,
                        valueJson: configValueInput,
                        baseRevision: validation.baseRevision
                    )
                }
            }
            .buttonStyle(.borderedProminent)
            .disabled(
                !Self.canSaveRemoteConfig(
                    isAppLocked: store.isAppLocked,
                    isSyncConfigured: store.syncStatus.isConfigured,
                    isLoadingConfig: store.isLoadingConfig,
                    isSavingConfig: store.isSavingConfig,
                    keyInput: configKeyInput,
                    baseRevisionInput: configBaseRevisionInput
                )
            )

            Spacer()

            if store.isLoadingConfig || store.isSavingConfig {
                ProgressView()
                    .controlSize(.small)
            }
        }

        if let entry = store.inspectedConfigEntry {
            HStack {
                Text("\(entry.key) = \(entry.valueJson)")
                    .font(.caption2.monospaced())
                    .lineLimit(2)
                Spacer()
                Text(store.inspectedConfigIsCachedFallback ? "cached r\(entry.revision)" : "r\(entry.revision)")
                    .font(.caption2.monospaced())
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
            }
        }

        if let conflict = store.configConflict {
            VStack(alignment: .leading, spacing: 6) {
                Label("Revision Conflict (409): \(conflict)", systemImage: "exclamationmark.triangle.fill")
                    .font(.caption)
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.error))
                Button("Reload Latest Config") {
                    Task {
                        _ = await store.getRemoteConfig(key: configKeyInput)
                    }
                }
                .buttonStyle(.bordered)
                .font(.caption)
            }
        } else if let error = store.configError {
            HStack {
                Text(error)
                    .font(.caption)
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.error))
                Spacer()
                Button("Dismiss") {
                    store.clearConfigError()
                }
                .buttonStyle(.borderless)
                .font(.caption)
            }
        } else if let message = store.configStatusMessage {
            Text(message)
                .font(.caption)
                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgSecondary))
        }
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

    private func aiStatusBadge(_ status: AiIndexStatus) -> some View {
        let tint: Color
        switch status {
        case .indexed:
            tint = Color(typicaHex: store.activeTheme.tokens.success)
        case .pending:
            tint = Color(typicaHex: store.activeTheme.tokens.info)
        case .failed:
            tint = Color(typicaHex: store.activeTheme.tokens.error)
        case .disabled:
            tint = Color(typicaHex: store.activeTheme.tokens.fgMuted)
        }
        return Text(status.displayTitle)
            .font(.caption2.weight(.semibold))
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .background(tint.opacity(0.14))
            .foregroundStyle(tint)
            .clipShape(Capsule())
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

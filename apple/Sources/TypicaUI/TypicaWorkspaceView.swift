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
    @State private var newFolderParentId: String?
    @State private var isCreatingFolder: Bool = false
    @State private var isCreatingTag: Bool = false
    @State private var newTagName: String = ""
    @State private var newTagColor: String = ""
    @State private var newItemTagName: String = ""
    @State private var editingFolder: WorkspaceFolder?
    @State private var folderEditName: String = ""
    @State private var folderEditParentId: String?
    @State private var folderEditAiPolicy: FolderAiPolicy = .inherit
    @State private var folderEditIcon: String = ""
    @State private var shareModel = PublicShareSheetModel()
    @State private var exportModel = ItemExportSheetModel()
    @State private var configKeyInput: String = TypicaWorkspaceBridge.aiGlobalEnabledConfigKey
    @State private var configValueInput: String = "true"
    @State private var configBaseRevisionInput: String = ""
    private let shareFlushCoordinator: ShareBlobFlushCoordinator
    @FocusState private var isEditorFindFieldFocused: Bool
    @FocusState private var isWorkspaceSearchFocused: Bool
    @FocusState private var focusedPaneTarget: WorkspacePaneFocus?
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

    public static func resolveEditorFindEmacsIsearchCommand(
        key: KeyEquivalent,
        characters: String = "",
        modifiers: EventModifiers,
        keymapMode: KeymapMode,
        isAppLocked: Bool,
        hasPresentedModal: Bool,
        isFindPresented: Bool,
        isFindBarFocused: Bool
    ) -> String? {
        guard keymapMode == .emacs,
              !isAppLocked,
              !hasPresentedModal,
              isFindPresented,
              isFindBarFocused else {
            return nil
        }
        let relevantModifiers = modifiers.intersection([.control, .command, .option, .shift])
        guard relevantModifiers == .control else {
            return nil
        }
        switch normalizeControlShortcutCharacter(key.character, fallbackCharacters: characters) {
        case "s":
            return "emacs.isearch_forward"
        case "r":
            return "emacs.isearch_backward"
        default:
            return nil
        }
    }

    @discardableResult
    public static func dispatchEditorFindEmacsIsearchKey(
        key: KeyEquivalent,
        characters: String = "",
        modifiers: EventModifiers,
        keymapMode: KeymapMode,
        isAppLocked: Bool,
        hasPresentedModal: Bool,
        isFindPresented: Bool,
        isFindBarFocused: Bool,
        dispatcher: WorkspaceCommandDispatcher
    ) -> Bool {
        guard let commandId = resolveEditorFindEmacsIsearchCommand(
            key: key,
            characters: characters,
            modifiers: modifiers,
            keymapMode: keymapMode,
            isAppLocked: isAppLocked,
            hasPresentedModal: hasPresentedModal,
            isFindPresented: isFindPresented,
            isFindBarFocused: isFindBarFocused
        ) else {
            return false
        }
        dispatcher.execute(commandId: commandId)
        return true
    }

    @discardableResult
    public static func dispatchEditorFindSubmit(
        isBackwardPrompt: Bool,
        dispatcher: WorkspaceCommandDispatcher
    ) -> String {
        let commandId = isBackwardPrompt ? "editor.find_prev" : "editor.find_next"
        dispatcher.execute(commandId: commandId)
        return commandId
    }

    private static func normalizeControlShortcutCharacter(
        _ character: Character,
        fallbackCharacters: String
    ) -> String? {
        if let mapped = mapControlShortcutToken(String(character)) {
            return mapped
        }
        if let scalar = character.unicodeScalars.first,
           scalar.value >= 0x20,
           scalar.value != 0x7F {
            return nil
        }
        return mapControlShortcutToken(fallbackCharacters)
    }

    private static func mapControlShortcutToken(_ raw: String) -> String? {
        if raw.unicodeScalars.count == 1, let scalar = raw.unicodeScalars.first {
            if scalar.value == 0x13 {
                return "s"
            }
            if scalar.value == 0x12 {
                return "r"
            }
        }
        let lower = raw.lowercased()
        if lower == "s" || lower == "r" {
            return lower
        }
        return nil
    }

    private var hasPresentedWorkspaceModal: Bool {
        layout.hasPresentedModal
            || isCreatingFolder
            || isCreatingTag
            || editingFolder != nil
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
        applyGlobalLifecycleObservers(to: rootGateView)
    }

    @ViewBuilder
    private var rootGateView: some View {
        if Self.shouldShowLockGate(for: store) {
            DeviceLockGateView(workspaceStore: store, authStore: authStore)
        } else {
            unlockedWorkspaceView
        }
    }

    private var unlockedWorkspaceView: some View {
        let base = workspaceGeometryShell
            .background(workspaceKeyboardShortcuts)
        let withPrimarySheets = applyPrimaryWorkspaceSheets(to: base)
        let withAllSheets = applySecondaryWorkspaceSheets(to: withPrimarySheets)
        let withAlerts = applyWorkspaceAlerts(to: withAllSheets)
        #if os(macOS)
        return withAlerts.sheet(item: $layout.collectionSession) { session in
            MacCollectionSheet(session: session, store: store, layout: layout)
        }
        #else
        return withAlerts
        #endif
    }

    private var workspaceGeometryShell: some View {
        GeometryReader { proxy in
            let withGeometry = applyGeometryObservers(to: modeShellView, proxy: proxy)
            let withStore = applyStoreObservers(to: withGeometry)
            applyFocusObservers(to: withStore)
        }
    }

    private var modeShellView: some View {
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
    }

    private func applyGeometryObservers<Content: View>(to content: Content, proxy: GeometryProxy) -> some View {
        content
            .onAppear {
                layout.bind(to: store)
                layout.updateContainerMetrics(
                    width: proxy.size.width,
                    isCompactSizeClass: horizontalSizeClass == .compact
                )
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

    private func applyStoreObservers<Content: View>(to content: Content) -> some View {
        content
            .onChange(of: store.selectedItemDetail) { _, newDetail in
                layout.reconcile(with: newDetail)
            }
            .onChange(of: store.selectedItemId) { _, _ in
                shareModel.resetForItemChange()
                exportModel.resetForItemChange()
            }
            .onChange(of: store.vaultUnlocked) { _, unlocked in
                if !unlocked && store.selectedItemDetail == nil {
                    layout.redactLockedDraft()
                } else {
                    layout.reconcile(with: store.selectedItemDetail)
                }
            }
    }

    private func applyFocusObservers<Content: View>(to content: Content) -> some View {
        content
            .onChange(of: layout.focusRequestToken) { _, _ in
                if let pane = layout.focusedPane {
                    focusedPaneTarget = pane
                }
            }
            .onChange(of: layout.focusedPane) { _, newPane in
                if let newPane, focusedPaneTarget != newPane {
                    focusedPaneTarget = newPane
                }
            }
            .onChange(of: focusedPaneTarget) { _, newTarget in
                if let newTarget, layout.focusedPane != newTarget {
                    layout.focusedPane = newTarget
                }
            }
    }

    private func applyPrimaryWorkspaceSheets<Content: View>(to content: Content) -> some View {
        content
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
                shareSheetContent
            }
    }

    private func applySecondaryWorkspaceSheets<Content: View>(to content: Content) -> some View {
        content
            .sheet(isPresented: $layout.isExportSheetPresented) {
                exportSheetContent
            }
            .sheet(isPresented: $layout.isGraphPresented) {
                KnowledgeGraphView(store: store) { selectedId in
                    selectItem(selectedId)
                }
            }
            .sheet(isPresented: $layout.isConfigPresented) {
                workspaceConfigSheetView
            }
            .sheet(item: $editingFolder) { folder in
                folderEditorSheet(folder)
            }
    }

    @ViewBuilder
    private var shareSheetContent: some View {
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

    @ViewBuilder
    private var exportSheetContent: some View {
        if let detail = store.selectedItemDetail {
            ItemExportSheetView(
                item: detail.item,
                store: store,
                model: exportModel,
                onOpenAuth: {
                    layout.isAuthPresented = true
                }
            )
        } else {
            ContentUnavailableView(
                "No Item Selected",
                systemImage: "square.and.arrow.down",
                description: Text("Select an item before exporting.")
            )
        }
    }

    private var workspaceKeyboardShortcuts: some View {
        Group {
            Button("") {
                layout.openCommandPalette()
            }
            .keyboardShortcut("k", modifiers: .command)
            Button("") {
                dispatcher.execute(commandId: "editor.find")
            }
            .keyboardShortcut("f", modifiers: .command)
            Button("") {
                dispatcher.execute(commandId: "nav.back")
            }
            .keyboardShortcut("[", modifiers: .command)
            Button("") {
                dispatcher.execute(commandId: "nav.forward")
            }
            .keyboardShortcut("]", modifiers: .command)
            Button("") {
                dispatcher.execute(commandId: "nav.prev_tab")
            }
            .keyboardShortcut("[", modifiers: [.command, .shift])
            Button("") {
                dispatcher.execute(commandId: "nav.next_tab")
            }
            .keyboardShortcut("]", modifiers: [.command, .shift])
        }
        .opacity(0)
        .frame(width: 0, height: 0)
    }

    private func applyWorkspaceAlerts<Content: View>(to content: Content) -> some View {
        content
            .alert("New Folder", isPresented: $isCreatingFolder) {
                TextField("Folder name", text: $newFolderName)
                Button("Create") {
                    createNewFolderFromAlert()
                }
                Button("Cancel", role: .cancel) {
                    newFolderName = ""
                    newFolderParentId = nil
                }
            }
            .alert("New Tag", isPresented: $isCreatingTag) {
                TextField("Tag name (e.g. research/ml)", text: $newTagName)
                TextField("Hex color (optional, e.g. #2563EB)", text: $newTagColor)
                Button("Create") {
                    createNewTagFromAlert()
                }
                Button("Cancel", role: .cancel) {
                    newTagName = ""
                    newTagColor = ""
                }
            }
    }

    private func createNewFolderFromAlert() {
        let trimmed = newFolderName.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty,
           let folder = try? store.createFolder(name: trimmed, parentId: newFolderParentId) {
            selectFolder(folder.id)
        }
        newFolderName = ""
        newFolderParentId = nil
    }

    private func createNewTagFromAlert() {
        let trimmedName = newTagName.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedColor = newTagColor.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmedName.isEmpty {
            _ = try? store.createTag(
                name: trimmedName,
                color: trimmedColor.isEmpty ? nil : trimmedColor
            )
        }
        newTagName = ""
        newTagColor = ""
    }

    private func applyGlobalLifecycleObservers<Content: View>(to content: Content) -> some View {
        content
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
                if let pending = store.pendingRemoteKeymapOverrides {
                    Section("Pending Keymap Approval") {
                        remoteKeymapApprovalBanner(pending)
                            .listRowInsets(EdgeInsets())
                    }
                }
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
                    Button {
                        store.selectTrashFilter()
                        layout.compactPath = [.folder(nil)]
                    } label: {
                        Label("Trash", systemImage: "trash")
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
            .focused($focusedPaneTarget, equals: .sidebar)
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
        .focusable()
        .focused($focusedPaneTarget, equals: .sidebar)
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
                    store.selectTrashFilter()
                } label: {
                    HStack {
                        Label("Trash", systemImage: "trash")
                        Spacer()
                        if store.trashOnlyFilter {
                            Image(systemName: "checkmark")
                                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.accent))
                        }
                    }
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
                ForEach(orderedSidebarFolders(), id: \.folder.id) { entry in
                    let folder = entry.folder
                    Button {
                        selectFolder(folder.id)
                    } label: {
                        HStack(spacing: 6) {
                            if entry.depth > 0 {
                                Spacer()
                                    .frame(width: CGFloat(min(entry.depth, 4)) * 12)
                            }
                            Label(
                                folder.name,
                                systemImage: folder.isVault ? "lock.shield" : "folder"
                            )
                            Spacer()
                            if folder.aiIndexPolicy != .inherit {
                                Text(folder.aiIndexPolicy == .enabled ? "AI On" : "AI Off")
                                    .font(.caption2.weight(.semibold))
                                    .foregroundStyle(
                                        Color(
                                            typicaHex: folder.aiIndexPolicy == .enabled
                                                ? store.activeTheme.tokens.success
                                                : store.activeTheme.tokens.warning
                                        )
                                    )
                            }
                            if store.selectedFolderId == folder.id {
                                Image(systemName: "checkmark")
                                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.accent))
                            }
                        }
                    }
                    .buttonStyle(.plain)
                    .contextMenu {
                        Button("New Subfolder...") {
                            newFolderParentId = folder.id
                            newFolderName = ""
                            isCreatingFolder = true
                        }
                        Button("Edit Folder / AI Policy...") {
                            beginEditingFolder(folder)
                        }
                        Menu("Move to Parent") {
                            Button("Root (Top Level)") {
                                _ = try? store.updateFolder(
                                    id: folder.id,
                                    patch: WorkspaceFolderPatch(clearParent: true)
                                )
                            }
                            ForEach(store.validParentFolders(forFolderId: folder.id)) { parent in
                                Button(parent.name) {
                                    _ = try? store.updateFolder(
                                        id: folder.id,
                                        patch: WorkspaceFolderPatch(parentId: parent.id)
                                    )
                                }
                            }
                        }
                        Menu("AI Index Policy") {
                            ForEach(FolderAiPolicy.allCases, id: \.self) { policy in
                                Button(policy.displayTitle) {
                                    _ = try? store.updateFolder(
                                        id: folder.id,
                                        patch: WorkspaceFolderPatch(aiIndexPolicy: policy)
                                    )
                                }
                            }
                        }
                        Divider()
                        Button("Move to Trash") {
                            try? store.deleteFolder(id: folder.id, permanent: false)
                        }
                        Button("Delete Permanently", role: .destructive) {
                            try? store.deleteFolder(id: folder.id, permanent: true)
                        }
                    }
                }
            }

            Section {
                ForEach(store.tags) { tag in
                    Button {
                        store.selectTag(tag.name)
                    } label: {
                        HStack {
                            if let hex = tag.color, !hex.isEmpty {
                                Circle()
                                    .fill(Color(typicaHex: hex))
                                    .frame(width: 8, height: 8)
                            }
                            Label(tag.name, systemImage: "tag")
                            Spacer()
                            if store.selectedTagName == tag.name {
                                Image(systemName: "checkmark")
                                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.accent))
                            }
                        }
                    }
                    .buttonStyle(.plain)
                    .contextMenu {
                        Button("Filter by Tag") {
                            store.selectTag(tag.name)
                        }
                        Divider()
                        Button("Move to Trash") {
                            try? store.deleteTag(id: tag.id, permanent: false)
                        }
                        Button("Delete Permanently", role: .destructive) {
                            try? store.deleteTag(id: tag.id, permanent: true)
                        }
                    }
                }
            } header: {
                HStack {
                    Text("Tags")
                    Spacer()
                    Button {
                        newTagName = ""
                        newTagColor = ""
                        isCreatingTag = true
                    } label: {
                        Image(systemName: "plus")
                    }
                    .buttonStyle(.borderless)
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
        .focused($focusedPaneTarget, equals: .sidebar)
        .navigationTitle("Typica")
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button {
                    newFolderParentId = nil
                    newFolderName = ""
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
                    .focused($isWorkspaceSearchFocused)
                    .onChange(of: layout.isSearchFocused) { _, focused in
                        if focused {
                            isWorkspaceSearchFocused = true
                        }
                    }
                    .onChange(of: isWorkspaceSearchFocused) { _, focused in
                        if layout.isSearchFocused != focused {
                            layout.isSearchFocused = focused
                        }
                    }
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

            if store.trashOnlyFilter {
                HStack {
                    Label("Trash", systemImage: "trash")
                        .font(.caption.weight(.semibold))
                    Spacer()
                    Button("Empty Trash", role: .destructive) {
                        try? store.purgeTrash()
                    }
                    .buttonStyle(.bordered)
                    .font(.caption)
                    .disabled(
                        store.items.isEmpty
                            && store.deletedFolders.isEmpty
                            && store.deletedTags.isEmpty
                    )
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .background(Color(typicaHex: store.activeTheme.tokens.bgElevated))
                Divider()
            }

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
                List {
                    Section(store.trashOnlyFilter ? "Deleted Items" : "Items") {
                        ForEach(store.items) { item in
                            Button {
                                selectItem(item.id)
                            } label: {
                                itemRowLabel(item)
                            }
                            .buttonStyle(.plain)
                            .contextMenu {
                                if item.deletedAt != nil {
                                    Button("Restore") {
                                        _ = dispatcher.restoreTrashedItem(id: item.id)
                                    }
                                    Button("Delete Permanently", role: .destructive) {
                                        _ = dispatcher.deleteItem(id: item.id, permanent: true)
                                    }
                                } else {
                                    Button("Move to Trash", role: .destructive) {
                                        _ = dispatcher.deleteItem(id: item.id, permanent: false)
                                    }
                                }
                            }
                        }
                    }

                    if store.trashOnlyFilter && !store.deletedFolders.isEmpty {
                        Section("Deleted Folders") {
                            ForEach(store.deletedFolders) { folder in
                                HStack {
                                    Label(folder.name, systemImage: "folder")
                                    Spacer()
                                    Button("Purge", role: .destructive) {
                                        try? store.deleteFolder(id: folder.id, permanent: true)
                                    }
                                    .buttonStyle(.bordered)
                                    .font(.caption)
                                }
                            }
                        }
                    }

                    if store.trashOnlyFilter && !store.deletedTags.isEmpty {
                        Section("Deleted Tags") {
                            ForEach(store.deletedTags) { tag in
                                HStack {
                                    Label(tag.name, systemImage: "tag")
                                    Spacer()
                                    Button("Purge", role: .destructive) {
                                        try? store.deleteTag(id: tag.id, permanent: true)
                                    }
                                    .buttonStyle(.bordered)
                                    .font(.caption)
                                }
                            }
                        }
                    }
                }
                .listStyle(.plain)
            }
        }
        .focused($focusedPaneTarget, equals: .list)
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
            openTabsStripView
            if let errorMessage = store.lastError {
                detailErrorBanner(errorMessage)
            }
            if let pending = store.pendingRemoteKeymapOverrides {
                remoteKeymapApprovalBanner(pending)
            }
            detailBodyContent
        }
        .focused($focusedPaneTarget, equals: .editor)
        .toolbar {
            detailToolbar
        }
    }

    @ViewBuilder
    private var openTabsStripView: some View {
        if !layout.openTabItemIds.isEmpty {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) {
                    ForEach(layout.openTabItemIds, id: \.self) { tabId in
                        let isActive = layout.selectedItemId == tabId
                        HStack(spacing: 6) {
                            Button {
                                selectTab(tabId)
                            } label: {
                                Text(tabTitle(for: tabId))
                                    .font(.caption.weight(isActive ? .semibold : .regular))
                                    .lineLimit(1)
                            }
                            .buttonStyle(.plain)

                            Button {
                                _ = dispatcher.closeTab(itemId: tabId)
                            } label: {
                                Image(systemName: "xmark")
                                    .font(.caption2)
                            }
                            .buttonStyle(.plain)
                        }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(
                            Color(
                                typicaHex: isActive
                                    ? store.activeTheme.tokens.bgElevated
                                    : store.activeTheme.tokens.bgSecondary
                            )
                        )
                        .foregroundStyle(
                            Color(
                                typicaHex: isActive
                                    ? store.activeTheme.tokens.fgPrimary
                                    : store.activeTheme.tokens.fgSecondary
                            )
                        )
                        .clipShape(RoundedRectangle(cornerRadius: 6))
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
            }
            .background(Color(typicaHex: store.activeTheme.tokens.bgSecondary))
            Divider()
        }
    }

    func tabTitle(for itemId: String) -> String {
        layout.tabTitle(for: itemId, store: store)
    }

    private func detailErrorBanner(_ errorMessage: String) -> some View {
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

    @ViewBuilder
    private var detailBodyContent: some View {
        switch layout.splitOrientation {
        case .none:
            paneBodyContent(paneIndex: nil)
        case .horizontal:
            HStack(spacing: 0) {
                splitPaneContainer(paneIndex: 0)
                Divider()
                splitPaneContainer(paneIndex: 1)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        case .vertical:
            VStack(spacing: 0) {
                splitPaneContainer(paneIndex: 0)
                Divider()
                splitPaneContainer(paneIndex: 1)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private var activeDetailNavigationTitle: String {
        guard let detail = store.selectedItemDetail else {
            return ""
        }
        if detail.item.decryptionLocked {
            return detail.item.title
        }
        return detail.item.title.isEmpty ? "Untitled" : detail.item.title
    }

    private func resolvePaneDetail(paneIndex: Int?, isActive: Bool) -> WorkspaceItemDetail? {
        if isActive {
            return store.selectedItemDetail
        }
        guard let paneIndex else {
            return store.selectedItemDetail
        }
        let targetId = paneIndex == 0 ? layout.primaryPaneItemId : layout.secondaryPaneItemId
        guard let targetId else {
            return nil
        }
        return resolveSecondaryPaneDetail(itemId: targetId)
    }

    @ViewBuilder
    private func paneBodyContent(paneIndex: Int?) -> some View {
        let isActive = paneIndex == nil || layout.activeSplitPaneIndex == paneIndex
        if let detail = resolvePaneDetail(paneIndex: paneIndex, isActive: isActive) {
            let isLocked = detail.item.decryptionLocked
                || (!isActive && store.isItemVaultIsolated(detail.item) && !store.vaultUnlocked)
            VStack(spacing: 0) {
                if detail.item.deletedAt != nil {
                    trashedItemBanner(detail: detail)
                }
                if isLocked {
                    ContentUnavailableView(
                        "Item Locked",
                        systemImage: "lock.fill",
                        description: Text("Unlock the vault to view and edit this encrypted item.")
                    )
                } else {
                    itemEditorContent(detail: detail, paneIndex: paneIndex, isActive: isActive)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .navigationTitle(isActive ? activeDetailNavigationTitle : "")
        } else {
            ContentUnavailableView(
                "No Item Selected",
                systemImage: "doc.text",
                description: Text(
                    isActive
                        ? "Select an item or press Cmd+K to open the Command Palette."
                        : "Click this pane and select an item to view it here."
                )
            )
        }
    }

    private func splitPaneContainer(paneIndex: Int) -> some View {
        let isActive = layout.activeSplitPaneIndex == paneIndex
        return VStack(spacing: 0) {
            splitPaneHeader(paneIndex: paneIndex, isActive: isActive)
            Divider()
            paneBodyContent(paneIndex: paneIndex)
                .id("split-pane-body-\(paneIndex)")
                .allowsHitTesting(isActive)
                .overlay {
                    if !isActive {
                        Color.clear
                            .contentShape(Rectangle())
                            .onTapGesture {
                                _ = dispatcher.focusSplitPane(index: paneIndex)
                            }
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .overlay(
            RoundedRectangle(cornerRadius: 6)
                .stroke(
                    Color(
                        typicaHex: isActive
                            ? store.activeTheme.tokens.accent
                            : store.activeTheme.tokens.border
                    ),
                    lineWidth: isActive ? 1.5 : 0.5
                )
        )
        .padding(2)
    }

    private func splitPaneHeader(paneIndex: Int, isActive: Bool) -> some View {
        HStack(spacing: 8) {
            Button {
                _ = dispatcher.focusSplitPane(index: paneIndex)
            } label: {
                HStack(spacing: 6) {
                    Circle()
                        .fill(
                            Color(
                                typicaHex: isActive
                                    ? store.activeTheme.tokens.accent
                                    : store.activeTheme.tokens.fgMuted
                            )
                        )
                        .opacity(isActive ? 1.0 : 0.45)
                        .frame(width: 7, height: 7)
                    Text("Pane \(paneIndex + 1): \(splitPaneTitle(paneIndex: paneIndex))")
                        .font(.caption.weight(isActive ? .semibold : .regular))
                        .lineLimit(1)
                    if isActive {
                        Text("Active")
                            .font(.caption2.weight(.semibold))
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(Color(typicaHex: store.activeTheme.tokens.accent).opacity(0.16))
                            .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.accent))
                            .clipShape(Capsule())
                    }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            Spacer()

            if isActive {
                Button {
                    _ = dispatcher.deleteOtherWindows()
                } label: {
                    Image(systemName: "arrow.down.right.and.arrow.up.left")
                        .font(.caption)
                }
                .buttonStyle(.borderless)
                .help("Collapse Other Pane")
            }

            Button {
                _ = dispatcher.closeSplitPane(index: paneIndex)
            } label: {
                Image(systemName: "xmark")
                    .font(.caption)
            }
            .buttonStyle(.borderless)
            .help("Close Pane")
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(
            Color(
                typicaHex: isActive
                    ? store.activeTheme.tokens.bgElevated
                    : store.activeTheme.tokens.bgSecondary
            )
        )
    }

    private func splitPaneTitle(paneIndex: Int) -> String {
        let itemId = paneIndex == 0 ? layout.primaryPaneItemId : layout.secondaryPaneItemId
        guard let itemId else {
            return "Empty"
        }
        if layout.activeSplitPaneIndex == paneIndex {
            if layout.editorDraftLocked || store.selectedItemDetail?.item.decryptionLocked == true {
                return "Locked Item"
            }
            return tabTitle(for: itemId)
        }
        guard let detail = resolveSecondaryPaneDetail(itemId: itemId) else {
            return "Empty"
        }
        if detail.item.decryptionLocked
            || (store.isItemVaultIsolated(detail.item) && !store.vaultUnlocked) {
            return "Locked Item"
        }
        if detail.item.id == layout.selectedItemId && !layout.editorDraftLocked {
            let trimmed = layout.editorTitleDraft.trimmingCharacters(in: .whitespacesAndNewlines)
            return trimmed.isEmpty ? "Untitled" : trimmed
        }
        let trimmed = detail.item.title.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "Untitled" : trimmed
    }

    private func resolveSecondaryPaneDetail(itemId: String) -> WorkspaceItemDetail? {
        if let selected = store.selectedItemDetail, selected.item.id == itemId {
            return selected
        }
        guard let detail = try? store.bridge.getItem(id: itemId) else {
            return nil
        }
        guard detail.item.deletedAt == nil || store.trashOnlyFilter else {
            return nil
        }
        return detail
    }

    private func paneTitleBinding(paneIndex: Int?, detail: WorkspaceItemDetail) -> Binding<String> {
        guard let paneIndex else {
            return $layout.editorTitleDraft
        }
        let fallback = detail.item.title
        return Binding(
            get: {
                if layout.activeSplitPaneIndex == paneIndex {
                    return layout.editorTitleDraft
                }
                let targetId = paneIndex == 0 ? layout.primaryPaneItemId : layout.secondaryPaneItemId
                if let targetId {
                    if targetId == layout.selectedItemId && !layout.editorDraftLocked {
                        return layout.editorTitleDraft
                    }
                    if let resolved = resolveSecondaryPaneDetail(itemId: targetId) {
                        return resolved.item.title
                    }
                }
                return fallback
            },
            set: { updated in
                guard layout.activeSplitPaneIndex == paneIndex else {
                    return
                }
                if layout.editorTitleDraft != updated {
                    layout.editorTitleDraft = updated
                }
            }
        )
    }

    private func paneDisplayContent(paneIndex: Int?, detail: WorkspaceItemDetail) -> String {
        guard let paneIndex else {
            return layout.editorContentDraft
        }
        if layout.activeSplitPaneIndex == paneIndex {
            return layout.editorContentDraft
        }
        if detail.item.id == layout.selectedItemId && !layout.editorDraftLocked {
            return layout.editorContentDraft
        }
        return detail.item.contentInline ?? ""
    }

    private func paneContentBinding(paneIndex: Int?, detail: WorkspaceItemDetail) -> Binding<String> {
        guard let paneIndex else {
            return $layout.editorContentDraft
        }
        let fallback = detail.item.contentInline ?? ""
        return Binding(
            get: {
                if layout.activeSplitPaneIndex == paneIndex {
                    return layout.editorContentDraft
                }
                let targetId = paneIndex == 0 ? layout.primaryPaneItemId : layout.secondaryPaneItemId
                if let targetId {
                    if targetId == layout.selectedItemId && !layout.editorDraftLocked {
                        return layout.editorContentDraft
                    }
                    if let resolved = resolveSecondaryPaneDetail(itemId: targetId) {
                        return resolved.item.contentInline ?? ""
                    }
                }
                return fallback
            },
            set: { updated in
                guard layout.activeSplitPaneIndex == paneIndex else {
                    return
                }
                if layout.editorContentDraft != updated {
                    layout.editorContentDraft = updated
                }
            }
        )
    }

    private func paneSelectionStartBinding(paneIndex: Int?) -> Binding<Int> {
        guard let paneIndex else {
            return $layout.editorSelectionStart
        }
        return Binding(
            get: { layout.splitPaneEditorState(for: paneIndex).selectionStart },
            set: { layout.updateSplitPaneEditorState(paneIndex: paneIndex, selectionStart: $0) }
        )
    }

    private func paneSelectionLengthBinding(paneIndex: Int?) -> Binding<Int> {
        guard let paneIndex else {
            return $layout.editorSelectionLength
        }
        return Binding(
            get: { layout.splitPaneEditorState(for: paneIndex).selectionLength },
            set: { layout.updateSplitPaneEditorState(paneIndex: paneIndex, selectionLength: $0) }
        )
    }

    private func paneScrollOffsetBinding(paneIndex: Int?) -> Binding<Double> {
        guard let paneIndex else {
            return $layout.editorScrollOffset
        }
        return Binding(
            get: { layout.splitPaneEditorState(for: paneIndex).scrollOffset },
            set: { layout.updateSplitPaneEditorState(paneIndex: paneIndex, scrollOffset: $0) }
        )
    }

    private func paneSplitPreviewScrollOffsetBinding(paneIndex: Int?) -> Binding<Double> {
        guard let paneIndex else {
            return $layout.editorSplitPreviewScrollOffset
        }
        return Binding(
            get: { layout.splitPaneEditorState(for: paneIndex).splitPreviewScrollOffset },
            set: { layout.updateSplitPaneEditorState(paneIndex: paneIndex, splitPreviewScrollOffset: $0) }
        )
    }

    private func paneFocusBinding(paneIndex: Int?) -> Binding<Bool> {
        guard let paneIndex else {
            return $layout.isEditorFocused
        }
        return Binding(
            get: { layout.activeSplitPaneIndex == paneIndex && layout.isEditorFocused },
            set: { focused in
                if layout.activeSplitPaneIndex == paneIndex {
                    layout.isEditorFocused = focused
                }
            }
        )
    }

    private func trashedItemBanner(detail: WorkspaceItemDetail) -> some View {
        HStack(spacing: 10) {
            Label("This item is in Trash.", systemImage: "trash")
                .font(.caption.weight(.medium))
            Spacer()
            Button("Restore") {
                _ = dispatcher.restoreTrashedItem(id: detail.item.id)
            }
            .buttonStyle(.bordered)
            .font(.caption)
            Button("Delete Permanently", role: .destructive) {
                _ = dispatcher.deleteItem(id: detail.item.id, permanent: true)
            }
            .buttonStyle(.borderedProminent)
            .font(.caption)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(Color(typicaHex: store.activeTheme.tokens.warning).opacity(0.14))
    }

    private func itemEditorContent(
        detail: WorkspaceItemDetail,
        paneIndex: Int?,
        isActive: Bool
    ) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 12) {
                TextField(
                    isActive ? "Title" : "Untitled",
                    text: paneTitleBinding(paneIndex: paneIndex, detail: detail)
                )
                .font(.title2.weight(.semibold))
                .textFieldStyle(.plain)
                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgPrimary))
                .disabled(!isActive)

                if isActive && detail.item.kind == .markdown {
                    Picker("Editor Mode", selection: $layout.editorPresentationMode) {
                        ForEach(EditorPresentationMode.allCases, id: \.self) { mode in
                            Text(mode.displayTitle).tag(mode)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .frame(maxWidth: 210)
                }
            }

            Divider()

            if isActive && layout.isEditorFindPresented && WorkspaceCommandDispatcher.supportsInEditorFind(detail.item) {
                editorFindAndReplaceBar
            }

            selectedItemBodyPane(detail: detail, paneIndex: paneIndex, isActive: isActive)
        }
        .padding(16)
    }

    @ViewBuilder
    private func selectedItemBodyPane(
        detail: WorkspaceItemDetail,
        paneIndex: Int?,
        isActive: Bool
    ) -> some View {
        Group {
            if detail.item.kind == .markdown {
                markdownDetailEditorView(detail: detail, paneIndex: paneIndex, isActive: isActive)
            } else if detail.item.kind == .plaintext {
                plaintextEditorView(detail: detail, paneIndex: paneIndex, isActive: isActive)
            } else {
                viewerRouterView(detail: detail, paneIndex: paneIndex, isActive: isActive)
            }
        }
        .environment(\.typicaEditorReplaceBridge, isActive ? layout.editorReplaceBridge : nil)
    }

    private func plaintextEditorView(
        detail: WorkspaceItemDetail,
        paneIndex: Int?,
        isActive: Bool
    ) -> some View {
        TypicaTextKit2View(
            itemId: detail.item.id,
            text: paneContentBinding(paneIndex: paneIndex, detail: detail),
            selectionStart: paneSelectionStartBinding(paneIndex: paneIndex),
            selectionLength: paneSelectionLengthBinding(paneIndex: paneIndex),
            scrollOffset: paneScrollOffsetBinding(paneIndex: paneIndex),
            isFocused: paneFocusBinding(paneIndex: paneIndex),
            theme: store.activeTheme,
            keymapMode: isActive ? store.keymapMode : .default,
            keymapOverridesJson: isActive ? store.keymapOverridesJson : nil,
            isLivePreviewEnabled: false,
            isEditable: isActive,
            revealActiveLineSyntax: false,
            isMarkdown: false,
            useReadableMeasure: true,
            useMonospaceFont: false,
            onCommand: { commandId in
                dispatcher.execute(commandId: commandId)
            }
        )
        .background(Color(typicaHex: store.activeTheme.tokens.bgPrimary))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func viewerRouterView(
        detail: WorkspaceItemDetail,
        paneIndex: Int?,
        isActive: Bool
    ) -> some View {
        TypicaViewerRouterView(
            detail: detail,
            contentDraft: paneContentBinding(paneIndex: paneIndex, detail: detail),
            selectionStart: paneSelectionStartBinding(paneIndex: paneIndex),
            selectionLength: paneSelectionLengthBinding(paneIndex: paneIndex),
            scrollOffset: paneScrollOffsetBinding(paneIndex: paneIndex),
            isFocused: paneFocusBinding(paneIndex: paneIndex),
            isFindPresented: isActive ? layout.isEditorFindPresented : false,
            findRevealToken: isActive ? layout.editorFindRevealToken : 0,
            bridge: store.bridge,
            theme: store.activeTheme,
            keymapMode: isActive ? store.keymapMode : .default,
            keymapOverridesJson: isActive ? store.keymapOverridesJson : nil,
            onUpdateTags: isActive ? { updatedTags in
                let isDirty = layout.isEditorDraftDirty
                if let updated = try? store.updateSelectedItem(
                    title: isDirty ? layout.editorTitleDraft : nil,
                    content: isDirty ? layout.editorContentDraft : nil,
                    tagNames: updatedTags,
                    baseRevision: layout.editorDraftBaseRevision ?? detail.item.revision
                ) {
                    layout.applyItemDetail(updated)
                }
            } : nil,
            onOpenLinkedItem: isActive ? { targetItemId in
                selectItem(targetItemId)
            } : nil,
            onCommand: { commandId in
                dispatcher.execute(commandId: commandId)
            }
        )
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    @ToolbarContentBuilder
    private var detailToolbar: some ToolbarContent {
        ToolbarItemGroup(placement: .primaryAction) {
            Button {
                dispatcher.execute(commandId: "nav.back")
            } label: {
                Label("Back", systemImage: "chevron.left")
            }
            .disabled(!layout.canNavigateBack)

            Button {
                dispatcher.execute(commandId: "nav.forward")
            } label: {
                Label("Forward", systemImage: "chevron.right")
            }
            .disabled(!layout.canNavigateForward)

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
                dispatcher.execute(commandId: "item.export")
            } label: {
                Label("Export", systemImage: "square.and.arrow.down")
            }
            .disabled(store.selectedItemDetail == nil || store.pendingRemoteKeymapOverrides != nil)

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

    @ViewBuilder
    private func markdownDetailEditorView(
        detail: WorkspaceItemDetail,
        paneIndex: Int?,
        isActive: Bool
    ) -> some View {
        switch layout.editorPresentationMode {
        case .livePreview:
            markdownEditorPane(
                detail: detail,
                paneIndex: paneIndex,
                isActive: isActive,
                isLivePreviewEnabled: true
            )
        case .source:
            markdownEditorPane(
                detail: detail,
                paneIndex: paneIndex,
                isActive: isActive,
                isLivePreviewEnabled: false
            )
        case .split:
            if layout.mode == .compact {
                VStack(spacing: 0) {
                    markdownEditorPane(
                        detail: detail,
                        paneIndex: paneIndex,
                        isActive: isActive,
                        isLivePreviewEnabled: false
                    )
                    Divider()
                    markdownPreviewPane(detail: detail, paneIndex: paneIndex, isActive: isActive)
                }
            } else {
                HStack(spacing: 0) {
                    markdownEditorPane(
                        detail: detail,
                        paneIndex: paneIndex,
                        isActive: isActive,
                        isLivePreviewEnabled: false
                    )
                    Divider()
                    markdownPreviewPane(detail: detail, paneIndex: paneIndex, isActive: isActive)
                }
            }
        }
    }

    private func markdownEditorPane(
        detail: WorkspaceItemDetail,
        paneIndex: Int?,
        isActive: Bool,
        isLivePreviewEnabled: Bool
    ) -> some View {
        TypicaTextKit2View(
            itemId: detail.item.id,
            text: paneContentBinding(paneIndex: paneIndex, detail: detail),
            selectionStart: paneSelectionStartBinding(paneIndex: paneIndex),
            selectionLength: paneSelectionLengthBinding(paneIndex: paneIndex),
            scrollOffset: paneScrollOffsetBinding(paneIndex: paneIndex),
            isFocused: paneFocusBinding(paneIndex: paneIndex),
            theme: store.activeTheme,
            keymapMode: isActive ? store.keymapMode : .default,
            keymapOverridesJson: isActive ? store.keymapOverridesJson : nil,
            isLivePreviewEnabled: isLivePreviewEnabled,
            isEditable: isActive,
            revealActiveLineSyntax: isActive,
            onCommand: { commandId in
                dispatcher.execute(commandId: commandId)
            }
        )
        .background(Color(typicaHex: store.activeTheme.tokens.bgPrimary))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func markdownPreviewPane(
        detail: WorkspaceItemDetail,
        paneIndex: Int?,
        isActive: Bool
    ) -> some View {
        let previewText = isActive
            ? layout.editorContentDraft
            : paneDisplayContent(paneIndex: paneIndex, detail: detail)
        return TypicaTextKit2View(
            itemId: "\(detail.item.id)-preview",
            text: .constant(previewText),
            scrollOffset: paneSplitPreviewScrollOffsetBinding(paneIndex: paneIndex),
            theme: store.activeTheme,
            keymapMode: .default,
            isLivePreviewEnabled: true,
            isEditable: false,
            revealActiveLineSyntax: false
        )
        .background(Color(typicaHex: store.activeTheme.tokens.bgPrimary))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var editorFindMatchBadgeText: String {
        if layout.editorFindQuery.isEmpty {
            return "0"
        }
        if let active = layout.editorFindActiveMatchIndex {
            return "\(active + 1)/\(layout.editorFindMatchCount)"
        }
        return "0/\(layout.editorFindMatchCount)"
    }

    private var editorFindAndReplaceBar: some View {
        VStack(spacing: 6) {
            HStack(spacing: 8) {
                Image(systemName: "magnifyingglass")
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                TextField(
                    "Find in item...",
                    text: Binding(
                        get: { layout.editorFindQuery },
                        set: { layout.updateEditorFindQuery($0) }
                    )
                )
                .textFieldStyle(.roundedBorder)
                .focused($isEditorFindFieldFocused)
                .onSubmit {
                    _ = Self.dispatchEditorFindSubmit(
                        isBackwardPrompt: layout.isEditorFindPromptBackward,
                        dispatcher: dispatcher
                    )
                }

                Text(editorFindMatchBadgeText)
                    .font(.caption.monospaced())
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))

                Toggle(
                    "Aa",
                    isOn: Binding(
                        get: { layout.isEditorFindCaseSensitive },
                        set: { layout.setEditorFindCaseSensitive($0) }
                    )
                )
                .toggleStyle(.button)
                .font(.caption.monospaced().weight(.semibold))

                Button {
                    dispatcher.execute(commandId: "editor.find_prev")
                } label: {
                    Image(systemName: "chevron.up")
                }
                .buttonStyle(.bordered)
                .disabled(layout.editorFindMatchCount == 0)

                Button {
                    dispatcher.execute(commandId: "editor.find_next")
                } label: {
                    Image(systemName: "chevron.down")
                }
                .buttonStyle(.bordered)
                .disabled(layout.editorFindMatchCount == 0)

                Button {
                    layout.isEditorReplacePresented.toggle()
                } label: {
                    Image(systemName: layout.isEditorReplacePresented ? "arrow.2.squarepath.circle.fill" : "arrow.2.squarepath")
                }
                .buttonStyle(.borderless)

                Button {
                    layout.closeEditorFind()
                } label: {
                    Image(systemName: "xmark")
                }
                .buttonStyle(.borderless)
                .keyboardShortcut(.escape, modifiers: [])
            }

            if layout.isEditorReplacePresented {
                HStack(spacing: 8) {
                    Image(systemName: "arrow.triangle.2.circlepath")
                        .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                    TextField("Replace with...", text: $layout.editorReplaceQuery)
                        .textFieldStyle(.roundedBorder)
                        .onSubmit {
                            _ = layout.replaceCurrentEditorMatch()
                        }

                    Button("Replace") {
                        _ = layout.replaceCurrentEditorMatch()
                    }
                    .buttonStyle(.bordered)
                    .disabled(layout.editorFindMatchCount == 0 || layout.editorDraftLocked)

                    Button("All") {
                        _ = layout.replaceAllEditorMatches()
                    }
                    .buttonStyle(.bordered)
                    .disabled(layout.editorFindMatchCount == 0 || layout.editorDraftLocked)
                }
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .background(Color(typicaHex: store.activeTheme.tokens.bgSecondary))
        .clipShape(RoundedRectangle(cornerRadius: 8))
        .onKeyPress(phases: [.down, .repeat]) { keyPress in
            handleEditorFindBarKeyPress(keyPress)
        }
        .onAppear {
            isEditorFindFieldFocused = true
        }
        .onChange(of: layout.isEditorFindPresented) { _, presented in
            if presented {
                isEditorFindFieldFocused = true
            }
        }
        .onChange(of: layout.editorFindFocusToken) { _, _ in
            if layout.isEditorFindPresented {
                isEditorFindFieldFocused = true
            }
        }
    }

    private func handleEditorFindBarKeyPress(_ keyPress: KeyPress) -> KeyPress.Result {
        let handled = Self.dispatchEditorFindEmacsIsearchKey(
            key: keyPress.key,
            characters: keyPress.characters,
            modifiers: keyPress.modifiers,
            keymapMode: store.keymapMode,
            isAppLocked: store.isAppLocked,
            hasPresentedModal: hasPresentedWorkspaceModal,
            isFindPresented: layout.isEditorFindPresented,
            isFindBarFocused: true,
            dispatcher: dispatcher
        )
        return handled ? .handled : .ignored
    }

    private var inspectorView: some View {
        List {
            if let detail = store.selectedItemDetail {
                inspectorMetadataSection(detail: detail)
                inspectorTagsSection(detail: detail)
                inspectorBacklinksSection(detail: detail)
                inspectorRevisionsSection(detail: detail)
                inspectorAiIndexSection(detail: detail)
                inspectorShareSection(detail: detail)
            } else {
                Text("Select an item to inspect.")
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
            }

            if let selectedFolderId = store.selectedFolderId,
               let activeFolder = store.folders.first(where: { $0.id == selectedFolderId }) {
                inspectorSelectedFolderSection(activeFolder: activeFolder)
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
        .focused($focusedPaneTarget, equals: .inspector)
        .navigationTitle("Inspector")
    }

    private func inspectorMetadataSection(detail: WorkspaceItemDetail) -> some View {
        Section("Metadata") {
            LabeledContent("Kind", value: detail.item.kind.displayTitle)
            LabeledContent("Revision", value: "\(detail.item.revision)")
            LabeledContent("Mode", value: detail.item.encryptionMode.rawValue)
            Menu("Folder: \(folderDisplayName(for: detail.item.folderId))") {
                Button("Root (No Folder)") {
                    moveSelectedItem(toFolderId: nil, detail: detail)
                }
                ForEach(store.folders) { folder in
                    Button(folder.name) {
                        moveSelectedItem(toFolderId: folder.id, detail: detail)
                    }
                }
            }
            .disabled(store.isAppLocked || detail.item.decryptionLocked)
        }
    }

    private func inspectorTagsSection(detail: WorkspaceItemDetail) -> some View {
        let unassignedTags = store.tags.filter { workspaceTag in
            !detail.tags.contains(where: { $0.name.caseInsensitiveCompare(workspaceTag.name) == .orderedSame })
        }
        return Section("Tags") {
            if detail.tags.isEmpty {
                Text("No tags")
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
            } else {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(detail.tags) { tag in
                            HStack(spacing: 4) {
                                Text("#\(tag.name)")
                                    .font(.caption)
                                Button {
                                    removeTagFromSelectedItem(tag.name, detail: detail)
                                } label: {
                                    Image(systemName: "xmark.circle.fill")
                                        .font(.caption2)
                                }
                                .buttonStyle(.plain)
                                .disabled(store.isAppLocked || detail.item.decryptionLocked)
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 4)
                            .background(Color(typicaHex: store.activeTheme.tokens.bgElevated))
                            .clipShape(Capsule())
                        }
                    }
                }
            }
            HStack(spacing: 6) {
                TextField("Add tag...", text: $newItemTagName)
                    .textFieldStyle(.roundedBorder)
                    .font(.caption)
                    .onSubmit {
                        addTagToSelectedItem(newItemTagName, detail: detail)
                    }
                Button("Add") {
                    addTagToSelectedItem(newItemTagName, detail: detail)
                }
                .buttonStyle(.bordered)
                .font(.caption)
                .disabled(
                    store.isAppLocked
                        || detail.item.decryptionLocked
                        || newItemTagName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                )
            }
            if !unassignedTags.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(unassignedTags) { tag in
                            Button("+ \(tag.name)") {
                                addTagToSelectedItem(tag.name, detail: detail)
                            }
                            .buttonStyle(.bordered)
                            .font(.caption2)
                            .disabled(store.isAppLocked || detail.item.decryptionLocked)
                        }
                    }
                }
            }
        }
    }

    private func inspectorBacklinksSection(detail: WorkspaceItemDetail) -> some View {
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
    }

    private func inspectorRevisionsSection(detail: WorkspaceItemDetail) -> some View {
        let isVaultLockedForItem = detail.item.decryptionLocked
            || (store.isItemVaultIsolated(detail.item) && !store.vaultUnlocked)
        return Section("Revisions") {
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
                inspectorRevisionsListContent(detail: detail, isVaultLockedForItem: isVaultLockedForItem)
            }
        }
        .task(id: "\(detail.item.id)-\(detail.item.revision)-\(layout.isInspectorPresented)-\(store.vaultUnlocked)") {
            if layout.isInspectorPresented && !store.isAppLocked {
                await store.refreshSelectedItemRevisions(for: detail.item.id)
            }
        }
    }

    @ViewBuilder
    private func inspectorRevisionsListContent(detail: WorkspaceItemDetail, isVaultLockedForItem: Bool) -> some View {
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
                inspectorRevisionRow(rev: rev, detail: detail, isVaultLockedForItem: isVaultLockedForItem)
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

    private func inspectorRevisionRow(
        rev: WorkspaceItemRevision,
        detail: WorkspaceItemDetail,
        isVaultLockedForItem: Bool
    ) -> some View {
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

    private func inspectorAiIndexSection(detail: WorkspaceItemDetail) -> some View {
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
    }

    private func inspectorShareSection(detail: WorkspaceItemDetail) -> some View {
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
    }

    private func inspectorSelectedFolderSection(activeFolder: WorkspaceFolder) -> some View {
        Section("Selected Folder") {
            LabeledContent("Name", value: activeFolder.name)
            LabeledContent("AI Policy", value: activeFolder.aiIndexPolicy.displayTitle)
            HStack(spacing: 8) {
                Button("Edit Folder...") {
                    beginEditingFolder(activeFolder)
                }
                .buttonStyle(.bordered)
                .font(.caption)
                Button("Trash Folder", role: .destructive) {
                    try? store.deleteFolder(id: activeFolder.id, permanent: false)
                }
                .buttonStyle(.bordered)
                .font(.caption)
            }
        }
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

    private func selectTab(_ itemId: String) {
        _ = dispatcher.selectTab(itemId)
    }

    private func beginEditingFolder(_ folder: WorkspaceFolder) {
        folderEditName = folder.name
        folderEditParentId = folder.parentId
        folderEditAiPolicy = folder.aiIndexPolicy
        folderEditIcon = folder.icon ?? ""
        editingFolder = folder
    }

    private func folderEditorSheet(_ folder: WorkspaceFolder) -> some View {
        NavigationStack {
            Form {
                Section("Identity") {
                    TextField("Folder name", text: $folderEditName)
                    TextField("Icon (optional)", text: $folderEditIcon)
                }
                Section("Parent Folder") {
                    Picker("Parent", selection: $folderEditParentId) {
                        Text("Root (Top Level)").tag(String?.none)
                        ForEach(store.validParentFolders(forFolderId: folder.id)) { candidate in
                            Text(candidate.name).tag(Optional(candidate.id))
                        }
                    }
                }
                Section("AI Index Policy") {
                    Picker("AI Policy", selection: $folderEditAiPolicy) {
                        ForEach(FolderAiPolicy.allCases, id: \.self) { policy in
                            Text(policy.displayTitle).tag(policy)
                        }
                    }
                }
                Section("Danger Zone") {
                    Button("Move Folder to Trash", role: .destructive) {
                        try? store.deleteFolder(id: folder.id, permanent: false)
                        editingFolder = nil
                    }
                    Button("Delete Folder Permanently", role: .destructive) {
                        try? store.deleteFolder(id: folder.id, permanent: true)
                        editingFolder = nil
                    }
                }
            }
            .navigationTitle("Folder Settings")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") {
                        editingFolder = nil
                    }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        let trimmedName = folderEditName.trimmingCharacters(in: .whitespacesAndNewlines)
                        let trimmedIcon = folderEditIcon.trimmingCharacters(in: .whitespacesAndNewlines)
                        let patch = WorkspaceFolderPatch(
                            name: trimmedName.isEmpty ? nil : trimmedName,
                            parentId: folderEditParentId,
                            clearParent: folderEditParentId == nil,
                            icon: trimmedIcon.isEmpty ? nil : trimmedIcon,
                            clearIcon: trimmedIcon.isEmpty,
                            aiIndexPolicy: folderEditAiPolicy
                        )
                        _ = try? store.updateFolder(id: folder.id, patch: patch)
                        editingFolder = nil
                    }
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 420, idealWidth: 460, minHeight: 360, idealHeight: 420)
        #endif
    }

    private func orderedSidebarFolders() -> [(folder: WorkspaceFolder, depth: Int)] {
        var result: [(folder: WorkspaceFolder, depth: Int)] = []
        var visited: Set<String> = []
        let folderIds = Set(store.folders.map(\.id))

        func appendChildren(of parentId: String?, depth: Int) {
            let children = store.folders
                .filter { $0.parentId == parentId }
                .sorted { lhs, rhs in
                    if lhs.sortOrder != rhs.sortOrder {
                        return lhs.sortOrder < rhs.sortOrder
                    }
                    return lhs.name.localizedCaseInsensitiveCompare(rhs.name) == .orderedAscending
                }
            for child in children where visited.insert(child.id).inserted {
                result.append((child, depth))
                appendChildren(of: child.id, depth: depth + 1)
            }
        }

        appendChildren(of: nil, depth: 0)
        for orphan in store.folders where !visited.contains(orphan.id) {
            if let pid = orphan.parentId, !folderIds.contains(pid), visited.insert(orphan.id).inserted {
                result.append((orphan, 0))
                appendChildren(of: orphan.id, depth: 1)
            }
        }
        return result
    }

    private func folderDisplayName(for folderId: String?) -> String {
        guard let folderId, let folder = store.folders.first(where: { $0.id == folderId }) else {
            return "Root"
        }
        return folder.name
    }

    @discardableResult
    public static func addTagToSelectedItem(
        _ rawTag: String,
        detail: WorkspaceItemDetail,
        store: TypicaWorkspaceStore,
        layout: WorkspaceLayoutState
    ) -> Bool {
        let trimmed = rawTag.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return false
        }
        let isDirty = layout.isEditorDraftDirty
        guard let updated = try? store.addTagToSelectedItem(
            trimmed,
            titleDraft: isDirty ? layout.editorTitleDraft : nil,
            contentDraft: isDirty ? layout.editorContentDraft : nil,
            baseRevision: layout.editorDraftBaseRevision ?? detail.item.revision
        ) else {
            return false
        }
        layout.applyItemDetail(updated)
        return true
    }

    private func addTagToSelectedItem(_ rawTag: String, detail: WorkspaceItemDetail) {
        if Self.addTagToSelectedItem(rawTag, detail: detail, store: store, layout: layout) {
            newItemTagName = ""
        }
    }

    private func removeTagFromSelectedItem(_ tagName: String, detail: WorkspaceItemDetail) {
        let isDirty = layout.isEditorDraftDirty
        if let updated = try? store.removeTagFromSelectedItem(
            tagName,
            titleDraft: isDirty ? layout.editorTitleDraft : nil,
            contentDraft: isDirty ? layout.editorContentDraft : nil,
            baseRevision: layout.editorDraftBaseRevision ?? detail.item.revision
        ) {
            layout.applyItemDetail(updated)
        }
    }

    private func moveSelectedItem(toFolderId folderId: String?, detail: WorkspaceItemDetail) {
        let isDirty = layout.isEditorDraftDirty
        if let updated = try? store.moveSelectedItem(
            toFolderId: folderId,
            titleDraft: isDirty ? layout.editorTitleDraft : nil,
            contentDraft: isDirty ? layout.editorContentDraft : nil,
            baseRevision: layout.editorDraftBaseRevision ?? detail.item.revision
        ) {
            layout.applyItemDetail(updated)
        }
    }

    private func remoteKeymapApprovalBanner(_ pending: PendingRemoteKeymapOverrides) -> some View {
        HStack(spacing: 10) {
            Image(systemName: "exclamationmark.shield.fill")
                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.warning))
            VStack(alignment: .leading, spacing: 2) {
                Text("Remote keymap overrides require approval (rev \(pending.revision))")
                    .font(.caption.weight(.semibold))
                if !pending.sensitiveCommands.isEmpty {
                    Text("Sensitive commands: \(pending.sensitiveCommands.joined(separator: ", "))")
                        .font(.caption2.monospaced())
                        .lineLimit(2)
                }
            }
            Spacer()
            Button("Reject", role: .destructive) {
                _ = store.rejectPendingRemoteKeymapOverrides()
            }
            .buttonStyle(.bordered)
            .font(.caption)
            .disabled(store.isAppLocked)

            Button("Approve") {
                do {
                    _ = try store.approvePendingRemoteKeymapOverrides()
                } catch {
                    store.lastError = error.localizedDescription
                }
            }
            .buttonStyle(.borderedProminent)
            .font(.caption)
            .disabled(store.isAppLocked)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(Color(typicaHex: store.activeTheme.tokens.warning).opacity(0.14))
    }
}

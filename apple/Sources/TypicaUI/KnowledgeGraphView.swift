import Foundation
import SwiftUI
import TypicaCore

public enum KnowledgeGraphSource: String, CaseIterable, Identifiable, Hashable, Sendable {
    case local
    case remote

    public var id: String { rawValue }

    public var displayTitle: String {
        switch self {
        case .local: return "Local SQLite"
        case .remote: return "Remote"
        }
    }
}

public struct KnowledgeGraphView: View {
    @Bindable var store: TypicaWorkspaceStore
    let onSelectItem: (String) -> Void
    @Environment(\.dismiss) private var dismiss

    @State private var source: KnowledgeGraphSource = .local
    @State private var selectedFolderFilter: String?
    @State private var includeVault: Bool = false
    @State private var focusedNodeId: String?
    @State private var nodeFilterQuery: String = ""
    @State private var resolveTask: Task<Void, Never>?

    public init(
        store: TypicaWorkspaceStore,
        onSelectItem: @escaping (String) -> Void
    ) {
        self.store = store
        self.onSelectItem = onSelectItem
        self._selectedFolderFilter = State(initialValue: nil)
        self._focusedNodeId = State(initialValue: store.selectedItemId)
    }

    private var availableFolders: [WorkspaceFolder] {
        if source == .remote || !store.vaultUnlocked {
            return store.folders.filter { !store.isFolderVaultIsolated($0.id) }
        }
        return store.folders
    }

    private var filteredNodes: [WorkspaceGraphNode] {
        let trimmed = nodeFilterQuery.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !trimmed.isEmpty else {
            return store.graphSnapshot.nodes
        }
        return store.graphSnapshot.nodes.filter {
            $0.title.lowercased().contains(trimmed) || $0.id.lowercased().contains(trimmed)
        }
    }

    private var activeFocusedNode: WorkspaceGraphNode? {
        if let focusedNodeId,
           let match = store.graphSnapshot.nodes.first(where: { $0.id == focusedNodeId }) {
            return match
        }
        if let selectedId = store.selectedItemId,
           let match = store.graphSnapshot.nodes.first(where: { $0.id == selectedId }) {
            return match
        }
        return store.graphSnapshot.nodes.first
    }

    private var reloadTriggerKey: String {
        "\(source.rawValue)-\(selectedFolderFilter ?? "all")-\(includeVault)-\(store.vaultUnlocked)"
    }

    public var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                controlsBar
                Divider()

                if let notice = store.graphNotice {
                    bannerView(
                        text: notice,
                        systemImage: "info.circle.fill",
                        tint: Color(typicaHex: store.activeTheme.tokens.warning)
                    )
                }

                if let errorText = store.graphError {
                    bannerView(
                        text: errorText,
                        systemImage: "exclamationmark.triangle.fill",
                        tint: Color(typicaHex: store.activeTheme.tokens.error)
                    )
                }

                if store.isLoadingGraph && store.graphSnapshot.nodes.isEmpty {
                    ProgressView("Loading knowledge graph...")
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else if store.graphSnapshot.nodes.isEmpty {
                    ContentUnavailableView(
                        "No Graph Nodes",
                        systemImage: "point.3.connected.trianglepath.dotted",
                        description: Text("Create wiki links like [[note-title]] or embeds ![[item-id]] to build your knowledge graph.")
                    )
                } else {
                    graphWorkspaceBody
                }
            }
            .background(Color(typicaHex: store.activeTheme.tokens.bgPrimary))
            .navigationTitle("Knowledge Graph")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Done") {
                        dismiss()
                    }
                }
                ToolbarItem(placement: .primaryAction) {
                    Button {
                        Task {
                            await reloadGraph()
                        }
                    } label: {
                        Label("Refresh", systemImage: "arrow.clockwise")
                    }
                    .disabled(store.isLoadingGraph)
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 680, idealWidth: 860, minHeight: 520, idealHeight: 660)
        #endif
        .task(id: reloadTriggerKey) {
            if source == .remote || !store.vaultUnlocked {
                if includeVault {
                    includeVault = false
                }
                if let folderId = selectedFolderFilter, store.isFolderVaultIsolated(folderId) {
                    selectedFolderFilter = nil
                }
            }
            await reloadGraph()
        }
        .onDisappear {
            resolveTask?.cancel()
            resolveTask = nil
            store.clearGraphError()
            store.cancelGraphLoad()
        }
    }

    private var controlsBar: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 12) {
                Picker("Source", selection: $source) {
                    ForEach(KnowledgeGraphSource.allCases) { option in
                        Text(option.displayTitle).tag(option)
                    }
                }
                .pickerStyle(.segmented)
                .frame(maxWidth: 240)

                Picker("Folder", selection: $selectedFolderFilter) {
                    Text("All Folders").tag(Optional<String>.none)
                    ForEach(availableFolders) { folder in
                        Text(folder.name).tag(Optional<String>.some(folder.id))
                    }
                }
                .frame(maxWidth: 220)

                if source == .local && store.vaultUnlocked {
                    Toggle("Include Vault", isOn: $includeVault)
                        .toggleStyle(.switch)
                }

                Spacer()

                Text("\(store.graphSnapshot.nodes.count) nodes • \(store.graphSnapshot.edges.count) links")
                    .font(.caption)
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
            }

            HStack(spacing: 8) {
                Image(systemName: "magnifyingglass")
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                TextField("Filter graph nodes...", text: $nodeFilterQuery)
                    .textFieldStyle(.plain)
                if !nodeFilterQuery.isEmpty {
                    Button {
                        nodeFilterQuery = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(Color(typicaHex: store.activeTheme.tokens.bgPrimary))
            .clipShape(RoundedRectangle(cornerRadius: 8))
        }
        .padding(12)
        .background(Color(typicaHex: store.activeTheme.tokens.bgSecondary))
    }

    private var graphWorkspaceBody: some View {
        VStack(spacing: 0) {
            graphCanvasSection
                .frame(height: 260)
                .background(Color(typicaHex: store.activeTheme.tokens.bgSecondary).opacity(0.45))

            Divider()

            HStack(spacing: 0) {
                nodeListSection
                    .frame(maxWidth: .infinity, maxHeight: .infinity)

                Divider()

                focusedNodeInspectorSection
                    .frame(width: 280)
                    .frame(maxHeight: .infinity)
            }
        }
    }

    private var graphCanvasSection: some View {
        GeometryReader { geo in
            let nodes = Array(store.graphSnapshot.nodes.prefix(24))
            let positions = computeNodePositions(
                nodes: nodes,
                centerId: activeFocusedNode?.id,
                size: geo.size
            )

            ZStack {
                Canvas { context, _ in
                    let accent = Color(typicaHex: store.activeTheme.tokens.accent)
                    let muted = Color(typicaHex: store.activeTheme.tokens.borderFocus)

                    for edge in store.graphSnapshot.edges {
                        guard let start = positions[edge.source],
                              let end = positions[edge.target] else {
                            continue
                        }
                        var path = Path()
                        path.move(to: start)
                        path.addLine(to: end)
                        let isHighlighted = edge.source == activeFocusedNode?.id || edge.target == activeFocusedNode?.id
                        let style = StrokeStyle(
                            lineWidth: isHighlighted ? 2.0 : 1.0,
                            dash: edge.linkType == .embed ? [5, 3] : []
                        )
                        context.stroke(
                            path,
                            with: .color(isHighlighted ? accent : muted.opacity(0.45)),
                            style: style
                        )
                    }
                }

                ForEach(nodes) { node in
                    if let point = positions[node.id] {
                        let isFocused = node.id == activeFocusedNode?.id
                        Button {
                            focusedNodeId = node.id
                        } label: {
                            HStack(spacing: 4) {
                                Image(systemName: node.kind.systemImageName)
                                    .font(.caption2)
                                Text(node.title.isEmpty ? "Untitled" : node.title)
                                    .font(.caption.weight(isFocused ? .semibold : .regular))
                                    .lineLimit(1)
                                if node.fromVault {
                                    Image(systemName: "lock.fill")
                                        .font(.caption2)
                                }
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 5)
                            .background(
                                isFocused
                                    ? Color(typicaHex: store.activeTheme.tokens.accent)
                                    : Color(typicaHex: store.activeTheme.tokens.bgElevated)
                            )
                            .foregroundStyle(
                                isFocused
                                    ? Color(typicaHex: store.activeTheme.tokens.accentFg)
                                    : Color(typicaHex: store.activeTheme.tokens.fgPrimary)
                            )
                            .overlay(
                                RoundedRectangle(cornerRadius: 8)
                                    .stroke(Color(typicaHex: store.activeTheme.tokens.border), lineWidth: 1)
                            )
                            .clipShape(RoundedRectangle(cornerRadius: 8))
                        }
                        .buttonStyle(.plain)
                        .position(point)
                    }
                }
            }
        }
    }

    private var nodeListSection: some View {
        List(filteredNodes) { node in
            let outgoingCount = store.graphSnapshot.edges.filter { $0.source == node.id }.count
            let incomingCount = store.graphSnapshot.edges.filter { $0.target == node.id }.count
            HStack(spacing: 8) {
                Button {
                    focusedNodeId = node.id
                } label: {
                    HStack(spacing: 8) {
                        Image(systemName: node.kind.systemImageName)
                            .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.accent))
                        VStack(alignment: .leading, spacing: 2) {
                            HStack(spacing: 4) {
                                Text(node.title.isEmpty ? "Untitled" : node.title)
                                    .font(.body.weight(node.id == activeFocusedNode?.id ? .semibold : .regular))
                                if node.fromVault {
                                    Image(systemName: "lock.fill")
                                        .font(.caption2)
                                        .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.warning))
                                }
                            }
                            Text("\(incomingCount) in • \(outgoingCount) out")
                                .font(.caption2)
                                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                        }
                        Spacer()
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)

                Button {
                    openNode(node.id)
                } label: {
                    if store.resolvingGraphItemId == node.id {
                        ProgressView()
                            .controlSize(.small)
                    } else {
                        Text("Open")
                    }
                }
                .buttonStyle(.bordered)
                .font(.caption)
                .disabled(store.resolvingGraphItemId != nil)
            }
        }
        .listStyle(.plain)
    }

    private var focusedNodeInspectorSection: some View {
        List {
            if let focused = activeFocusedNode {
                Section("Selected Node") {
                    VStack(alignment: .leading, spacing: 6) {
                        Text(focused.title.isEmpty ? "Untitled" : focused.title)
                            .font(.headline)
                        Text(focused.kind.displayTitle)
                            .font(.caption)
                            .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                        Button {
                            openNode(focused.id)
                        } label: {
                            if store.resolvingGraphItemId == focused.id {
                                HStack(spacing: 6) {
                                    ProgressView()
                                        .controlSize(.small)
                                    Text("Pulling...")
                                }
                            } else {
                                Label("Open in Workspace", systemImage: "arrow.up.right.square")
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .disabled(store.resolvingGraphItemId != nil)
                    }
                    .padding(.vertical, 4)
                }

                let outgoing = store.graphSnapshot.edges.filter { $0.source == focused.id }
                Section("Outgoing Links (\(outgoing.count))") {
                    if outgoing.isEmpty {
                        Text("None")
                            .font(.caption)
                            .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                    } else {
                        ForEach(outgoing) { edge in
                            if let target = store.graphSnapshot.nodes.first(where: { $0.id == edge.target }) {
                                edgeRow(node: target, linkType: edge.linkType, snippet: edge.contextSnippet)
                            }
                        }
                    }
                }

                let incoming = store.graphSnapshot.edges.filter { $0.target == focused.id }
                Section("Backlinks (\(incoming.count))") {
                    if incoming.isEmpty {
                        Text("None")
                            .font(.caption)
                            .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
                    } else {
                        ForEach(incoming) { edge in
                            if let sourceNode = store.graphSnapshot.nodes.first(where: { $0.id == edge.source }) {
                                edgeRow(node: sourceNode, linkType: edge.linkType, snippet: edge.contextSnippet)
                            }
                        }
                    }
                }
            } else {
                Text("Select a node to inspect links.")
                    .font(.caption)
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
            }
        }
    }

    private func edgeRow(node: WorkspaceGraphNode, linkType: LinkType, snippet: String?) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack {
                Button(node.title.isEmpty ? "Untitled" : node.title) {
                    focusedNodeId = node.id
                }
                .buttonStyle(.plain)
                .font(.subheadline)
                Spacer()
                Text(linkType == .embed ? "Embed" : "Ref")
                    .font(.caption2)
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
            }
            if let snippet, !snippet.isEmpty {
                Text(snippet)
                    .font(.caption2)
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgSecondary))
                    .lineLimit(2)
            }
        }
    }

    private func bannerView(text: String, systemImage: String, tint: Color) -> some View {
        HStack(spacing: 8) {
            Image(systemName: systemImage)
            Text(text)
                .font(.caption)
            Spacer()
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(tint.opacity(0.12))
        .foregroundStyle(tint)
    }

    private func computeNodePositions(
        nodes: [WorkspaceGraphNode],
        centerId: String?,
        size: CGSize
    ) -> [String: CGPoint] {
        guard !nodes.isEmpty, size.width > 40, size.height > 40 else {
            return [:]
        }
        let center = CGPoint(x: size.width / 2, y: size.height / 2)
        var positions: [String: CGPoint] = [:]
        let ringNodes: [WorkspaceGraphNode]
        if let centerId, nodes.contains(where: { $0.id == centerId }) {
            positions[centerId] = center
            ringNodes = nodes.filter { $0.id != centerId }
        } else {
            ringNodes = nodes
        }
        let count = ringNodes.count
        guard count > 0 else {
            return positions
        }
        let radiusX = max(40, (size.width / 2) - 90)
        let radiusY = max(35, (size.height / 2) - 36)
        for (index, node) in ringNodes.enumerated() {
            let angle = (Double(index) / Double(count)) * (2.0 * Double.pi) - (Double.pi / 2.0)
            let x = center.x + CGFloat(cos(angle)) * radiusX
            let y = center.y + CGFloat(sin(angle)) * radiusY
            positions[node.id] = CGPoint(x: x, y: y)
        }
        return positions
    }

    @discardableResult
    func resolveAndOpenNode(_ itemId: String) async -> Bool {
        let resolved = await store.resolveGraphItemForNavigation(itemId)
        guard resolved, !Task.isCancelled else {
            return false
        }
        onSelectItem(itemId)
        dismiss()
        return true
    }

    private func openNode(_ itemId: String) {
        guard store.resolvingGraphItemId == nil else {
            return
        }
        if (try? store.bridge.getItem(id: itemId)) != nil {
            store.clearGraphError()
            onSelectItem(itemId)
            dismiss()
            return
        }
        resolveTask?.cancel()
        resolveTask = Task { @MainActor in
            _ = await resolveAndOpenNode(itemId)
            resolveTask = nil
        }
    }

    private func reloadGraph() async {
        await store.loadGraph(
            folderId: selectedFolderFilter,
            includeVault: source == .local && includeVault && store.vaultUnlocked,
            preferRemote: source == .remote
        )
    }
}

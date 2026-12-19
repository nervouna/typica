import SwiftUI
import TypicaCore
import TypicaEditor

public struct JsonViewerView: View {
    let itemId: String?
    @Binding var sourceText: String
    @Binding var selectionStart: Int
    @Binding var selectionLength: Int
    @Binding var scrollOffset: Double
    @Binding var isFocused: Bool
    let isFindPresented: Bool
    let findRevealToken: Int
    let theme: WorkspaceTheme
    let keymapMode: KeymapMode
    let keymapOverridesJson: String?
    let onCommand: (String) -> Void
    @State private var viewModel = JsonViewerViewModel()

    public init(
        itemId: String? = nil,
        sourceText: Binding<String>,
        selectionStart: Binding<Int> = .constant(0),
        selectionLength: Binding<Int> = .constant(0),
        scrollOffset: Binding<Double> = .constant(0),
        isFocused: Binding<Bool> = .constant(false),
        isFindPresented: Bool = false,
        findRevealToken: Int = 0,
        theme: WorkspaceTheme,
        keymapMode: KeymapMode = .default,
        keymapOverridesJson: String? = nil,
        onCommand: @escaping (String) -> Void = { _ in }
    ) {
        self.itemId = itemId
        self._sourceText = sourceText
        self._selectionStart = selectionStart
        self._selectionLength = selectionLength
        self._scrollOffset = scrollOffset
        self._isFocused = isFocused
        self.isFindPresented = isFindPresented
        self.findRevealToken = findRevealToken
        self.theme = theme
        self.keymapMode = keymapMode
        self.keymapOverridesJson = keymapOverridesJson
        self.onCommand = onCommand
    }

    public var body: some View {
        VStack(spacing: 0) {
            toolbarBar
            Divider()
            jsonPathBar
            Divider()
            contentBody
        }
        .background(Color(viewerHex: theme.tokens.bgPrimary))
        .onAppear {
            viewModel.load(text: sourceText)
            if isFindPresented {
                revealSourceForFind()
            }
        }
        .onChange(of: sourceText) { _, newValue in
            viewModel.load(text: newValue)
        }
        .onChange(of: findRevealToken) { _, newValue in
            if newValue > 0 {
                revealSourceForFind()
            }
        }
    }

    private func revealSourceForFind() {
        if viewModel.mode == .tree {
            viewModel.mode = .split
        }
    }

    private var toolbarBar: some View {
        HStack(spacing: 10) {
            Picker("Mode", selection: $viewModel.mode) {
                ForEach(StructuredViewerMode.allCases, id: \.self) { mode in
                    Text(mode.displayTitle).tag(mode)
                }
            }
            .pickerStyle(.segmented)
            .frame(maxWidth: 240)

            Button("Format") {
                if let formatted = viewModel.formatSource(sourceText, pretty: true) {
                    sourceText = formatted
                }
            }
            .buttonStyle(.bordered)

            Button("Minify") {
                if let compact = viewModel.formatSource(sourceText, pretty: false) {
                    sourceText = compact
                }
            }
            .buttonStyle(.bordered)

            if viewModel.mode != .source {
                Button("Expand All") {
                    viewModel.expandAll()
                }
                .buttonStyle(.borderless)
                Button("Collapse") {
                    viewModel.collapseAll()
                }
                .buttonStyle(.borderless)
            }

            Spacer()

            HStack(spacing: 4) {
                Image(systemName: viewModel.isValid ? "checkmark.circle.fill" : "exclamationmark.triangle.fill")
                Text(viewModel.isValid ? "Valid JSON" : "Invalid JSON")
                    .font(.caption.weight(.medium))
            }
            .foregroundStyle(
                Color(viewerHex: viewModel.isValid ? theme.tokens.success : theme.tokens.error)
            )
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(Color(viewerHex: theme.tokens.bgSecondary))
    }

    private var jsonPathBar: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Text("JSONPath")
                    .font(.caption.monospaced().weight(.semibold))
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
                TextField("$.items[0]", text: $viewModel.jsonPathQuery)
                    .textFieldStyle(.roundedBorder)
                    .font(.body.monospaced())
                    .onSubmit {
                        viewModel.evaluateQuery(on: sourceText)
                    }
                Button("Query") {
                    viewModel.evaluateQuery(on: sourceText)
                }
                .buttonStyle(.bordered)
            }

            if let validationError = viewModel.validationError {
                Text(validationError)
                    .font(.caption.monospaced())
                    .foregroundStyle(Color(viewerHex: theme.tokens.error))
            } else if let queryError = viewModel.jsonPathError {
                Text(queryError)
                    .font(.caption.monospaced())
                    .foregroundStyle(Color(viewerHex: theme.tokens.error))
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(Color(viewerHex: theme.tokens.bgElevated))
    }

    @ViewBuilder
    private var contentBody: some View {
        switch viewModel.mode {
        case .tree:
            treePane
        case .source:
            sourcePane
        case .split:
            HSplitOrStack {
                sourcePane
                Divider()
                treePane
            }
        }
    }

    private var sourcePane: some View {
        TypicaTextKit2View(
            itemId: itemId,
            text: $sourceText,
            selectionStart: $selectionStart,
            selectionLength: $selectionLength,
            scrollOffset: $scrollOffset,
            isFocused: $isFocused,
            theme: theme,
            keymapMode: keymapMode,
            keymapOverridesJson: keymapOverridesJson,
            isLivePreviewEnabled: false,
            isEditable: true,
            revealActiveLineSyntax: false,
            isMarkdown: false,
            useReadableMeasure: false,
            useMonospaceFont: true,
            onCommand: onCommand
        )
        .background(Color(viewerHex: theme.tokens.bgPrimary))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var treePane: some View {
        VStack(spacing: 0) {
            if viewModel.treeNodes.isEmpty {
                ContentUnavailableView(
                    viewModel.isValid ? "Empty JSON" : "Invalid JSON",
                    systemImage: "curlybraces",
                    description: Text(viewModel.validationError ?? "Enter JSON in Source mode to inspect the tree.")
                )
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 4) {
                        ForEach(viewModel.treeNodes) { node in
                            JsonNodeRowView(
                                node: node,
                                depth: 0,
                                theme: theme,
                                expandedNodeIds: $viewModel.expandedNodeIds
                            )
                        }
                    }
                    .padding(12)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }

            if !viewModel.jsonPathResult.isEmpty && viewModel.jsonPathQuery.trimmingCharacters(in: .whitespacesAndNewlines) != "$" {
                Divider()
                VStack(alignment: .leading, spacing: 4) {
                    Text("Query Matches")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
                    ScrollView {
                        Text(viewModel.jsonPathResult)
                            .font(.caption.monospaced())
                            .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .textSelection(.enabled)
                    }
                    .frame(maxHeight: 140)
                }
                .padding(10)
                .background(Color(viewerHex: theme.tokens.bgSecondary))
            }
        }
    }
}

private struct JsonNodeRowView: View {
    let node: JsonTreeNode
    let depth: Int
    let theme: WorkspaceTheme
    @Binding var expandedNodeIds: Set<String>

    private var isExpanded: Bool {
        expandedNodeIds.contains(node.id)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 6) {
                if node.children != nil {
                    Button {
                        if isExpanded {
                            expandedNodeIds.remove(node.id)
                        } else {
                            expandedNodeIds.insert(node.id)
                        }
                    } label: {
                        Image(systemName: isExpanded ? "chevron.down" : "chevron.right")
                            .font(.caption2.weight(.semibold))
                            .frame(width: 14)
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
                } else {
                    Spacer().frame(width: 14)
                }

                Text(node.key)
                    .font(.body.monospaced().weight(.medium))
                    .foregroundStyle(Color(viewerHex: theme.syntax.attribute))

                Text(":")
                    .font(.body.monospaced())
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))

                Text(node.summary)
                    .font(.body.monospaced())
                    .foregroundStyle(valueColor)
                    .lineLimit(3)
                    .textSelection(.enabled)

                Spacer()
            }
            .padding(.leading, CGFloat(depth) * 16)
            .padding(.vertical, 2)

            if isExpanded, let children = node.children {
                ForEach(children) { child in
                    JsonNodeRowView(
                        node: child,
                        depth: depth + 1,
                        theme: theme,
                        expandedNodeIds: $expandedNodeIds
                    )
                }
            }
        }
    }

    private var valueColor: Color {
        switch node.valueKind {
        case .object, .array:
            return Color(viewerHex: theme.tokens.fgMuted)
        case .string:
            return Color(viewerHex: theme.syntax.string)
        case .number:
            return Color(viewerHex: theme.syntax.number)
        case .bool:
            return Color(viewerHex: theme.syntax.keyword)
        case .null:
            return Color(viewerHex: theme.tokens.fgMuted)
        }
    }
}

struct HSplitOrStack<Content: View>: View {
    @ViewBuilder let content: () -> Content

    var body: some View {
        #if os(macOS)
        HSplitView {
            content()
        }
        #else
        HStack(spacing: 0) {
            content()
        }
        #endif
    }
}

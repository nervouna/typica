import SwiftUI
import TypicaCore
import TypicaEditor

public struct XmlViewerView: View {
    let itemId: String?
    @Binding var sourceText: String
    @Binding var selectionStart: Int
    @Binding var selectionLength: Int
    @Binding var scrollOffset: Double
    @Binding var isFocused: Bool
    let isFindPresented: Bool
    let findRevealToken: Int
    let mimeType: String
    let theme: WorkspaceTheme
    let keymapMode: KeymapMode
    let keymapOverridesJson: String?
    let onCommand: (String) -> Void
    @State private var viewModel = XmlViewerViewModel()

    public init(
        itemId: String? = nil,
        sourceText: Binding<String>,
        selectionStart: Binding<Int> = .constant(0),
        selectionLength: Binding<Int> = .constant(0),
        scrollOffset: Binding<Double> = .constant(0),
        isFocused: Binding<Bool> = .constant(false),
        isFindPresented: Bool = false,
        findRevealToken: Int = 0,
        mimeType: String,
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
        self.mimeType = mimeType
        self.theme = theme
        self.keymapMode = keymapMode
        self.keymapOverridesJson = keymapOverridesJson
        self.onCommand = onCommand
    }

    private var availableModes: [XmlViewerMode] {
        viewModel.isSvg ? [.tree, .source, .svgPreview] : [.tree, .source]
    }

    public var body: some View {
        VStack(spacing: 0) {
            toolbarBar
            Divider()
            xpathBar
            Divider()
            contentBody
        }
        .background(Color(viewerHex: theme.tokens.bgPrimary))
        .onAppear {
            viewModel.load(text: sourceText, mimeType: mimeType)
            if isFindPresented {
                revealSourceForFind()
            }
        }
        .onChange(of: sourceText) { _, newValue in
            viewModel.load(text: newValue, mimeType: mimeType)
        }
        .onChange(of: findRevealToken) { _, newValue in
            if newValue > 0 {
                revealSourceForFind()
            }
        }
    }

    private func revealSourceForFind() {
        if viewModel.mode != .source {
            viewModel.mode = .source
        }
    }

    private var toolbarBar: some View {
        HStack(spacing: 10) {
            Picker("Mode", selection: $viewModel.mode) {
                ForEach(availableModes, id: \.self) { mode in
                    Text(mode.displayTitle).tag(mode)
                }
            }
            .pickerStyle(.segmented)
            .frame(maxWidth: viewModel.isSvg ? 300 : 180)

            if viewModel.mode == .tree {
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
                Image(systemName: viewModel.parseError == nil ? "checkmark.circle.fill" : "exclamationmark.triangle.fill")
                Text(viewModel.parseError == nil ? (viewModel.isSvg ? "Valid SVG" : "Valid XML") : "Invalid XML")
                    .font(.caption.weight(.medium))
            }
            .foregroundStyle(
                Color(viewerHex: viewModel.parseError == nil ? theme.tokens.success : theme.tokens.error)
            )
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(Color(viewerHex: theme.tokens.bgSecondary))
    }

    private var xpathBar: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Text("XPath")
                    .font(.caption.monospaced().weight(.semibold))
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
                TextField("//node[@attr='value']", text: $viewModel.xpathQuery)
                    .textFieldStyle(.roundedBorder)
                    .font(.body.monospaced())
                    .onSubmit {
                        viewModel.evaluateXPath(on: sourceText)
                    }
                Button("Query") {
                    viewModel.evaluateXPath(on: sourceText)
                }
                .buttonStyle(.bordered)
            }

            if let parseError = viewModel.parseError {
                Text(parseError)
                    .font(.caption.monospaced())
                    .foregroundStyle(Color(viewerHex: theme.tokens.error))
            } else if let xpathError = viewModel.xpathError {
                Text(xpathError)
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
        case .svgPreview:
            SandboxedWebView(
                html: viewModel.svgPreviewDocument(for: sourceText),
                sandboxConfiguration: HtmlSandboxConfiguration(javaScriptEnabled: false, allowExternalNavigation: false)
            )
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private var treePane: some View {
        VStack(spacing: 0) {
            if let rootNode = viewModel.rootNode {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 4) {
                        XmlNodeRowView(
                            node: rootNode,
                            depth: 0,
                            theme: theme,
                            expandedNodeIds: $viewModel.expandedNodeIds
                        )
                    }
                    .padding(12)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ContentUnavailableView(
                    "No XML DOM",
                    systemImage: "chevron.left.slash.chevron.right",
                    description: Text(viewModel.parseError ?? "Enter XML in Source mode to inspect the DOM tree.")
                )
            }

            if !viewModel.xpathResults.isEmpty {
                Divider()
                VStack(alignment: .leading, spacing: 4) {
                    Text("XPath Matches (\(viewModel.xpathResults.count))")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 4) {
                            ForEach(viewModel.xpathResults) { match in
                                HStack(spacing: 6) {
                                    Text("<\(match.tag)>")
                                        .font(.caption.monospaced().weight(.semibold))
                                        .foregroundStyle(Color(viewerHex: theme.syntax.tag))
                                    if !match.text.isEmpty {
                                        Text(match.text)
                                            .font(.caption.monospaced())
                                            .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))
                                            .lineLimit(2)
                                    }
                                    Spacer()
                                }
                            }
                        }
                    }
                    .frame(maxHeight: 120)
                }
                .padding(10)
                .background(Color(viewerHex: theme.tokens.bgSecondary))
            }
        }
    }
}

private struct XmlNodeRowView: View {
    let node: XmlTreeNode
    let depth: Int
    let theme: WorkspaceTheme
    @Binding var expandedNodeIds: Set<String>

    private var isExpanded: Bool {
        expandedNodeIds.contains(node.id)
    }

    private var sortedAttributes: [(key: String, value: String)] {
        node.attributes.keys.sorted().compactMap { key in
            node.attributes[key].map { (key, $0) }
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(alignment: .top, spacing: 6) {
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

                Text("<\(node.tag)>")
                    .font(.body.monospaced().weight(.semibold))
                    .foregroundStyle(Color(viewerHex: theme.syntax.tag))

                ForEach(sortedAttributes, id: \.key) { attr in
                    Text("\(attr.key)=\"\(attr.value)\"")
                        .font(.caption.monospaced())
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(Color(viewerHex: theme.tokens.bgSecondary))
                        .foregroundStyle(Color(viewerHex: theme.syntax.attribute))
                        .clipShape(RoundedRectangle(cornerRadius: 4))
                }

                if !node.text.isEmpty {
                    Text(node.text)
                        .font(.body.monospaced())
                        .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))
                        .lineLimit(3)
                        .textSelection(.enabled)
                }

                Spacer()
            }
            .padding(.leading, CGFloat(depth) * 16)
            .padding(.vertical, 2)

            if isExpanded, let children = node.children {
                ForEach(children) { child in
                    XmlNodeRowView(
                        node: child,
                        depth: depth + 1,
                        theme: theme,
                        expandedNodeIds: $expandedNodeIds
                    )
                }
            }
        }
    }
}

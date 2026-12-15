import SwiftUI
import TypicaCore

public struct LinkViewerView: View {
    let itemId: String
    let itemTags: [WorkspaceTag]
    @Binding var sourceText: String
    let theme: WorkspaceTheme
    let onUpdateTags: (([String]) -> Void)?
    let onOpenLinkedItem: ((String) -> Void)?

    @State private var viewModel = LinkViewerViewModel()
    @State private var newTagInput: String = ""
    @State private var isSyncingFromViewModel: Bool = false

    public init(
        itemId: String,
        itemTags: [WorkspaceTag],
        sourceText: Binding<String>,
        theme: WorkspaceTheme,
        onUpdateTags: (([String]) -> Void)? = nil,
        onOpenLinkedItem: ((String) -> Void)? = nil
    ) {
        self.itemId = itemId
        self.itemTags = itemTags
        self._sourceText = sourceText
        self.theme = theme
        self.onUpdateTags = onUpdateTags
        self.onOpenLinkedItem = onOpenLinkedItem
    }

    public var body: some View {
        VStack(spacing: 0) {
            toolbarBar
            Divider()
            contentBody
        }
        .background(Color(viewerHex: theme.tokens.bgPrimary))
        .onAppear {
            viewModel.load(contentInline: sourceText, tags: itemTags.map(\.name))
        }
        .onChange(of: itemId) { _, _ in
            viewModel.load(contentInline: sourceText, tags: itemTags.map(\.name))
        }
        .onChange(of: itemTags) { _, updated in
            viewModel.tags = updated.map(\.name)
        }
        .onChange(of: sourceText) { _, newValue in
            if isSyncingFromViewModel {
                isSyncingFromViewModel = false
                return
            }
            viewModel.load(contentInline: newValue, tags: viewModel.tags)
        }
    }

    private var toolbarBar: some View {
        HStack(spacing: 10) {
            Picker("Mode", selection: $viewModel.mode) {
                ForEach(LinkViewerMode.allCases, id: \.self) { mode in
                    Text(mode.displayTitle).tag(mode)
                }
            }
            .pickerStyle(.segmented)
            .frame(maxWidth: 320)

            Spacer()

            if let url = viewModel.openableURL {
                Link(destination: url) {
                    Label("Open URL", systemImage: "arrow.up.right.square")
                }
                .buttonStyle(.bordered)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(Color(viewerHex: theme.tokens.bgSecondary))
    }

    @ViewBuilder
    private var contentBody: some View {
        switch viewModel.mode {
        case .card:
            cardView
        case .readerSnapshot:
            readerSnapshotView
        case .raw:
            TextEditor(text: $sourceText)
                .font(.system(size: CGFloat(theme.typography.fontSize), design: .monospaced))
                .scrollContentBackground(.hidden)
                .background(Color(viewerHex: theme.tokens.bgPrimary))
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private var cardView: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                VStack(alignment: .leading, spacing: 10) {
                    Label("Link Metadata", systemImage: "link")
                        .font(.headline)
                        .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))

                    TextField("https://example.com", text: $viewModel.urlString)
                        .textFieldStyle(.roundedBorder)
                        .font(.body.monospaced())
                        .onChange(of: viewModel.urlString) { _, _ in
                            syncDraft()
                        }

                    TextField("Site / Source Name", text: $viewModel.siteName)
                        .textFieldStyle(.roundedBorder)
                        .onChange(of: viewModel.siteName) { _, _ in
                            syncDraft()
                        }

                    TextField("Description / Summary", text: $viewModel.descriptionText, axis: .vertical)
                        .textFieldStyle(.roundedBorder)
                        .lineLimit(2...5)
                        .onChange(of: viewModel.descriptionText) { _, _ in
                            syncDraft()
                        }
                }
                .padding(14)
                .background(Color(viewerHex: theme.tokens.bgSecondary))
                .clipShape(RoundedRectangle(cornerRadius: 10))

                VStack(alignment: .leading, spacing: 8) {
                    Text("Tags")
                        .font(.headline)
                        .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))

                    HStack(spacing: 8) {
                        TextField("Add tag...", text: $newTagInput)
                            .textFieldStyle(.roundedBorder)
                            .onSubmit {
                                commitNewTag()
                            }
                        Button("Add") {
                            commitNewTag()
                        }
                        .buttonStyle(.bordered)
                    }

                    if !viewModel.tags.isEmpty {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 6) {
                                ForEach(viewModel.tags, id: \.self) { tag in
                                    HStack(spacing: 4) {
                                        Text("#\(tag)")
                                            .font(.caption.weight(.medium))
                                        Button {
                                            viewModel.removeTag(tag)
                                            onUpdateTags?(viewModel.tags)
                                        } label: {
                                            Image(systemName: "xmark.circle.fill")
                                                .font(.caption2)
                                        }
                                        .buttonStyle(.plain)
                                    }
                                    .padding(.horizontal, 8)
                                    .padding(.vertical, 4)
                                    .background(Color(viewerHex: theme.tokens.bgElevated))
                                    .clipShape(Capsule())
                                }
                            }
                        }
                    }
                }

                VStack(alignment: .leading, spacing: 8) {
                    Text("Notes")
                        .font(.headline)
                        .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))
                    TextEditor(text: $viewModel.notesText)
                        .font(.body)
                        .frame(minHeight: 160)
                        .padding(8)
                        .background(Color(viewerHex: theme.tokens.bgSecondary))
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                        .onChange(of: viewModel.notesText) { _, _ in
                            syncDraft()
                        }
                }

                if !viewModel.extractedLinks.isEmpty {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Referenced Items")
                            .font(.headline)
                            .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))
                        ForEach(viewModel.extractedLinks) { link in
                            Button {
                                onOpenLinkedItem?(link.targetId)
                            } label: {
                                HStack {
                                    Image(systemName: link.isEmbed ? "rectangle.stack" : "arrow.turn.down.right")
                                    Text(link.targetId)
                                        .font(.caption.monospaced().weight(.semibold))
                                    if !link.contextSnippet.isEmpty {
                                        Text(link.contextSnippet)
                                            .font(.caption)
                                            .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
                                            .lineLimit(1)
                                    }
                                    Spacer()
                                }
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
            }
            .padding(16)
        }
    }

    @ViewBuilder
    private var readerSnapshotView: some View {
        if let html = viewModel.snapshotHtml,
           !html.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            SandboxedWebView(
                html: html,
                sandboxConfiguration: HtmlSandboxConfiguration(
                    javaScriptEnabled: false,
                    allowExternalNavigation: false
                )
            )
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if let markdown = viewModel.snapshotMarkdown,
                  !markdown.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            ScrollView {
                Text(markdown)
                    .font(.body)
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(16)
                    .textSelection(.enabled)
            }
        } else {
            ContentUnavailableView(
                "No Offline Snapshot",
                systemImage: "doc.text.magnifyingglass",
                description: Text("An archived reader snapshot will appear here once fetched or embedded.")
            )
        }
    }

    private func commitNewTag() {
        let trimmed = newTagInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return
        }
        viewModel.addTag(trimmed)
        newTagInput = ""
        onUpdateTags?(viewModel.tags)
    }

    private func syncDraft() {
        let serialized = viewModel.serializedContentInline()
        if serialized != sourceText {
            isSyncingFromViewModel = true
            sourceText = serialized
        }
    }
}

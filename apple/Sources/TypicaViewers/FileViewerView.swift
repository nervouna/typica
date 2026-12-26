import PDFKit
import SwiftUI
import TypicaCore

#if canImport(QuickLookUI)
import QuickLookUI
#elseif canImport(QuickLook)
import QuickLook
#endif

public struct FileViewerView: View {
    let item: WorkspaceItem
    @Binding var sourceText: String
    let bridge: TypicaWorkspaceBridge?
    let theme: WorkspaceTheme

    @State private var viewModel = FileViewerViewModel()
    @State private var useQuickLook: Bool = false
    #if os(macOS)
    @State private var draft = DocumentDraftSession()
    @State private var isVisible = false
    @State private var showsNotes = true
    @State private var download: UUID?
    @State private var downloadFailed = false
    @State private var thumbnail: Data?
    #else
    @State private var draftSyncCoordinator = ViewerDraftSyncCoordinator()
    #endif

    public init(
        item: WorkspaceItem,
        sourceText: Binding<String>,
        bridge: TypicaWorkspaceBridge?,
        theme: WorkspaceTheme
    ) {
        self.item = item
        self._sourceText = sourceText
        self.bridge = bridge
        self.theme = theme
    }

    public var body: some View {
        #if os(macOS)
        macBody
        #else
        VStack(spacing: 0) {
            toolbarBar
            Divider()
            HSplitOrStack {
                previewPane
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                Divider()
                notesInspectorPane
                    .frame(minWidth: 230, idealWidth: 270, maxWidth: 340, maxHeight: .infinity)
            }
        }
        .background(Color(viewerHex: theme.tokens.bgPrimary))
        .onAppear {
            loadItem()
        }
        .onChange(of: item.id) { _, _ in
            loadItem()
        }
        .onChange(of: sourceText) { _, newValue in
            guard draftSyncCoordinator.shouldReloadForSourceTextChange(newValue) else {
                return
            }
            loadItem()
        }
        #endif
    }

    #if os(macOS)
    private var macBody: some View {
        Group {
            if item.decryptionLocked {
                Label(documentText("Preview unavailable"), systemImage: "lock")
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgSecondary))
            } else if draft.matches(item: item, source: sourceText), let token = draft.token {
                VStack(spacing: 12) {
                    macToolbar
                    DocumentReadingLayout(showsInspector: showsNotes) {
                        previewPane
                            .frame(maxWidth: .infinity, maxHeight: .infinity)
                            .background(Color(viewerHex: theme.tokens.bgSecondary))
                            .clipShape(RoundedRectangle(cornerRadius: 10))
                        if showsNotes {
                            macNotes(token: token)
                        }
                    }
                }
                .padding(.bottom, 6)
                .task(id: token) {
                    await loadThumbnail(token: token)
                }
                .task(id: download) {
                    guard download == token else { return }
                    await downloadFile(token: token)
                }
            } else {
                ProgressView().controlSize(.small)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))
        .tint(Color(viewerHex: theme.tokens.accent))
        .background(Color(viewerHex: theme.tokens.bgPrimary))
        .onAppear {
            isVisible = true
            synchronizeFile()
        }
        .onChange(of: item) { _, _ in synchronizeFile() }
        .onChange(of: sourceText) { _, _ in synchronizeFile() }
        .onDisappear {
            isVisible = false
            draft.clear()
            download = nil
        }
    }

    private var macToolbar: some View {
        HStack(spacing: 10) {
            Image(systemName: "doc")
                .foregroundStyle(Color(viewerHex: theme.tokens.accent))
            VStack(alignment: .leading, spacing: 2) {
                Text(viewModel.filename.isEmpty ? documentText("File") : viewModel.filename)
                    .font(.headline)
                    .lineLimit(1)
                    .truncationMode(.middle)
                HStack(spacing: 8) {
                    let fileExtension = BlobTempFileStore.fileExtension(
                        forMimeType: viewModel.mimeType, filename: viewModel.filename
                    )
                    if fileExtension.lowercased() != "bin" {
                        Text(fileExtension.uppercased())
                    }
                    if viewModel.byteSize > 0 {
                        Text(ByteCountFormatter.string(fromByteCount: Int64(viewModel.byteSize), countStyle: .file))
                    }
                }
                .font(.caption)
                .foregroundStyle(Color(viewerHex: theme.tokens.fgSecondary))
            }
            Spacer(minLength: 4)
            if viewModel.localFileURL != nil && viewModel.previewKind != .binary {
                Toggle(isOn: $useQuickLook) {
                    Label(documentText("Quick Look"), systemImage: "eye")
                }
                .toggleStyle(.button)
                .labelStyle(.iconOnly)
                .help(documentText("Quick Look"))
            }
            DocumentInspectorButton(isPresented: $showsNotes)
                .buttonStyle(.bordered)
        }
        .padding(.horizontal, 4)
        .padding(.vertical, 3)
    }

    private func macNotes(token: UUID) -> some View {
        let title = documentText("My Notes")
        let notes = Binding(
            get: { draft.token == token ? viewModel.notesText : "" },
            set: { value in
                guard let edited = draft.edit(token: token, source: sourceText, update: {
                    guard viewModel.notesText != value else { return nil }
                    viewModel.notesText = value
                    return viewModel.serializedContentInline()
                }) else { return }
                sourceText = edited
                synchronizeFile()
            }
        )
        return VStack(alignment: .leading, spacing: 8) {
            Label(title, systemImage: "pencil.tip")
                .font(.headline)
            DocumentNoteEditor(title: title, prompt: documentText("Add a note…"), text: notes, theme: theme)
        }
        .padding(12)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(Color(viewerHex: theme.tokens.bgSecondary), in: RoundedRectangle(cornerRadius: 10))
    }

    private func synchronizeFile() {
        let target = DocumentPreviewTarget(item)
        let source = target.isLocked ? "" : sourceText
        guard isVisible, !draft.matches(item: item, source: source) else { return }
        if draft.target != target {
            useQuickLook = false
            thumbnail = nil
        }
        draft.load(item: item, source: source)
        download = nil
        downloadFailed = false
        let data: Data?
        if target.allowsPreview, let sha = target.blob, let bridge {
            data = try? bridge.getCachedBlob(sha256: sha)
        } else {
            data = nil
        }
        viewModel.load(item: item, cachedBlobData: data, contentOverride: source)
    }

    private func loadThumbnail(token: UUID) async {
        guard draft.token == token, draft.target?.allowsPreview == true, viewModel.fileData == nil,
              let sha = item.blobSha256, let bridge, !Task.isCancelled else { return }
        let result = try? await bridge.loadBlobThumbnailAsync(sha256: sha)
        guard draft.token == token, !Task.isCancelled, viewModel.fileData == nil else { return }
        thumbnail = result?.bytes
    }

    private func downloadFile(token: UUID) async {
        guard draft.token == token, viewModel.canDownloadBlob,
              let sha = item.blobSha256, let bridge, !Task.isCancelled else { return }
        let data = try? await bridge.fetchBlobAsync(sha256: sha)
        guard draft.token == token, !Task.isCancelled, let source = draft.source else { return }
        download = nil
        downloadFailed = data == nil
        if let data {
            viewModel.load(item: item, cachedBlobData: data, contentOverride: source)
        }
    }
    #else
    private var toolbarBar: some View {
        HStack(spacing: 10) {
            Label(viewModel.filename.isEmpty ? "File" : viewModel.filename, systemImage: "doc")
                .font(.headline)

            Text(viewModel.mimeType)
                .font(.caption.monospaced())
                .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))

            if viewModel.byteSize > 0 {
                Text(ByteCountFormatter.string(fromByteCount: Int64(viewModel.byteSize), countStyle: .file))
                    .font(.caption)
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgSecondary))
            }

            Spacer()

            if viewModel.localFileURL != nil {
                Toggle("QuickLook", isOn: $useQuickLook)
                    .toggleStyle(.switch)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(Color(viewerHex: theme.tokens.bgSecondary))
    }

    #endif

    @ViewBuilder
    private var previewPane: some View {
        if useQuickLook, let url = viewModel.localFileURL {
            QuickLookEmbeddedView(fileURL: url)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            switch viewModel.previewKind {
            case .pdf:
                #if os(macOS)
                if let document = viewModel.pdfDocument {
                    PdfDocumentRepresentable(document: document)
                        .id(item.id)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    missingBlobView
                }
                #else
                if let data = viewModel.fileData {
                    PdfDocumentRepresentable(data: data)
                        .id(item.id)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    missingBlobView
                }
                #endif
            case .csv:
                if let csv = viewModel.csvData {
                    csvTableView(csv)
                } else {
                    missingBlobView
                }
            case .text:
                if let text = viewModel.textPreview {
                    ScrollView {
                        Text(text)
                            .font(.system(size: CGFloat(theme.typography.fontSize), design: .monospaced))
                            .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(14)
                            .textSelection(.enabled)
                    }
                } else {
                    missingBlobView
                }
            case .binary:
                if let url = viewModel.localFileURL {
                    QuickLookEmbeddedView(fileURL: url)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    missingBlobView
                }
            }
        }
    }

    private func csvTableView(_ csv: CsvTableData) -> some View {
        ScrollView([.horizontal, .vertical]) {
            LazyVStack(alignment: .leading, spacing: 0, pinnedViews: [.sectionHeaders]) {
                Section {
                    ForEach(Array(csv.rows.enumerated()), id: \.offset) { rowIdx, row in
                        HStack(spacing: 0) {
                            ForEach(0..<csv.headers.count, id: \.self) { colIdx in
                                let value = colIdx < row.count ? row[colIdx] : ""
                                Text(value)
                                    .font(.caption.monospaced())
                                    .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))
                                    .frame(width: 150, alignment: .leading)
                                    .padding(.horizontal, 8)
                                    .padding(.vertical, 6)
                                    .lineLimit(2)
                            }
                        }
                        .background(
                            rowIdx.isMultiple(of: 2)
                                ? Color(viewerHex: theme.tokens.bgSecondary).opacity(0.45)
                                : Color.clear
                        )
                        Divider()
                    }
                } header: {
                    HStack(spacing: 0) {
                        ForEach(Array(csv.headers.enumerated()), id: \.offset) { _, header in
                            Text(header)
                                .font(.caption.monospaced().weight(.semibold))
                                .frame(width: 150, alignment: .leading)
                                .padding(.horizontal, 8)
                                .padding(.vertical, 8)
                        }
                    }
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgSecondary))
                    .background(Color(viewerHex: theme.tokens.bgElevated))
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    #if !os(macOS)
    private var notesInspectorPane: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("File Notes")
                .font(.headline)
                .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))

            TextEditor(text: $viewModel.notesText)
                .font(.body)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .padding(6)
                .background(Color(viewerHex: theme.tokens.bgSecondary))
                .clipShape(RoundedRectangle(cornerRadius: 8))
                .onChange(of: viewModel.notesText) { _, _ in
                    syncDraft()
                }
        }
        .padding(14)
        .background(Color(viewerHex: theme.tokens.bgElevated))
    }

    #endif

    private var missingBlobView: some View {
        #if os(macOS)
        let token = draft.token
        let isProtected = draft.target?.allowsPreview == false
        return ScrollView {
            VStack(spacing: 10) {
                if !isProtected, viewModel.fileData == nil, let thumbnail, let image = PlatformImageDecoder.image(from: thumbnail) {
                    image
                        .resizable()
                        .scaledToFit()
                        .frame(maxHeight: 180)
                        .clipShape(RoundedRectangle(cornerRadius: 6))
                }
                Label(documentText(missingPreviewTitle), systemImage: isProtected ? "lock" : "doc.questionmark")
                    .font(.headline)
                    .multilineTextAlignment(.center)
                if viewModel.canDownloadBlob, bridge != nil {
                    Button(documentText("Download file"), systemImage: "arrow.down.circle") {
                        guard let token, token == draft.token else { return }
                        downloadFailed = false
                        download = token
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(download != nil)

                    if download != nil {
                        ProgressView().controlSize(.small)
                    } else if downloadFailed {
                        Text(documentText("Download failed"))
                            .font(.caption)
                            .foregroundStyle(Color(viewerHex: theme.tokens.error))
                    }
                }
            }
            .frame(maxWidth: .infinity)
            .padding(16)
        }
        .defaultScrollAnchor(.center)
        .scrollBounceBehavior(.basedOnSize)
        #else
        ContentUnavailableView(
            "File Blob Not Cached",
            systemImage: "doc.questionmark",
            description: Text("Sync or download the file blob to preview it locally.")
        )
        #endif
    }

    #if os(macOS)
    private var missingPreviewTitle: String {
        if draft.target?.allowsPreview == false {
            return "Protected attachment"
        }
        if viewModel.hasInvalidPDF {
            return "This PDF is damaged or incomplete"
        }
        return "Preview unavailable"
    }
    #else
    private func loadItem() {
        draftSyncCoordinator.reset()
        let cachedData: Data?
        if let sha = item.blobSha256, let bridge {
            cachedData = try? bridge.getCachedBlob(sha256: sha)
        } else {
            cachedData = nil
        }
        viewModel.load(item: item, cachedBlobData: cachedData, contentOverride: sourceText)
        draftSyncCoordinator.recordLoadedBaseline(viewModel.serializedContentInline())
    }

    private func syncDraft() {
        let serialized = viewModel.serializedContentInline()
        draftSyncCoordinator.pushModelDraft(serialized, into: &sourceText)
    }
    #endif
}

@MainActor
final class PdfDocumentCoordinator {
    private(set) var loadedData: Data?

    func shouldReload(for data: Data) -> Bool {
        loadedData != data
    }

    func updateDocument(in pdfView: PDFView, data: Data?) {
        guard loadedData != data else { return }
        pdfView.document = data.flatMap(PDFDocument.init(data:))
        loadedData = data
    }
}

#if canImport(AppKit)
import AppKit

private struct PdfDocumentRepresentable: NSViewRepresentable {
    let document: PDFDocument

    func makeNSView(context: Context) -> PDFView {
        let view = PDFView()
        view.autoScales = true
        view.document = document
        return view
    }

    func updateNSView(_ nsView: PDFView, context: Context) {
        if nsView.document !== document {
            nsView.document = document
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: PDFView, context: Context) -> CGSize? {
        guard let width = proposal.width, let height = proposal.height else { return nil }
        return CGSize(width: width, height: height)
    }
}

#if canImport(QuickLookUI)
private struct QuickLookEmbeddedView: NSViewRepresentable {
    let fileURL: URL

    func makeNSView(context: Context) -> QLPreviewView {
        let preview = QLPreviewView(frame: .zero, style: .normal) ?? QLPreviewView()
        preview.autostarts = false
        preview.previewItem = fileURL as NSURL
        return preview
    }

    func updateNSView(_ nsView: QLPreviewView, context: Context) {
        if nsView.previewItem as? URL != fileURL {
            nsView.previewItem = fileURL as NSURL
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: QLPreviewView, context: Context) -> CGSize? {
        guard let width = proposal.width, let height = proposal.height else { return nil }
        return CGSize(width: width, height: height)
    }

    static func dismantleNSView(_ view: QLPreviewView, coordinator: ()) {
        view.previewItem = nil
    }
}
#else
private struct QuickLookEmbeddedView: View {
    let fileURL: URL

    var body: some View {
        ContentUnavailableView(
            "QuickLook Unavailable",
            systemImage: "doc",
            description: Text(fileURL.lastPathComponent)
        )
    }
}
#endif
#elseif canImport(UIKit)
import UIKit

private struct PdfDocumentRepresentable: UIViewRepresentable {
    let data: Data

    func makeCoordinator() -> PdfDocumentCoordinator {
        PdfDocumentCoordinator()
    }

    func makeUIView(context: Context) -> PDFView {
        let view = PDFView()
        view.autoScales = true
        context.coordinator.updateDocument(in: view, data: data)
        return view
    }

    func updateUIView(_ uiView: PDFView, context: Context) {
        context.coordinator.updateDocument(in: uiView, data: data)
    }
}

#if canImport(QuickLook)
private final class QuickLookDataSource: NSObject, QLPreviewControllerDataSource {
    var fileURL: URL

    init(fileURL: URL) {
        self.fileURL = fileURL
    }

    func numberOfPreviewItems(in controller: QLPreviewController) -> Int {
        1
    }

    func previewController(_ controller: QLPreviewController, previewItemAt index: Int) -> any QLPreviewItem {
        fileURL as NSURL
    }
}

private struct QuickLookEmbeddedView: UIViewControllerRepresentable {
    let fileURL: URL

    func makeCoordinator() -> QuickLookDataSource {
        QuickLookDataSource(fileURL: fileURL)
    }

    func makeUIViewController(context: Context) -> QLPreviewController {
        let controller = QLPreviewController()
        controller.dataSource = context.coordinator
        return controller
    }

    func updateUIViewController(_ uiViewController: QLPreviewController, context: Context) {
        context.coordinator.fileURL = fileURL
        uiViewController.reloadData()
    }
}
#else
private struct QuickLookEmbeddedView: View {
    let fileURL: URL

    var body: some View {
        ContentUnavailableView(
            "QuickLook Unavailable",
            systemImage: "doc",
            description: Text(fileURL.lastPathComponent)
        )
    }
}
#endif
#endif

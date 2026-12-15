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
    @State private var draftSyncCoordinator = ViewerDraftSyncCoordinator()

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
    }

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

    @ViewBuilder
    private var previewPane: some View {
        if useQuickLook, let url = viewModel.localFileURL {
            QuickLookEmbeddedView(fileURL: url)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            switch viewModel.previewKind {
            case .pdf:
                if let data = viewModel.fileData {
                    PdfDocumentRepresentable(data: data)
                        .id(item.id)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    missingBlobView
                }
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

    private var missingBlobView: some View {
        ContentUnavailableView(
            "File Blob Not Cached",
            systemImage: "doc.questionmark",
            description: Text("Sync or download the file blob to preview it locally.")
        )
    }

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
}

@MainActor
final class PdfDocumentCoordinator {
    private(set) var loadedData: Data?

    func shouldReload(for data: Data) -> Bool {
        loadedData != data
    }

    func updateDocument(in pdfView: PDFView, data: Data) {
        guard shouldReload(for: data) else {
            return
        }
        pdfView.document = PDFDocument(data: data)
        loadedData = data
    }
}

#if canImport(AppKit)
import AppKit

private struct PdfDocumentRepresentable: NSViewRepresentable {
    let data: Data

    func makeCoordinator() -> PdfDocumentCoordinator {
        PdfDocumentCoordinator()
    }

    func makeNSView(context: Context) -> PDFView {
        let view = PDFView()
        view.autoScales = true
        context.coordinator.updateDocument(in: view, data: data)
        return view
    }

    func updateNSView(_ nsView: PDFView, context: Context) {
        context.coordinator.updateDocument(in: nsView, data: data)
    }
}

#if canImport(QuickLookUI)
private struct QuickLookEmbeddedView: NSViewRepresentable {
    let fileURL: URL

    func makeNSView(context: Context) -> QLPreviewView {
        let preview = QLPreviewView(frame: .zero, style: .normal) ?? QLPreviewView()
        preview.autostarts = true
        preview.previewItem = fileURL as NSURL
        return preview
    }

    func updateNSView(_ nsView: QLPreviewView, context: Context) {
        nsView.previewItem = fileURL as NSURL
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

import SwiftUI
import TypicaCore

public struct ImageViewerView: View {
    let item: WorkspaceItem
    @Binding var sourceText: String
    let bridge: TypicaWorkspaceBridge?
    let theme: WorkspaceTheme

    #if !os(macOS)
    @State private var viewModel = ImageViewerViewModel()
    @State private var isSyncingFromViewModel: Bool = false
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

    #if os(macOS)
    public var body: some View {
        MacImageViewer(item: item, sourceText: $sourceText, bridge: bridge, theme: theme)
            .id(bridge.map(ObjectIdentifier.init))
    }
    #else
    public var body: some View {
        VStack(spacing: 0) {
            toolbarBar
            Divider()
            HSplitOrStack {
                canvasPane
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                Divider()
                inspectorPane
                    .frame(minWidth: 240, idealWidth: 280, maxWidth: 340, maxHeight: .infinity)
            }
        }
        .background(Color(viewerHex: theme.tokens.bgPrimary))
        .onAppear {
            loadItem()
        }
        .onChange(of: item.id) { _, _ in
            loadItem()
        }
        .onChange(of: sourceText) { _, _ in
            if isSyncingFromViewModel {
                isSyncingFromViewModel = false
                return
            }
            loadItem()
        }
        .task(id: "\(item.id):\(item.blobSha256 ?? "")") {
            await viewModel.loadThumbnail(item: item, bridge: bridge)
        }
    }

    private var toolbarBar: some View {
        HStack(spacing: 10) {
            Button {
                viewModel.zoomOut()
            } label: {
                Image(systemName: "minus.magnifyingglass")
            }
            .buttonStyle(.bordered)

            Text("\(Int((viewModel.zoomScale * 100).rounded()))%")
                .font(.caption.monospaced())
                .frame(minWidth: 48)

            Button {
                viewModel.zoomIn()
            } label: {
                Image(systemName: "plus.magnifyingglass")
            }
            .buttonStyle(.bordered)

            Button("Reset") {
                viewModel.resetZoom()
            }
            .buttonStyle(.borderless)

            Spacer()

            Text(item.mimeType)
                .font(.caption.monospaced())
                .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(Color(viewerHex: theme.tokens.bgSecondary))
    }

    private var canvasPane: some View {
        ScrollView([.horizontal, .vertical]) {
            Group {
                if let data = viewModel.imageData, let rendered = PlatformImageDecoder.image(from: data) {
                    rendered
                        .resizable()
                        .aspectRatio(contentMode: .fit)
                        .scaleEffect(viewModel.zoomScale)
                        .padding(20)
                } else if let thumbData = viewModel.thumbnailData,
                          let thumbImage = PlatformImageDecoder.image(from: thumbData) {
                    VStack(spacing: 12) {
                        thumbImage
                            .resizable()
                            .aspectRatio(contentMode: .fit)
                            .scaleEffect(viewModel.zoomScale)
                            .padding(20)
                        if let fetchError = viewModel.fetchError {
                            Text(fetchError)
                                .font(.caption)
                                .foregroundStyle(Color(viewerHex: theme.tokens.error))
                        }
                        if item.blobSha256 != nil, bridge != nil {
                            downloadFullImageButton
                        }
                    }
                } else if let url = viewModel.sourceURL {
                    AsyncImage(url: url) { phase in
                        switch phase {
                        case .success(let image):
                            image
                                .resizable()
                                .aspectRatio(contentMode: .fit)
                                .scaleEffect(viewModel.zoomScale)
                                .padding(20)
                        case .failure:
                            ContentUnavailableView(
                                "Image Unavailable",
                                systemImage: "photo.badge.exclamationmark",
                                description: Text("Could not load image from URL.")
                            )
                        default:
                            ProgressView()
                                .padding(40)
                        }
                    }
                } else {
                    VStack(spacing: 12) {
                        ContentUnavailableView(
                            "No Image Blob Cached",
                            systemImage: "photo",
                            description: Text("Sync or cache the image blob to preview it locally.")
                        )
                        if let fetchError = viewModel.fetchError {
                            Text(fetchError)
                                .font(.caption)
                                .foregroundStyle(Color(viewerHex: theme.tokens.error))
                        }
                        if item.blobSha256 != nil, bridge != nil {
                            downloadFullImageButton
                        }
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .gesture(
            MagnifyGesture()
                .onChanged { value in
                    viewModel.zoomScale = max(0.25, min(8.0, value.magnification))
                }
        )
    }

    private var downloadFullImageButton: some View {
        Button {
            Task {
                await viewModel.fetchFullImage(item: item, bridge: bridge)
            }
        } label: {
            if viewModel.isFetchingFullImage {
                ProgressView()
                    .controlSize(.small)
            } else {
                Label("Download Full Image", systemImage: "arrow.down.circle")
            }
        }
        .buttonStyle(.borderedProminent)
        .disabled(viewModel.isFetchingFullImage)
    }

    private var inspectorPane: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                Text("Image Inspector")
                    .font(.headline)
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))

                VStack(alignment: .leading, spacing: 4) {
                    Text("Caption")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
                    TextField("Add caption...", text: $viewModel.caption, axis: .vertical)
                        .textFieldStyle(.roundedBorder)
                        .lineLimit(2...4)
                        .onChange(of: viewModel.caption) { _, _ in
                            syncDraft()
                        }
                }

                VStack(alignment: .leading, spacing: 4) {
                    Text("Alt Text")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
                    TextField("Describe image for accessibility...", text: $viewModel.altText, axis: .vertical)
                        .textFieldStyle(.roundedBorder)
                        .lineLimit(2...4)
                        .onChange(of: viewModel.altText) { _, _ in
                            syncDraft()
                        }
                }

                VStack(alignment: .leading, spacing: 4) {
                    Text("OCR / Extracted Text")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
                    TextEditor(text: $viewModel.ocrText)
                        .font(.body)
                        .frame(minHeight: 140)
                        .padding(6)
                        .background(Color(viewerHex: theme.tokens.bgSecondary))
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                        .onChange(of: viewModel.ocrText) { _, _ in
                            syncDraft()
                        }
                }

                if let sha = item.blobSha256 {
                    LabeledContent("SHA-256", value: String(sha.prefix(12)))
                        .font(.caption.monospaced())
                        .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
                }
            }
            .padding(14)
        }
        .background(Color(viewerHex: theme.tokens.bgElevated))
    }

    private func loadItem() {
        let cachedData: Data?
        if let sha = item.blobSha256, let bridge {
            cachedData = try? bridge.getCachedBlob(sha256: sha)
        } else {
            cachedData = nil
        }
        viewModel.load(item: item, cachedBlobData: cachedData, contentOverride: sourceText)
    }

    private func syncDraft() {
        let serialized = viewModel.serializedContentInline()
        if serialized != sourceText {
            isSyncingFromViewModel = true
            sourceText = serialized
        }
    }
    #endif
}

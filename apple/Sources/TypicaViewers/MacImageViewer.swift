#if os(macOS)
import SwiftUI
import TypicaCore

private func imageText(_ key: String) -> String {
    Bundle.main.localizedString(forKey: key, value: key, table: "ImageViewer")
}

struct MacImageViewer: View {
    let item: WorkspaceItem
    @Binding var sourceText: String
    let bridge: TypicaWorkspaceBridge?
    let theme: WorkspaceTheme

    @State var model = ImageViewerViewModel()
    @GestureState private var magnification = 1.0
    @State private var download: UUID?

    private var scale: Double {
        min(8, max(0.25, model.zoomScale * magnification))
    }

    var body: some View {
        ZStack {
            if item.decryptionLocked || item.id.isEmpty || item.kind != .image {
                Label(imageText("Preview unavailable"), systemImage: "lock")
            } else if model.matches(item), model.rawDraft == sourceText {
                let session = model.session
                GeometryReader { proxy in
                    ScrollView {
                        VStack(alignment: .leading, spacing: 12) {
                            canvas(in: proxy.size)
                            if model.allowsPreview && model.preview?.thumbnail != false && !model.isLoadingPreview {
                                downloadControls(session: session)
                            }
                            notes(session: session)
                        }
                        .frame(width: proxy.size.width)
                    }
                    .scrollBounceBehavior(.basedOnSize)
                }
                .id(session)
                .task(id: session) {
                    guard model.session == session, model.preview == nil else { return }
                    let url = model.sourceURL
                    await model.loadPreview(session: session) {
                        await MacImageLoader.shared.preview(sha: item.blobSha256, bridge: bridge, url: url)
                    }
                }
            } else {
                ProgressView()
                    .onAppear { synchronize() }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))
        .tint(Color(viewerHex: theme.tokens.accent))
        .background(Color(viewerHex: theme.tokens.bgPrimary))
        .onChange(of: item) { _, _ in synchronize() }
        .onChange(of: sourceText) { _, _ in synchronize() }
        .onDisappear { model.clear() }
    }

    private func synchronize() {
        guard !model.matches(item) || model.rawDraft != sourceText else { return }
        model.load(item: item, cachedBlobData: nil, contentOverride: sourceText)
    }

    @ViewBuilder
    private func canvas(in space: CGSize) -> some View {
        if let preview = model.preview {
            let layout = ImageCanvasLayout(image: preview.size, available: space, zoom: scale)
            ScrollView([.vertical, .horizontal]) {
                let label = model.altText.isEmpty ? item.title : model.altText
                Image(preview.image, scale: 1, label: Text(verbatim: label))
                    .resizable()
                    .interpolation(.high)
                    .frame(width: layout.image.width, height: layout.image.height)
                    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                    .frame(width: layout.content.width, height: layout.content.height)
            }
            .defaultScrollAnchor(.center)
            .scrollBounceBehavior(.basedOnSize, axes: [.vertical, .horizontal])
            .frame(width: layout.viewport.width, height: layout.viewport.height)
            .contentShape(Rectangle())
            .simultaneousGesture(
                MagnifyGesture()
                    .updating($magnification) { value, state, _ in state = value.magnification }
                    .onEnded { model.magnify(by: $0.magnification) }
            )
        } else {
            Group {
                if model.isLoadingPreview {
                    ProgressView(imageText("Loading image…"))
                        .controlSize(.small)
                } else {
                    Label(imageText("Preview unavailable"), systemImage: "photo")
                }
            }
            .foregroundStyle(Color(viewerHex: theme.tokens.fgSecondary))
            .frame(maxWidth: .infinity)
            .frame(height: min(space.height * 0.5, 260))
            .background(Color(viewerHex: theme.tokens.bgSecondary), in: RoundedRectangle(cornerRadius: 10))
        }
    }

    @ViewBuilder
    private func downloadControls(session: UUID) -> some View {
        if let sha = item.blobSha256, !sha.isEmpty, let bridge {
            HStack {
                Button {
                    download = session
                } label: {
                    Label(imageText("Download full image"), systemImage: "arrow.down.circle")
                }
                .disabled(model.isFetchingFullImage)
                if model.isFetchingFullImage {
                    ProgressView().controlSize(.small)
                } else if model.downloadFailed {
                    Text(imageText("Download failed"))
                        .foregroundStyle(Color(viewerHex: theme.tokens.error))
                }
            }
            .frame(maxWidth: .infinity)
            .task(id: download) {
                guard download == session else { return }
                await model.loadPreview(session: session, download: true) {
                    guard let data = try? await bridge.fetchBlobAsync(sha256: sha) else { return nil }
                    return await MacImageLoader.shared.decode(data)
                }
                if download == session {
                    download = nil
                }
            }
        }
    }

    private func notes(session: UUID) -> some View {
        VStack(alignment: .leading, spacing: 7) {
            ViewThatFits(in: .horizontal) {
                HStack {
                    heading
                    Spacer()
                    tools
                }
                VStack(alignment: .leading) {
                    heading
                    tools
                }
            }
            editor("My Notes", prompt: "Add a note…", text: field(\.caption, session), height: 54)
            DisclosureGroup(imageText("Image text")) {
                VStack(alignment: .leading, spacing: 8) {
                    Text(imageText("Alt text")).font(.headline)
                    editor("Alt text", prompt: "Describe this image…", text: field(\.altText, session), height: 48)
                    Text(imageText("Recognized text")).font(.headline)
                    editor("Recognized text", prompt: "Add extracted text…", text: field(\.ocrText, session), height: 120)
                }
                .padding(.top, 8)
            }
            .foregroundStyle(Color(viewerHex: theme.tokens.fgSecondary))
        }
        .padding(.horizontal, 6)
        .padding(.bottom, 12)
    }

    private var heading: some View {
        Label {
            Text(imageText("My Notes")).font(.headline)
        } icon: {
            Image(systemName: "pencil.tip")
                .foregroundStyle(Color(viewerHex: theme.tokens.accent))
        }
        .fixedSize()
    }

    @ViewBuilder
    private var tools: some View {
        if model.preview != nil {
            HStack(spacing: 9) {
                Button(imageText("Zoom out"), systemImage: "minus.magnifyingglass", action: model.zoomOut)
                    .labelStyle(.iconOnly)
                    .keyboardShortcut("-")
                    .help(imageText("Zoom out"))
                    .disabled(scale <= 0.25)
                Text(scale, format: .percent.precision(.fractionLength(0)))
                    .font(.callout.monospacedDigit())
                    .frame(minWidth: 40)
                    .help(imageText("Scale relative to fit"))
                Button(imageText("Zoom in"), systemImage: "plus.magnifyingglass", action: model.zoomIn)
                    .labelStyle(.iconOnly)
                    .keyboardShortcut("=")
                    .help(imageText("Zoom in"))
                    .disabled(scale >= 8)
                Divider().frame(height: 12)
                Button(imageText("Fit"), systemImage: "arrow.up.left.and.arrow.down.right", action: model.resetZoom)
                    .keyboardShortcut("0")
                    .help(imageText("Fit image to view"))
                    .disabled(scale == 1)
            }
            .buttonStyle(.borderless)
            .tint(Color(viewerHex: theme.tokens.fgSecondary))
            .foregroundStyle(Color(viewerHex: theme.tokens.fgSecondary))
            .fixedSize()
        }
    }

    private func field(
        _ key: ReferenceWritableKeyPath<ImageViewerViewModel, String>,
        _ session: UUID
    ) -> Binding<String> {
        Binding(
            get: { model.session == session ? model[keyPath: key] : "" },
            set: { value in
                guard model.matches(item),
                      let draft = model.edit(key, value: value, session: session, source: sourceText) else { return }
                sourceText = draft
                if sourceText != draft {
                    synchronize()
                }
            }
        )
    }

    private func editor(_ label: String, prompt: String, text: Binding<String>, height: CGFloat) -> some View {
        ZStack(alignment: .topLeading) {
            if text.wrappedValue.isEmpty {
                Text(imageText(prompt))
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
            }
            TextEditor(text: text)
                .scrollContentBackground(.hidden)
                .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))
                .accessibilityLabel(imageText(label))
                .padding(.horizontal, -5)
        }
        .font(.body)
        .frame(height: height)
    }
}
#endif

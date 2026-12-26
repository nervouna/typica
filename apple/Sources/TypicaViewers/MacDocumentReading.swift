#if os(macOS)
import SwiftUI
import TypicaCore

func documentText(_ key: String) -> String {
    Bundle.main.localizedString(forKey: key, value: key, table: "DocumentViewer")
}

struct DocumentPreviewTarget: Equatable {
    let id: String
    let kind: ItemKind
    let mimeType: String
    let blob: String?
    let encryptionMode: EncryptionMode
    let isLocked: Bool

    var allowsPreview: Bool { !isLocked }
    var allowsThumbnail: Bool { allowsPreview && encryptionMode == .none }

    init(_ item: WorkspaceItem) {
        id = item.id
        kind = item.kind
        mimeType = item.mimeType
        blob = item.blobSha256
        encryptionMode = item.encryptionMode
        isLocked = item.decryptionLocked
    }
}

@MainActor
@Observable
final class DocumentDraftSession {
    private(set) var target: DocumentPreviewTarget?
    private(set) var source: String?
    private(set) var token: UUID?

    func matches(item: WorkspaceItem, source: String) -> Bool {
        target == DocumentPreviewTarget(item) && self.source == source
    }

    func load(item: WorkspaceItem, source: String) {
        guard !matches(item: item, source: source) else { return }
        target = DocumentPreviewTarget(item)
        self.source = source
        token = UUID()
    }

    func clear() {
        token = nil
        target = nil
        source = nil
    }

    func edit(token: UUID, source: String, update: () -> String?) -> String? {
        guard token == self.token, source == self.source, let edited = update() else { return nil }
        self.source = edited
        return edited
    }
}

struct DocumentReadingFrames {
    let preview: CGRect
    let inspector: CGRect

    init(size: CGSize) {
        let gap = min(14, size.width * 0.1, size.height * 0.1)
        if size.width >= 720 {
            let inspectorWidth = min(284, size.width * 0.32)
            let previewWidth = size.width - inspectorWidth - gap
            preview = CGRect(x: 0, y: 0, width: previewWidth, height: size.height)
            inspector = CGRect(x: previewWidth + gap, y: 0, width: inspectorWidth, height: size.height)
        } else {
            let inspectorHeight = min(212, size.height * 0.34)
            let previewHeight = size.height - inspectorHeight - gap
            preview = CGRect(x: 0, y: 0, width: size.width, height: previewHeight)
            inspector = CGRect(x: 0, y: previewHeight + gap, width: size.width, height: inspectorHeight)
        }
    }
}

struct DocumentReadingLayout: Layout {
    var showsInspector = true

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        proposal.replacingUnspecifiedDimensions(by: CGSize(width: 640, height: 440))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard showsInspector else {
            place(subviews[0], in: CGRect(origin: .zero, size: bounds.size), relativeTo: bounds.origin)
            return
        }
        let frames = DocumentReadingFrames(size: bounds.size)
        place(subviews[0], in: frames.preview, relativeTo: bounds.origin)
        place(subviews[1], in: frames.inspector, relativeTo: bounds.origin)
    }

    private func place(_ subview: LayoutSubview, in frame: CGRect, relativeTo origin: CGPoint) {
        let position = CGPoint(x: origin.x + frame.minX, y: origin.y + frame.minY)
        subview.place(at: position, anchor: .topLeading, proposal: ProposedViewSize(frame.size))
    }
}

struct DocumentNoteEditor: View {
    let title: String
    let prompt: String
    @Binding var text: String
    let theme: WorkspaceTheme

    var body: some View {
        ZStack(alignment: .topLeading) {
            if text.isEmpty {
                Text(prompt)
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgSecondary))
                    .padding(.horizontal, 5)
                    .padding(.vertical, 1)
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
            }

            TextEditor(text: $text)
                .scrollContentBackground(.hidden)
                .accessibilityLabel(title)
        }
        .font(.body)
        .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .padding(7)
        .background(Color(viewerHex: theme.tokens.bgPrimary), in: RoundedRectangle(cornerRadius: 7))
    }
}

struct DocumentInspectorButton: View {
    @Binding var isPresented: Bool

    private var title: String {
        documentText(isPresented ? "Hide notes" : "Show notes")
    }

    var body: some View {
        Button(title, systemImage: "sidebar.right") {
            isPresented.toggle()
        }
        .labelStyle(.iconOnly)
        .help(title)
    }
}
#endif

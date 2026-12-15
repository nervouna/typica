import SwiftUI
import TypicaCore

public struct TypicaViewerRouterView: View {
    let detail: WorkspaceItemDetail
    @Binding var contentDraft: String
    let bridge: TypicaWorkspaceBridge?
    let theme: WorkspaceTheme
    let onUpdateTags: (([String]) -> Void)?
    let onOpenLinkedItem: ((String) -> Void)?

    public init(
        detail: WorkspaceItemDetail,
        contentDraft: Binding<String>,
        bridge: TypicaWorkspaceBridge?,
        theme: WorkspaceTheme,
        onUpdateTags: (([String]) -> Void)? = nil,
        onOpenLinkedItem: ((String) -> Void)? = nil
    ) {
        self.detail = detail
        self._contentDraft = contentDraft
        self.bridge = bridge
        self.theme = theme
        self.onUpdateTags = onUpdateTags
        self.onOpenLinkedItem = onOpenLinkedItem
    }

    @ViewBuilder
    public var body: some View {
        switch detail.item.kind {
        case .json:
            JsonViewerView(sourceText: $contentDraft, theme: theme)
        case .jsonl:
            JsonlViewerView(
                item: detail.item,
                sourceText: $contentDraft,
                bridge: bridge,
                theme: theme
            )
        case .xml:
            XmlViewerView(
                sourceText: $contentDraft,
                mimeType: detail.item.mimeType,
                theme: theme
            )
        case .html:
            HtmlViewerView(sourceText: $contentDraft, theme: theme)
        case .link:
            LinkViewerView(
                itemId: detail.item.id,
                itemTags: detail.tags,
                sourceText: $contentDraft,
                theme: theme,
                onUpdateTags: onUpdateTags,
                onOpenLinkedItem: onOpenLinkedItem
            )
        case .image:
            ImageViewerView(
                item: detail.item,
                sourceText: $contentDraft,
                bridge: bridge,
                theme: theme
            )
        case .audio, .video:
            AVMediaPlayerView(
                item: detail.item,
                sourceText: $contentDraft,
                bridge: bridge,
                theme: theme
            )
        case .file:
            FileViewerView(
                item: detail.item,
                sourceText: $contentDraft,
                bridge: bridge,
                theme: theme
            )
        case .markdown, .plaintext:
            TextEditor(text: $contentDraft)
                .font(.body)
                .scrollContentBackground(.hidden)
                .background(Color(viewerHex: theme.tokens.bgPrimary))
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }
}

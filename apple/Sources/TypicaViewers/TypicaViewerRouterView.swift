import SwiftUI
import TypicaCore
import TypicaEditor

public struct TypicaViewerRouterView: View {
    let detail: WorkspaceItemDetail
    @Binding var contentDraft: String
    @Binding var selectionStart: Int
    @Binding var selectionLength: Int
    @Binding var scrollOffset: Double
    @Binding var isFocused: Bool
    let isFindPresented: Bool
    let findRevealToken: Int
    let bridge: TypicaWorkspaceBridge?
    let theme: WorkspaceTheme
    let keymapMode: KeymapMode
    let keymapOverridesJson: String?
    let onUpdateTags: (([String]) -> Void)?
    let onOpenLinkedItem: ((String) -> Void)?
    let onCommand: (String) -> Void

    public init(
        detail: WorkspaceItemDetail,
        contentDraft: Binding<String>,
        selectionStart: Binding<Int> = .constant(0),
        selectionLength: Binding<Int> = .constant(0),
        scrollOffset: Binding<Double> = .constant(0),
        isFocused: Binding<Bool> = .constant(false),
        isFindPresented: Bool = false,
        findRevealToken: Int = 0,
        bridge: TypicaWorkspaceBridge?,
        theme: WorkspaceTheme,
        keymapMode: KeymapMode = .default,
        keymapOverridesJson: String? = nil,
        onUpdateTags: (([String]) -> Void)? = nil,
        onOpenLinkedItem: ((String) -> Void)? = nil,
        onCommand: @escaping (String) -> Void = { _ in }
    ) {
        self.detail = detail
        self._contentDraft = contentDraft
        self._selectionStart = selectionStart
        self._selectionLength = selectionLength
        self._scrollOffset = scrollOffset
        self._isFocused = isFocused
        self.isFindPresented = isFindPresented
        self.findRevealToken = findRevealToken
        self.bridge = bridge
        self.theme = theme
        self.keymapMode = keymapMode
        self.keymapOverridesJson = keymapOverridesJson
        self.onUpdateTags = onUpdateTags
        self.onOpenLinkedItem = onOpenLinkedItem
        self.onCommand = onCommand
    }

    @ViewBuilder
    public var body: some View {
        switch detail.item.kind {
        case .json:
            JsonViewerView(
                itemId: detail.item.id,
                sourceText: $contentDraft,
                selectionStart: $selectionStart,
                selectionLength: $selectionLength,
                scrollOffset: $scrollOffset,
                isFocused: $isFocused,
                isFindPresented: isFindPresented,
                findRevealToken: findRevealToken,
                theme: theme,
                keymapMode: keymapMode,
                keymapOverridesJson: keymapOverridesJson,
                onCommand: onCommand
            )
        case .jsonl:
            JsonlViewerView(
                item: detail.item,
                sourceText: $contentDraft,
                selectionStart: $selectionStart,
                selectionLength: $selectionLength,
                scrollOffset: $scrollOffset,
                isFocused: $isFocused,
                isFindPresented: isFindPresented,
                findRevealToken: findRevealToken,
                bridge: bridge,
                theme: theme,
                keymapMode: keymapMode,
                keymapOverridesJson: keymapOverridesJson,
                onCommand: onCommand
            )
        case .xml:
            XmlViewerView(
                itemId: detail.item.id,
                sourceText: $contentDraft,
                selectionStart: $selectionStart,
                selectionLength: $selectionLength,
                scrollOffset: $scrollOffset,
                isFocused: $isFocused,
                isFindPresented: isFindPresented,
                findRevealToken: findRevealToken,
                mimeType: detail.item.mimeType,
                theme: theme,
                keymapMode: keymapMode,
                keymapOverridesJson: keymapOverridesJson,
                onCommand: onCommand
            )
        case .html:
            HtmlViewerView(
                itemId: detail.item.id,
                sourceText: $contentDraft,
                selectionStart: $selectionStart,
                selectionLength: $selectionLength,
                scrollOffset: $scrollOffset,
                isFocused: $isFocused,
                isFindPresented: isFindPresented,
                findRevealToken: findRevealToken,
                theme: theme,
                keymapMode: keymapMode,
                keymapOverridesJson: keymapOverridesJson,
                onCommand: onCommand
            )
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
            TypicaTextKit2View(
                itemId: detail.item.id,
                text: $contentDraft,
                selectionStart: $selectionStart,
                selectionLength: $selectionLength,
                scrollOffset: $scrollOffset,
                isFocused: $isFocused,
                theme: theme,
                keymapMode: keymapMode,
                keymapOverridesJson: keymapOverridesJson,
                isLivePreviewEnabled: detail.item.kind == .markdown,
                isEditable: true,
                revealActiveLineSyntax: detail.item.kind == .markdown,
                isMarkdown: detail.item.kind == .markdown,
                useReadableMeasure: true,
                useMonospaceFont: false,
                onCommand: onCommand
            )
            .background(Color(viewerHex: theme.tokens.bgPrimary))
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }
}

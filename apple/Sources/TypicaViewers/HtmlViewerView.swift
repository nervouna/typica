import SwiftUI
import TypicaCore
import TypicaEditor
import WebKit

public struct HtmlViewerView: View {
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
    @State private var viewModel = HtmlViewerViewModel()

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
            contentBody
        }
        .background(Color(viewerHex: theme.tokens.bgPrimary))
        .onAppear {
            if isFindPresented {
                revealSourceForFind()
            }
        }
        .onChange(of: findRevealToken) { _, newValue in
            if newValue > 0 {
                revealSourceForFind()
            }
        }
    }

    private func revealSourceForFind() {
        if viewModel.mode == .preview {
            viewModel.mode = .split
        }
    }

    private var toolbarBar: some View {
        HStack(spacing: 12) {
            Picker("Mode", selection: $viewModel.mode) {
                ForEach(HtmlViewerMode.allCases, id: \.self) { mode in
                    Text(mode.displayTitle).tag(mode)
                }
            }
            .pickerStyle(.segmented)
            .frame(maxWidth: 240)

            Toggle("JavaScript", isOn: $viewModel.javaScriptEnabled)
                .toggleStyle(.switch)

            Spacer()

            Label(
                viewModel.javaScriptEnabled ? "JS Enabled" : "Sandboxed (JS Off)",
                systemImage: viewModel.javaScriptEnabled ? "exclamationmark.shield" : "lock.shield"
            )
            .font(.caption.weight(.medium))
            .foregroundStyle(
                Color(viewerHex: viewModel.javaScriptEnabled ? theme.tokens.warning : theme.tokens.success)
            )
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(Color(viewerHex: theme.tokens.bgSecondary))
    }

    @ViewBuilder
    private var contentBody: some View {
        switch viewModel.mode {
        case .preview:
            previewPane
        case .source:
            sourcePane
        case .split:
            HSplitOrStack {
                sourcePane
                Divider()
                previewPane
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

    private var previewPane: some View {
        SandboxedWebView(
            html: sourceText,
            sandboxConfiguration: viewModel.sandboxConfiguration
        )
        .id(viewModel.javaScriptEnabled)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

#if canImport(AppKit)
import AppKit

public struct SandboxedWebView: NSViewRepresentable {
    let html: String
    let sandboxConfiguration: HtmlSandboxConfiguration

    public init(html: String, sandboxConfiguration: HtmlSandboxConfiguration) {
        self.html = html
        self.sandboxConfiguration = sandboxConfiguration
    }

    public func makeCoordinator() -> SandboxedWebViewCoordinator {
        SandboxedWebViewCoordinator(sandboxConfiguration: sandboxConfiguration)
    }

    public func makeNSView(context: Context) -> WKWebView {
        let webView = WKWebView(frame: .zero, configuration: sandboxConfiguration.makeWebViewConfiguration())
        webView.navigationDelegate = context.coordinator
        context.coordinator.loadIfNeeded(html: html, in: webView)
        return webView
    }

    public func updateNSView(_ nsView: WKWebView, context: Context) {
        context.coordinator.sandboxConfiguration = sandboxConfiguration
        context.coordinator.loadIfNeeded(html: html, in: nsView)
    }
}
#elseif canImport(UIKit)
import UIKit

public struct SandboxedWebView: UIViewRepresentable {
    let html: String
    let sandboxConfiguration: HtmlSandboxConfiguration

    public init(html: String, sandboxConfiguration: HtmlSandboxConfiguration) {
        self.html = html
        self.sandboxConfiguration = sandboxConfiguration
    }

    public func makeCoordinator() -> SandboxedWebViewCoordinator {
        SandboxedWebViewCoordinator(sandboxConfiguration: sandboxConfiguration)
    }

    public func makeUIView(context: Context) -> WKWebView {
        let webView = WKWebView(frame: .zero, configuration: sandboxConfiguration.makeWebViewConfiguration())
        webView.navigationDelegate = context.coordinator
        context.coordinator.loadIfNeeded(html: html, in: webView)
        return webView
    }

    public func updateUIView(_ uiView: WKWebView, context: Context) {
        context.coordinator.sandboxConfiguration = sandboxConfiguration
        context.coordinator.loadIfNeeded(html: html, in: uiView)
    }
}
#endif

@MainActor
public final class SandboxedWebViewCoordinator: NSObject, WKNavigationDelegate {
    var sandboxConfiguration: HtmlSandboxConfiguration
    private var lastLoadedHtml: String?

    init(sandboxConfiguration: HtmlSandboxConfiguration) {
        self.sandboxConfiguration = sandboxConfiguration
    }

    func loadIfNeeded(html: String, in webView: WKWebView) {
        if lastLoadedHtml == html {
            return
        }
        lastLoadedHtml = html
        webView.loadHTMLString(html, baseURL: nil)
    }

    public func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationAction: WKNavigationAction,
        preferences: WKWebpagePreferences,
        decisionHandler: @escaping @MainActor @Sendable (WKNavigationActionPolicy, WKWebpagePreferences) -> Void
    ) {
        preferences.allowsContentJavaScript = sandboxConfiguration.javaScriptEnabled
        if sandboxConfiguration.shouldAllowNavigation(
            url: navigationAction.request.url,
            navigationType: navigationAction.navigationType
        ) {
            decisionHandler(.allow, preferences)
        } else {
            decisionHandler(.cancel, preferences)
        }
    }
}

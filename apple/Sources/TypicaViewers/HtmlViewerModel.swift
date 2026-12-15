import Foundation
import Observation
import WebKit

public enum HtmlViewerMode: String, CaseIterable, Hashable, Sendable {
    case preview
    case source
    case split

    public var displayTitle: String {
        switch self {
        case .preview: return "Preview"
        case .source: return "Source"
        case .split: return "Split"
        }
    }
}

public struct HtmlSandboxConfiguration: Equatable, Sendable {
    public var javaScriptEnabled: Bool
    public var allowExternalNavigation: Bool

    public init(javaScriptEnabled: Bool = false, allowExternalNavigation: Bool = false) {
        self.javaScriptEnabled = javaScriptEnabled
        self.allowExternalNavigation = allowExternalNavigation
    }

    @MainActor
    public func makeWebViewConfiguration() -> WKWebViewConfiguration {
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        configuration.defaultWebpagePreferences.allowsContentJavaScript = javaScriptEnabled
        configuration.suppressesIncrementalRendering = false
        return configuration
    }

    public func shouldAllowNavigation(url: URL?, navigationType: WKNavigationType) -> Bool {
        if allowExternalNavigation {
            return true
        }
        guard let url else {
            return navigationType == .other
        }
        if url.absoluteString == "about:blank" && navigationType == .other {
            return true
        }
        if let scheme = url.scheme?.lowercased(), scheme == "about" || scheme == "data" {
            return navigationType == .other
        }
        return false
    }
}

@MainActor
@Observable
public final class HtmlViewerViewModel {
    public var mode: HtmlViewerMode = .preview
    public var javaScriptEnabled: Bool = false
    public var allowExternalNavigation: Bool = false

    public init(javaScriptEnabled: Bool = false, allowExternalNavigation: Bool = false) {
        self.javaScriptEnabled = javaScriptEnabled
        self.allowExternalNavigation = allowExternalNavigation
    }

    public var sandboxConfiguration: HtmlSandboxConfiguration {
        HtmlSandboxConfiguration(
            javaScriptEnabled: javaScriptEnabled,
            allowExternalNavigation: allowExternalNavigation
        )
    }

    public func makeWebViewConfiguration() -> WKWebViewConfiguration {
        sandboxConfiguration.makeWebViewConfiguration()
    }
}

import Foundation
import Observation
import WebKit

public enum LinkViewerMode: String, CaseIterable, Hashable, Sendable {
    case card
    case readerSnapshot
    case raw

    public var displayTitle: String {
        switch self {
        case .card: return "Card"
        case .readerSnapshot: return "Reader Snapshot"
        case .raw: return "Raw"
        }
    }
}

@MainActor
@Observable
public final class LinkViewerViewModel {
    public var mode: LinkViewerMode = .card
    public var urlString: String = ""
    public var finalUrlString: String?
    public var siteName: String = ""
    public var descriptionText: String = ""
    public var notesText: String = "" {
        didSet {
            extractedLinks = TypicaFormatEngine.extractLinks(content: notesText)
        }
    }
    public var tags: [String] = []
    public var snapshotHtml: String?
    public var snapshotMarkdown: String?
    public private(set) var extractedLinks: [ExtractedLinkItem] = []

    private var extraFields: [String: Any] = [:]

    public init() {}

    public var hasOfflineSnapshot: Bool {
        let htmlPresent = !(snapshotHtml?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ?? true)
        let mdPresent = !(snapshotMarkdown?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ?? true)
        return htmlPresent || mdPresent
    }

    public var openableURL: URL? {
        let candidate = (finalUrlString?.isEmpty == false ? finalUrlString : nil) ?? urlString
        let trimmed = candidate.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let url = URL(string: trimmed),
              let scheme = url.scheme?.lowercased(),
              scheme == "http" || scheme == "https" else {
            return nil
        }
        return url
    }

    public func load(contentInline: String, tags: [String]) {
        self.tags = tags
        extraFields = [:]

        let trimmed = contentInline.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.hasPrefix("{"),
           let data = trimmed.data(using: .utf8),
           let dict = try? JSONSerialization.jsonObject(with: data) as? [String: Any] {
            urlString = (dict["url"] as? String) ?? ""
            finalUrlString = dict["final_url"] as? String
            siteName = (dict["site_name"] as? String) ?? ""
            descriptionText = (dict["description"] as? String) ?? ""
            notesText = (dict["notes"] as? String) ?? ""
            snapshotHtml = dict["snapshot_html"] as? String
            snapshotMarkdown = dict["snapshot_markdown"] as? String

            let knownKeys: Set<String> = [
                "url", "final_url", "site_name", "description", "notes", "snapshot_html", "snapshot_markdown"
            ]
            for (key, value) in dict where !knownKeys.contains(key) {
                extraFields[key] = value
            }
        } else {
            let lines = contentInline.components(separatedBy: .newlines)
            if let firstLine = lines.first?.trimmingCharacters(in: .whitespacesAndNewlines),
               firstLine.lowercased().hasPrefix("http://") || firstLine.lowercased().hasPrefix("https://") {
                urlString = firstLine
                notesText = lines.dropFirst().joined(separator: "\n").trimmingCharacters(in: .newlines)
            } else {
                urlString = ""
                notesText = contentInline
            }
            finalUrlString = nil
            siteName = ""
            descriptionText = ""
            snapshotHtml = nil
            snapshotMarkdown = nil
        }
        extractedLinks = TypicaFormatEngine.extractLinks(content: notesText)
    }

    public func addTag(_ tag: String) {
        let trimmed = tag.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, !tags.contains(trimmed) else {
            return
        }
        tags.append(trimmed)
    }

    public func removeTag(_ tag: String) {
        tags.removeAll { $0 == tag }
    }

    public func serializedContentInline() -> String {
        var payload = extraFields
        payload["url"] = urlString
        if let finalUrlString, !finalUrlString.isEmpty {
            payload["final_url"] = finalUrlString
        }
        if !siteName.isEmpty {
            payload["site_name"] = siteName
        }
        if !descriptionText.isEmpty {
            payload["description"] = descriptionText
        }
        if !notesText.isEmpty {
            payload["notes"] = notesText
        }
        if let snapshotHtml, !snapshotHtml.isEmpty {
            payload["snapshot_html"] = snapshotHtml
        }
        if let snapshotMarkdown, !snapshotMarkdown.isEmpty {
            payload["snapshot_markdown"] = snapshotMarkdown
        }

        if let data = try? JSONSerialization.data(withJSONObject: payload, options: [.sortedKeys, .prettyPrinted]),
           let json = String(data: data, encoding: .utf8) {
            return json
        }
        return notesText
    }

    public func makeSnapshotWebViewConfiguration() -> WKWebViewConfiguration {
        HtmlSandboxConfiguration(javaScriptEnabled: false, allowExternalNavigation: false)
            .makeWebViewConfiguration()
    }
}

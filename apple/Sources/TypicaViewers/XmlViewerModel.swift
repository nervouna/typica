import Foundation
import Observation
import TypicaCore
import TypicaFFI
import WebKit

public enum XmlViewerMode: String, CaseIterable, Hashable, Sendable {
    case tree
    case source
    case svgPreview

    public var displayTitle: String {
        switch self {
        case .tree: return "Tree"
        case .source: return "Source"
        case .svgPreview: return "SVG Preview"
        }
    }
}

public struct XmlTreeNode: Identifiable, Hashable, Sendable {
    public let id: String
    public let tag: String
    public let attributes: [String: String]
    public let text: String
    public let children: [XmlTreeNode]?

    public init(
        id: String,
        tag: String,
        attributes: [String: String],
        text: String,
        children: [XmlTreeNode]?
    ) {
        self.id = id
        self.tag = tag
        self.attributes = attributes
        self.text = text
        self.children = children
    }
}

public struct XmlQueryResultNode: Identifiable, Hashable, Sendable {
    public let id: String
    public let tag: String
    public let attributes: [String: String]
    public let text: String
    public let childrenCount: UInt64

    public init(
        id: String,
        tag: String,
        attributes: [String: String],
        text: String,
        childrenCount: UInt64
    ) {
        self.id = id
        self.tag = tag
        self.attributes = attributes
        self.text = text
        self.childrenCount = childrenCount
    }
}

public enum XmlTreeBuilder {
    public static func build(from xmlText: String) throws -> XmlTreeNode {
        let trimmed = xmlText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            throw TypicaFormatError.format("Empty XML document")
        }
        _ = try TypicaFormatEngine.queryXmlNodes(input: trimmed, xpath: "/*")

        guard let data = trimmed.data(using: .utf8) else {
            throw TypicaFormatError.format("Invalid UTF-8 XML input")
        }

        let delegate = XmlTreeParserDelegate()
        let parser = XMLParser(data: data)
        parser.shouldProcessNamespaces = false
        parser.shouldReportNamespacePrefixes = false
        parser.shouldResolveExternalEntities = false
        parser.delegate = delegate

        if parser.parse(), let root = delegate.rootNode {
            return root
        }

        if let error = parser.parserError ?? delegate.error {
            throw TypicaFormatError.format(error.localizedDescription)
        }
        throw TypicaFormatError.format("Failed to parse XML tree")
    }
}

private final class MutableXmlElement {
    let id: String
    let tag: String
    let attributes: [String: String]
    var textBuffer: String = ""
    var children: [MutableXmlElement] = []

    init(id: String, tag: String, attributes: [String: String]) {
        self.id = id
        self.tag = tag
        self.attributes = attributes
    }

    func freeze() -> XmlTreeNode {
        let frozenChildren = children.isEmpty ? nil : children.map { $0.freeze() }
        return XmlTreeNode(
            id: id,
            tag: tag,
            attributes: attributes,
            text: textBuffer.trimmingCharacters(in: .whitespacesAndNewlines),
            children: frozenChildren
        )
    }
}

private final class XmlTreeParserDelegate: NSObject, XMLParserDelegate {
    private var stack: [MutableXmlElement] = []
    private(set) var rootNode: XmlTreeNode?
    private(set) var error: Error?

    func parser(
        _ parser: XMLParser,
        didStartElement elementName: String,
        namespaceURI: String?,
        qualifiedName qName: String?,
        attributes attributeDict: [String: String]
    ) {
        let parentPath = stack.last?.id ?? ""
        let siblingIndex = stack.last?.children.count ?? 0
        let nodePath = "\(parentPath)/\(elementName)[\(siblingIndex)]"
        let element = MutableXmlElement(
            id: nodePath,
            tag: elementName,
            attributes: attributeDict
        )
        stack.append(element)
    }

    func parser(_ parser: XMLParser, foundCharacters string: String) {
        guard let current = stack.last else {
            return
        }
        current.textBuffer.append(string)
    }

    func parser(_ parser: XMLParser, foundCDATA CDATABlock: Data) {
        guard let current = stack.last,
              let text = String(data: CDATABlock, encoding: .utf8) else {
            return
        }
        current.textBuffer.append(text)
    }

    func parser(
        _ parser: XMLParser,
        didEndElement elementName: String,
        namespaceURI: String?,
        qualifiedName qName: String?
    ) {
        guard let completed = stack.popLast() else {
            return
        }
        if let parent = stack.last {
            parent.children.append(completed)
        } else {
            rootNode = completed.freeze()
        }
    }

    func parser(_ parser: XMLParser, parseErrorOccurred parseError: Error) {
        error = parseError
    }
}

@MainActor
@Observable
public final class XmlViewerViewModel {
    public var mode: XmlViewerMode = .tree
    public private(set) var rootNode: XmlTreeNode?
    public private(set) var parseError: String?
    public var xpathQuery: String = "//*"
    public private(set) var xpathResults: [XmlQueryResultNode] = []
    public private(set) var xpathError: String?
    public var expandedNodeIds: Set<String> = []
    public private(set) var isSvg: Bool = false

    public init() {}

    public func load(text: String, mimeType: String = "application/xml") {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            rootNode = nil
            parseError = nil
            xpathResults = []
            xpathError = nil
            isSvg = mimeType.lowercased().contains("svg")
            return
        }

        do {
            let root = try XmlTreeBuilder.build(from: trimmed)
            rootNode = root
            parseError = nil
            isSvg = mimeType.lowercased().contains("svg") || root.tag.lowercased() == "svg"
            if !isSvg && mode == .svgPreview {
                mode = .tree
            }
            if expandedNodeIds.isEmpty {
                expandedNodeIds = [root.id]
            }
            evaluateXPath(on: trimmed)
        } catch {
            rootNode = nil
            parseError = error.localizedDescription
            xpathResults = []
            isSvg = mimeType.lowercased().contains("svg")
        }
    }

    public func evaluateXPath(on text: String) {
        let query = xpathQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !query.isEmpty else {
            xpathResults = []
            xpathError = nil
            return
        }
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            xpathResults = []
            xpathError = nil
            return
        }
        do {
            let nodes = try TypicaFormatEngine.queryXmlNodes(input: trimmed, xpath: query)
            xpathResults = nodes.enumerated().map { idx, node in
                XmlQueryResultNode(
                    id: "\(idx)-\(node.tag)",
                    tag: node.tag,
                    attributes: node.attributes,
                    text: node.text,
                    childrenCount: node.childrenCount
                )
            }
            xpathError = nil
        } catch {
            xpathResults = []
            xpathError = error.localizedDescription
        }
    }

    public func expandAll() {
        guard let rootNode else {
            return
        }
        var ids = Set<String>()
        func collect(_ node: XmlTreeNode) {
            if node.children != nil {
                ids.insert(node.id)
                for child in node.children ?? [] {
                    collect(child)
                }
            }
        }
        collect(rootNode)
        expandedNodeIds = ids
    }

    public func collapseAll() {
        if let rootNode {
            expandedNodeIds = [rootNode.id]
        } else {
            expandedNodeIds = []
        }
    }

    public func svgPreviewDocument(for rawSvg: String) -> String {
        let csp = "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src data:;\">"
        let style = "<style>html,body{margin:0;padding:16px;display:flex;align-items:center;justify-content:center;min-height:100vh;background:transparent;}svg{max-width:100%;max-height:85vh;height:auto;}</style>"
        return "<!DOCTYPE html><html><head>\(csp)\(style)</head><body>\(rawSvg)</body></html>"
    }

    public func makeSvgWebViewConfiguration() -> WKWebViewConfiguration {
        HtmlSandboxConfiguration(javaScriptEnabled: false, allowExternalNavigation: false)
            .makeWebViewConfiguration()
    }
}

import Foundation
import Observation
import TypicaCore

public enum StructuredViewerMode: String, CaseIterable, Hashable, Sendable {
    case tree
    case source
    case split

    public var displayTitle: String {
        switch self {
        case .tree: return "Tree"
        case .source: return "Source"
        case .split: return "Split"
        }
    }
}

public enum JsonValueKind: String, Hashable, Sendable {
    case object
    case array
    case string
    case number
    case bool
    case null
}

public struct JsonTreeNode: Identifiable, Hashable, Sendable {
    public let id: String
    public let key: String
    public let valueKind: JsonValueKind
    public let summary: String
    public let rawScalar: String?
    public let children: [JsonTreeNode]?

    public init(
        id: String,
        key: String,
        valueKind: JsonValueKind,
        summary: String,
        rawScalar: String? = nil,
        children: [JsonTreeNode]? = nil
    ) {
        self.id = id
        self.key = key
        self.valueKind = valueKind
        self.summary = summary
        self.rawScalar = rawScalar
        self.children = children
    }
}

public enum JsonTreeBuilder {
    public static func build(from jsonText: String) throws -> [JsonTreeNode] {
        let trimmed = jsonText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return []
        }
        try TypicaFormatEngine.validateJson(trimmed)
        guard let data = trimmed.data(using: .utf8) else {
            throw TypicaFormatError.format("Invalid UTF-8 JSON input")
        }
        let parsed = try JSONSerialization.jsonObject(with: data, options: [.fragmentsAllowed])
        return [buildNode(key: "$", path: "$", value: parsed)]
    }

    private static func buildNode(key: String, path: String, value: Any) -> JsonTreeNode {
        if let dict = value as? [String: Any] {
            let sortedKeys = dict.keys.sorted()
            let children = sortedKeys.map { childKey -> JsonTreeNode in
                let childPath = path == "$" ? "$.\(childKey)" : "\(path).\(childKey)"
                return buildNode(key: childKey, path: childPath, value: dict[childKey] as Any)
            }
            return JsonTreeNode(
                id: path,
                key: key,
                valueKind: .object,
                summary: "{\(children.count) \(children.count == 1 ? "key" : "keys")}",
                children: children
            )
        }

        if let array = value as? [Any] {
            let children = array.enumerated().map { idx, element in
                buildNode(key: "[\(idx)]", path: "\(path)[\(idx)]", value: element)
            }
            return JsonTreeNode(
                id: path,
                key: key,
                valueKind: .array,
                summary: "[\(children.count) \(children.count == 1 ? "item" : "items")]",
                children: children
            )
        }

        if let str = value as? String {
            return JsonTreeNode(
                id: path,
                key: key,
                valueKind: .string,
                summary: "\"\(str)\"",
                rawScalar: str,
                children: nil
            )
        }

        if let num = value as? NSNumber {
            if CFGetTypeID(num) == CFBooleanGetTypeID() {
                let boolStr = num.boolValue ? "true" : "false"
                return JsonTreeNode(
                    id: path,
                    key: key,
                    valueKind: .bool,
                    summary: boolStr,
                    rawScalar: boolStr,
                    children: nil
                )
            }
            let numStr = num.stringValue
            return JsonTreeNode(
                id: path,
                key: key,
                valueKind: .number,
                summary: numStr,
                rawScalar: numStr,
                children: nil
            )
        }

        return JsonTreeNode(
            id: path,
            key: key,
            valueKind: .null,
            summary: "null",
            rawScalar: "null",
            children: nil
        )
    }
}

@MainActor
@Observable
public final class JsonViewerViewModel {
    public var mode: StructuredViewerMode = .tree
    public private(set) var isValid: Bool = true
    public private(set) var validationError: String?
    public var jsonPathQuery: String = "$"
    public private(set) var jsonPathResult: String = ""
    public private(set) var jsonPathError: String?
    public private(set) var treeNodes: [JsonTreeNode] = []
    public var expandedNodeIds: Set<String> = ["$"]

    public init() {}

    public func load(text: String) {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            isValid = true
            validationError = nil
            treeNodes = []
            jsonPathResult = ""
            jsonPathError = nil
            return
        }

        do {
            treeNodes = try JsonTreeBuilder.build(from: text)
            isValid = true
            validationError = nil
            if expandedNodeIds.isEmpty {
                expandedNodeIds = ["$"]
            }
            evaluateQuery(on: text)
        } catch {
            isValid = false
            validationError = error.localizedDescription
            treeNodes = []
            jsonPathResult = ""
        }
    }

    public func formatSource(_ text: String, pretty: Bool) -> String? {
        do {
            let formatted = try TypicaFormatEngine.formatJson(text, pretty: pretty)
            isValid = true
            validationError = nil
            return formatted
        } catch {
            isValid = false
            validationError = error.localizedDescription
            return nil
        }
    }

    public func evaluateQuery(on text: String) {
        let path = jsonPathQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !path.isEmpty else {
            jsonPathResult = ""
            jsonPathError = nil
            return
        }
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            jsonPathResult = ""
            jsonPathError = nil
            return
        }
        do {
            let raw = try TypicaFormatEngine.evaluateJsonPath(text, path: path)
            jsonPathResult = (try? TypicaFormatEngine.formatJson(raw, pretty: true)) ?? raw
            jsonPathError = nil
        } catch {
            jsonPathResult = ""
            jsonPathError = error.localizedDescription
        }
    }

    public func toggleNode(_ id: String) {
        if expandedNodeIds.contains(id) {
            expandedNodeIds.remove(id)
        } else {
            expandedNodeIds.insert(id)
        }
    }

    public func expandAll() {
        var ids = Set<String>()
        func collect(_ nodes: [JsonTreeNode]) {
            for node in nodes {
                if node.children != nil {
                    ids.insert(node.id)
                    if let children = node.children {
                        collect(children)
                    }
                }
            }
        }
        collect(treeNodes)
        expandedNodeIds = ids
    }

    public func collapseAll() {
        expandedNodeIds = ["$"]
    }
}

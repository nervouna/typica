import Foundation
import SwiftUI
import TypicaCore
import TypicaFFI

public enum TypicaFormatError: Error, LocalizedError, Equatable, Sendable {
    case format(String)
    case invalidInput(String)
    case storage(String)
    case other(String)

    public var errorDescription: String? {
        switch self {
        case .format(let message),
             .invalidInput(let message),
             .storage(let message),
             .other(let message):
            return message
        }
    }

    init(ffiError: FfiError) {
        switch ffiError {
        case .Format(let message):
            self = .format(message)
        case .InvalidInput(let message):
            self = .invalidInput(message)
        case .Storage(let message):
            self = .storage(message)
        case .Crypto(let message),
             .Sync(let message),
             .Auth(let message),
             .NotFound(let message),
             .Conflict(let message),
             .VaultLocked(let message):
            self = .other(message)
        }
    }
}

public enum TypicaFormatEngine {
    public static func validateJson(_ input: String) throws {
        do {
            try TypicaFFI.validateJson(input: input)
        } catch let error as FfiError {
            throw TypicaFormatError(ffiError: error)
        }
    }

    public static func formatJson(_ input: String, pretty: Bool) throws -> String {
        do {
            return try TypicaFFI.formatJson(input: input, pretty: pretty)
        } catch let error as FfiError {
            throw TypicaFormatError(ffiError: error)
        }
    }

    public static func evaluateJsonPath(_ input: String, path: String) throws -> String {
        do {
            return try TypicaFFI.evaluateJsonpathJson(input: input, path: path)
        } catch let error as FfiError {
            throw TypicaFormatError(ffiError: error)
        }
    }

    public static func applyJsonPatch(_ input: String, patchJson: String) throws -> String {
        do {
            return try TypicaFFI.applyJsonPatchJson(input: input, patchJson: patchJson)
        } catch let error as FfiError {
            throw TypicaFormatError(ffiError: error)
        }
    }

    public static func queryJsonlText(
        input: String,
        filterField: String?,
        filterOp: String?,
        filterValue: String?,
        fields: [String],
        offset: UInt64,
        limit: UInt64
    ) throws -> FfiJsonlViewport {
        do {
            return try TypicaFFI.queryJsonlText(
                input: input,
                filterField: filterField,
                filterOp: filterOp,
                filterValue: filterValue,
                fields: fields,
                offset: offset,
                limit: limit
            )
        } catch let error as FfiError {
            throw TypicaFormatError(ffiError: error)
        }
    }

    public static func queryJsonlViewportFromFile(
        path: String,
        offset: UInt64,
        limit: UInt64,
        fields: [String]
    ) throws -> FfiJsonlViewport {
        do {
            return try TypicaFFI.queryJsonlViewportFromFile(
                path: path,
                offset: offset,
                limit: limit,
                fields: fields
            )
        } catch let error as FfiError {
            throw TypicaFormatError(ffiError: error)
        }
    }

    public static func sniffJsonlSchemaFromFile(
        path: String,
        sampleLimit: UInt32
    ) throws -> [FfiJsonlSchemaField] {
        do {
            return try TypicaFFI.sniffJsonlSchemaFromFile(
                path: path,
                sampleLimit: sampleLimit
            )
        } catch let error as FfiError {
            throw TypicaFormatError(ffiError: error)
        }
    }

    public static func queryXmlNodes(input: String, xpath: String) throws -> [FfiXmlNode] {
        do {
            return try TypicaFFI.queryXmlNodes(input: input, xpath: xpath)
        } catch let error as FfiError {
            throw TypicaFormatError(ffiError: error)
        }
    }

    public static func extractLinks(content: String) -> [ExtractedLinkItem] {
        TypicaFFI.extractLinks(content: content).map { link in
            ExtractedLinkItem(
                targetId: link.targetId,
                isEmbed: link.linkType == .embed,
                contextSnippet: link.contextSnippet
            )
        }
    }
}

public struct ExtractedLinkItem: Identifiable, Hashable, Sendable {
    public var id: String { "\(isEmbed ? "embed" : "ref"):\(targetId)" }
    public let targetId: String
    public let isEmbed: Bool
    public let contextSnippet: String

    public init(targetId: String, isEmbed: Bool, contextSnippet: String) {
        self.targetId = targetId
        self.isEmbed = isEmbed
        self.contextSnippet = contextSnippet
    }
}

extension Color {
    init(viewerHex hex: String) {
        let cleaned = hex.trimmingCharacters(in: CharacterSet.alphanumerics.inverted)
        var value: UInt64 = 0
        Scanner(string: cleaned).scanHexInt64(&value)

        let r, g, b, a: Double
        switch cleaned.count {
        case 3:
            r = Double((value >> 8) & 0xF) / 15.0
            g = Double((value >> 4) & 0xF) / 15.0
            b = Double(value & 0xF) / 15.0
            a = 1.0
        case 6:
            r = Double((value >> 16) & 0xFF) / 255.0
            g = Double((value >> 8) & 0xFF) / 255.0
            b = Double(value & 0xFF) / 255.0
            a = 1.0
        case 8:
            r = Double((value >> 24) & 0xFF) / 255.0
            g = Double((value >> 16) & 0xFF) / 255.0
            b = Double((value >> 8) & 0xFF) / 255.0
            a = Double(value & 0xFF) / 255.0
        default:
            r = 0.5
            g = 0.5
            b = 0.5
            a = 1.0
        }
        self.init(.sRGB, red: r, green: g, blue: b, opacity: a)
    }
}

import Foundation
import TypicaFFI

public enum MarkdownSpanRole: Equatable, Hashable, Sendable {
    case heading(level: UInt8)
    case strong
    case emphasis
    case strongEmphasis
    case strikethrough
    case inlineCode
    case fencedCode(language: String?)
    case codeBody
    case link(url: String?)
    case image
    case wikiLink
    case embed
    case typicaUri
    case autolink
    case blockquote
    case callout
    case table
    case tableRow
    case tableCell
    case inlineMath
    case blockMath
    case thematicBreak
    case listItem
    case other(String)

    public init(ffiSpan: FfiMarkdownSpan) {
        let tag = ffiSpan.kindTag
        switch tag {
        case "heading":
            self = .heading(level: ffiSpan.headingLevel ?? 1)
        case "strong":
            self = .strong
        case "emphasis":
            self = .emphasis
        case "strong_emphasis":
            self = .strongEmphasis
        case "strikethrough":
            self = .strikethrough
        case "inline_code":
            self = .inlineCode
        case "fenced_code":
            self = .fencedCode(language: ffiSpan.codeLanguage)
        case "code_body":
            self = .codeBody
        case "link":
            self = .link(url: ffiSpan.linkUrl)
        case "Blockquote":
            self = .blockquote
        case "InlineMath":
            self = .inlineMath
        case "BlockMath":
            self = .blockMath
        case "ThematicBreak":
            self = .thematicBreak
        default:
            if tag.hasPrefix("Image") {
                self = .image
            } else if tag.hasPrefix("WikiLink") {
                self = .wikiLink
            } else if tag.hasPrefix("Embed") {
                self = .embed
            } else if tag.hasPrefix("TypicaUri") {
                self = .typicaUri
            } else if tag.hasPrefix("Autolink") {
                self = .autolink
            } else if tag.hasPrefix("Callout") {
                self = .callout
            } else if tag.hasPrefix("TableRow") {
                self = .tableRow
            } else if tag.hasPrefix("TableCell") {
                self = .tableCell
            } else if tag.hasPrefix("Table") {
                self = .table
            } else if tag.hasPrefix("ListItem") {
                self = .listItem
            } else {
                self = .other(tag)
            }
        }
    }

    public var rawIdentifier: String {
        switch self {
        case .heading(let level): return "heading.\(level)"
        case .strong: return "strong"
        case .emphasis: return "emphasis"
        case .strongEmphasis: return "strong_emphasis"
        case .strikethrough: return "strikethrough"
        case .inlineCode: return "inline_code"
        case .fencedCode: return "fenced_code"
        case .codeBody: return "code_body"
        case .link: return "link"
        case .image: return "image"
        case .wikiLink: return "wiki_link"
        case .embed: return "embed"
        case .typicaUri: return "typica_uri"
        case .autolink: return "autolink"
        case .blockquote: return "blockquote"
        case .callout: return "callout"
        case .table: return "table"
        case .tableRow: return "table_row"
        case .tableCell: return "table_cell"
        case .inlineMath: return "inline_math"
        case .blockMath: return "block_math"
        case .thematicBreak: return "thematic_break"
        case .listItem: return "list_item"
        case .other(let raw): return raw
        }
    }
}

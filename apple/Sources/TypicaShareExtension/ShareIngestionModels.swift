import Foundation
import TypicaCore
import UniformTypeIdentifiers

public enum ShareIngestionPayload: Equatable, Sendable {
    case url(URL, title: String?, notes: String?)
    case markdown(String, title: String?)
    case text(String, title: String?)
    case image(data: Data, filename: String, mimeType: String, caption: String?)
    case audio(data: Data, filename: String, mimeType: String, notes: String?)
    case video(data: Data, filename: String, mimeType: String, notes: String?)
    case file(data: Data, filename: String, mimeType: String, notes: String?)

    public var defaultTitle: String {
        switch self {
        case .url(let url, let title, _):
            if let title, !title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                return title
            }
            return url.host ?? url.absoluteString
        case .markdown(let body, let title):
            if let title, !title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                return title
            }
            return Self.firstNonEmptyLine(in: body, fallback: "Shared Markdown")
        case .text(let body, let title):
            if let title, !title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                return title
            }
            return Self.firstNonEmptyLine(in: body, fallback: "Shared Note")
        case .image(_, let filename, _, _):
            return filename.isEmpty ? "Shared Image" : filename
        case .audio(_, let filename, _, _):
            return filename.isEmpty ? "Shared Audio" : filename
        case .video(_, let filename, _, _):
            return filename.isEmpty ? "Shared Video" : filename
        case .file(_, let filename, _, _):
            return filename.isEmpty ? "Shared File" : filename
        }
    }

    public var previewKind: ItemKind {
        switch self {
        case .url: return .link
        case .markdown: return .markdown
        case .text: return .plaintext
        case .image: return .image
        case .audio: return .audio
        case .video: return .video
        case .file(_, let filename, let mimeType, _):
            return SharePayloadClassifier.classifyKind(
                utType: UTType(mimeType: mimeType),
                filename: filename
            )
        }
    }

    private static func firstNonEmptyLine(in text: String, fallback: String) -> String {
        let line = text
            .components(separatedBy: .newlines)
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .first { !$0.isEmpty }?
            .trimmingCharacters(in: CharacterSet(charactersIn: "# "))
        if let line, !line.isEmpty {
            return String(line.prefix(80))
        }
        return fallback
    }
}

public struct StagedShareBlobDescriptor: Codable, Equatable, Sendable {
    public let sha256: String
    public let mimeType: String
    public let byteSize: Int
    public let relativePath: String
    public let filename: String
    public let itemId: String
    public let createdAtMs: Int64

    public init(
        sha256: String,
        mimeType: String,
        byteSize: Int,
        relativePath: String,
        filename: String,
        itemId: String,
        createdAtMs: Int64
    ) {
        self.sha256 = sha256
        self.mimeType = mimeType
        self.byteSize = byteSize
        self.relativePath = relativePath
        self.filename = filename
        self.itemId = itemId
        self.createdAtMs = createdAtMs
    }
}

public struct ShareIngestionResult: Sendable {
    public let item: WorkspaceItemDetail
    public let stagedBlob: StagedShareBlobDescriptor?
    public let elapsedMilliseconds: Double
    public let outboxPendingCount: UInt64
    public let uploadStagingError: String?

    public init(
        item: WorkspaceItemDetail,
        stagedBlob: StagedShareBlobDescriptor?,
        elapsedMilliseconds: Double,
        outboxPendingCount: UInt64,
        uploadStagingError: String? = nil
    ) {
        self.item = item
        self.stagedBlob = stagedBlob
        self.elapsedMilliseconds = elapsedMilliseconds
        self.outboxPendingCount = outboxPendingCount
        self.uploadStagingError = uploadStagingError
    }
}

public enum SharePayloadClassifier {
    private static let markdownUTType = UTType("net.daringfireball.markdown")
    private static let jsonlExtensionSet: Set<String> = ["jsonl", "ndjson"]

    public static func classifyKind(utType: UTType?, filename: String?) -> ItemKind {
        let ext = filename.map { URL(fileURLWithPath: $0).pathExtension.lowercased() } ?? ""
        if ext == "md" || ext == "markdown" {
            return .markdown
        }
        if jsonlExtensionSet.contains(ext) {
            return .jsonl
        }
        if ext == "json" {
            return .json
        }
        if ext == "xml" || ext == "svg" {
            return .xml
        }
        if ext == "html" || ext == "htm" {
            return .html
        }
        if ext == "txt" {
            return .plaintext
        }

        if let utType {
            if let mdType = markdownUTType, utType.conforms(to: mdType) {
                return .markdown
            }
            if utType.conforms(to: .url) && !utType.conforms(to: .fileURL) {
                return .link
            }
            if utType.conforms(to: .image) {
                return .image
            }
            if utType.conforms(to: .audio) {
                return .audio
            }
            if utType.conforms(to: .movie) || utType.conforms(to: .video) {
                return .video
            }
            if utType.conforms(to: .json) {
                return .json
            }
            if utType.conforms(to: .xml) {
                return .xml
            }
            if utType.conforms(to: .html) {
                return .html
            }
            if utType.conforms(to: .plainText) {
                return .plaintext
            }
        }

        switch ext {
        case "png", "jpg", "jpeg", "webp", "heic", "gif":
            return .image
        case "m4a", "mp3", "wav", "ogg", "aac":
            return .audio
        case "mp4", "mov", "webm":
            return .video
        default:
            return .file
        }
    }

    public static func defaultMimeType(for utType: UTType?, filename: String?, kind: ItemKind) -> String {
        if let mime = utType?.preferredMIMEType, !mime.isEmpty {
            return mime
        }
        let ext = filename.map { URL(fileURLWithPath: $0).pathExtension.lowercased() } ?? ""
        if let extType = UTType(filenameExtension: ext), let mime = extType.preferredMIMEType {
            return mime
        }
        switch kind {
        case .markdown: return "text/markdown"
        case .plaintext: return "text/plain"
        case .link: return "application/vnd.typica.link+json"
        case .html: return "text/html"
        case .json: return "application/json"
        case .jsonl: return "application/x-ndjson"
        case .xml: return "application/xml"
        case .image: return "image/png"
        case .audio: return "audio/m4a"
        case .video: return "video/mp4"
        case .file: return "application/octet-stream"
        }
    }
}

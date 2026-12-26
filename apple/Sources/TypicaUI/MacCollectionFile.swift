#if os(macOS)
import Foundation
import ImageIO
import TypicaCore
import TypicaShareExtension
import UniformTypeIdentifiers

struct MacCollectionFile: Sendable {
    let payload: ShareIngestionPayload
    let filename: String
    let byteSize: Int
    let type: UTType?
    let kind: ItemKind
    let allowsNotes: Bool
    let thumbnail: CGImage?

    init?(payload: ShareIngestionPayload) {
        let data: Data
        let mimeType: String
        switch payload {
        case .image(let bytes, let name, let mime, _),
             .audio(let bytes, let name, let mime, _),
             .video(let bytes, let name, let mime, _),
             .file(let bytes, let name, let mime, _):
            data = bytes
            filename = name
            mimeType = mime
        default:
            return nil
        }

        self.payload = payload
        byteSize = data.count
        let pathExtension = URL(fileURLWithPath: filename).pathExtension
        type = UTType(filenameExtension: pathExtension) ?? UTType(mimeType: mimeType)
        kind = payload.previewKind
        if case .file = payload {
            allowsNotes = !Self.isInlineText(data, kind: kind)
        } else {
            allowsNotes = true
        }
        if kind == .image {
            thumbnail = Self.makeThumbnail(data)
        } else {
            thumbnail = nil
        }
    }

    func payloadForSave(notes: String) -> ShareIngestionPayload {
        let note = allowsNotes && !notes.isEmpty ? notes : nil
        switch payload {
        case .image(let data, let filename, let mimeType, _):
            return .image(data: data, filename: filename, mimeType: mimeType, caption: note)
        case .audio(let data, let filename, let mimeType, _):
            return .audio(data: data, filename: filename, mimeType: mimeType, notes: note)
        case .video(let data, let filename, let mimeType, _):
            return .video(data: data, filename: filename, mimeType: mimeType, notes: note)
        case .file(let data, let filename, let mimeType, _):
            return .file(data: data, filename: filename, mimeType: mimeType, notes: note)
        default:
            return payload
        }
    }

    private static func isInlineText(_ data: Data, kind: ItemKind) -> Bool {
        switch kind {
        case .json, .jsonl, .xml, .html, .markdown, .plaintext:
            return data.count <= 256 * 1024 && String(data: data, encoding: .utf8) != nil
        default:
            return false
        }
    }

    private static func makeThumbnail(_ data: Data) -> CGImage? {
        let sourceOptions = [kCGImageSourceShouldCache: false] as CFDictionary
        guard let source = CGImageSourceCreateWithData(data as CFData, sourceOptions) else { return nil }
        let thumbnailOptions = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: 320
        ] as CFDictionary
        return CGImageSourceCreateThumbnailAtIndex(source, 0, thumbnailOptions)
    }
}

func macCollectionText(_ key: String) -> String {
    Bundle.main.localizedString(forKey: key, value: key, table: "Collection")
}

func macCollectionText(_ key: String, detail: String) -> String {
    String.localizedStringWithFormat(macCollectionText(key), detail)
}
#endif

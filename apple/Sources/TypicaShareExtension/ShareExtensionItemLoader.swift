import Foundation
import TypicaCore
import UniformTypeIdentifiers

@MainActor
public enum ShareExtensionItemLoader {
    public static func loadPayloads(from context: NSExtensionContext?) async -> [ShareIngestionPayload] {
        guard let inputItems = context?.inputItems as? [NSExtensionItem] else {
            return []
        }
        return await loadPayloads(from: inputItems)
    }

    public static func loadPayloads(from items: [NSExtensionItem]) async -> [ShareIngestionPayload] {
        var payloads: [ShareIngestionPayload] = []
        for item in items {
            let titleHint = item.attributedTitle?.string
            let bodyHint = item.attributedContentText?.string
            guard let providers = item.attachments else {
                if let bodyHint, !bodyHint.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    payloads.append(.text(bodyHint, title: titleHint))
                }
                continue
            }
            for provider in providers {
                if let loaded = await loadPayload(from: provider, titleHint: titleHint, bodyHint: bodyHint) {
                    payloads.append(loaded)
                }
            }
        }
        return payloads
    }

    private static func loadPayload(
        from provider: NSItemProvider,
        titleHint: String?,
        bodyHint: String?
    ) async -> ShareIngestionPayload? {
        if provider.hasItemConformingToTypeIdentifier(UTType.image.identifier) {
            if let loaded = await loadBinaryPayload(provider: provider, fallbackType: .image, defaultFilename: "image.png") {
                return .image(data: loaded.data, filename: loaded.filename, mimeType: loaded.mimeType, caption: bodyHint)
            }
        }

        if provider.hasItemConformingToTypeIdentifier(UTType.movie.identifier)
            || provider.hasItemConformingToTypeIdentifier(UTType.video.identifier) {
            let fallbackType: UTType = provider.hasItemConformingToTypeIdentifier(UTType.movie.identifier) ? .movie : .video
            if let loaded = await loadBinaryPayload(provider: provider, fallbackType: fallbackType, defaultFilename: "video.mp4") {
                return .video(data: loaded.data, filename: loaded.filename, mimeType: loaded.mimeType, notes: bodyHint)
            }
        }

        if provider.hasItemConformingToTypeIdentifier(UTType.audio.identifier) {
            if let loaded = await loadBinaryPayload(provider: provider, fallbackType: .audio, defaultFilename: "audio.m4a") {
                return .audio(data: loaded.data, filename: loaded.filename, mimeType: loaded.mimeType, notes: bodyHint)
            }
        }

        if let mdType = UTType("net.daringfireball.markdown"),
           provider.hasItemConformingToTypeIdentifier(mdType.identifier) {
            if let loaded = await loadBinaryPayload(provider: provider, fallbackType: mdType, defaultFilename: "shared.md"),
               let text = String(data: loaded.data, encoding: .utf8) {
                return .markdown(text, title: titleHint ?? loaded.filename)
            }
        }

        if provider.hasItemConformingToTypeIdentifier(UTType.url.identifier),
           !provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) {
            var skipURLForMultilineText = false
            if provider.hasItemConformingToTypeIdentifier(UTType.plainText.identifier),
               let plainText = await loadText(from: provider, typeIdentifier: UTType.plainText.identifier) {
                let trimmed = plainText.trimmingCharacters(in: .whitespacesAndNewlines)
                if trimmed.contains(where: \.isWhitespace) {
                    skipURLForMultilineText = true
                }
            }
            if !skipURLForMultilineText,
               let url = await loadURL(from: provider, typeIdentifier: UTType.url.identifier),
               url.scheme?.lowercased() == "http" || url.scheme?.lowercased() == "https" {
                return .url(url, title: titleHint, notes: bodyHint)
            }
        }

        if provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) {
            if let loaded = await loadFileURLPayload(provider: provider) {
                return classifyBinaryOrTextFile(
                    data: loaded.data,
                    filename: loaded.filename,
                    utType: loaded.utType,
                    notes: bodyHint
                )
            }
        }

        if provider.hasItemConformingToTypeIdentifier(UTType.plainText.identifier) {
            if let text = await loadText(from: provider, typeIdentifier: UTType.plainText.identifier) {
                let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
                if let url = URL(string: trimmed),
                   let scheme = url.scheme?.lowercased(),
                   (scheme == "http" || scheme == "https"),
                   !trimmed.contains(where: \.isWhitespace) {
                    return .url(url, title: titleHint, notes: bodyHint)
                }
                return .text(text, title: titleHint)
            }
        }

        if provider.hasItemConformingToTypeIdentifier(UTType.data.identifier) {
            if let loaded = await loadBinaryPayload(provider: provider, fallbackType: .data, defaultFilename: "shared.bin") {
                return classifyBinaryOrTextFile(
                    data: loaded.data,
                    filename: loaded.filename,
                    utType: loaded.utType,
                    notes: bodyHint
                )
            }
        }

        return nil
    }

    private static func classifyBinaryOrTextFile(
        data: Data,
        filename: String,
        utType: UTType?,
        notes: String?
    ) -> ShareIngestionPayload {
        let kind = SharePayloadClassifier.classifyKind(utType: utType, filename: filename)
        let mimeType = SharePayloadClassifier.defaultMimeType(for: utType, filename: filename, kind: kind)
        switch kind {
        case .markdown:
            if let text = String(data: data, encoding: .utf8) {
                return .markdown(text, title: filename)
            }
            return .file(data: data, filename: filename, mimeType: mimeType, notes: notes)
        case .plaintext:
            if let text = String(data: data, encoding: .utf8) {
                return .text(text, title: filename)
            }
            return .file(data: data, filename: filename, mimeType: mimeType, notes: notes)
        case .image:
            return .image(data: data, filename: filename, mimeType: mimeType, caption: notes)
        case .audio:
            return .audio(data: data, filename: filename, mimeType: mimeType, notes: notes)
        case .video:
            return .video(data: data, filename: filename, mimeType: mimeType, notes: notes)
        default:
            return .file(data: data, filename: filename, mimeType: mimeType, notes: notes)
        }
    }

    private static func loadURL(from provider: NSItemProvider, typeIdentifier: String) async -> URL? {
        await withCheckedContinuation { continuation in
            provider.loadItem(forTypeIdentifier: typeIdentifier, options: nil) { item, _ in
                let candidate: URL?
                if let url = item as? URL {
                    candidate = url
                } else if let str = item as? String {
                    let trimmed = str.trimmingCharacters(in: .whitespacesAndNewlines)
                    candidate = trimmed.contains(where: \.isWhitespace) ? nil : URL(string: trimmed)
                } else if let data = item as? Data,
                          let str = String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines),
                          !str.contains(where: \.isWhitespace) {
                    candidate = URL(dataRepresentation: Data(str.utf8), relativeTo: nil)
                } else {
                    candidate = nil
                }
                continuation.resume(returning: candidate)
            }
        }
    }

    private static func loadText(from provider: NSItemProvider, typeIdentifier: String) async -> String? {
        await withCheckedContinuation { continuation in
            provider.loadItem(forTypeIdentifier: typeIdentifier, options: nil) { item, _ in
                if let str = item as? String {
                    continuation.resume(returning: str)
                } else if let attr = item as? NSAttributedString {
                    continuation.resume(returning: attr.string)
                } else if let data = item as? Data, let str = String(data: data, encoding: .utf8) {
                    continuation.resume(returning: str)
                } else {
                    continuation.resume(returning: nil)
                }
            }
        }
    }

    private static func loadFileURLPayload(
        provider: NSItemProvider
    ) async -> (data: Data, filename: String, utType: UTType?)? {
        let bestType = provider.registeredTypeIdentifiers.compactMap { UTType($0) }.first
        return await withCheckedContinuation { continuation in
            provider.loadFileRepresentation(forTypeIdentifier: UTType.item.identifier) { url, _ in
                guard let url, let data = try? Data(contentsOf: url) else {
                    continuation.resume(returning: nil)
                    return
                }
                let ext = url.pathExtension
                let resolvedType = UTType(filenameExtension: ext) ?? bestType
                continuation.resume(returning: (data, url.lastPathComponent, resolvedType))
            }
        }
    }

    private static func loadBinaryPayload(
        provider: NSItemProvider,
        fallbackType: UTType,
        defaultFilename: String
    ) async -> (data: Data, filename: String, mimeType: String, utType: UTType)? {
        let registered = provider.registeredTypeIdentifiers
            .compactMap { UTType($0) }
            .first { $0.conforms(to: fallbackType) } ?? fallbackType
        let suggestedName = provider.suggestedName

        return await withCheckedContinuation { continuation in
            provider.loadDataRepresentation(forTypeIdentifier: registered.identifier) { data, _ in
                guard let data else {
                    continuation.resume(returning: nil)
                    return
                }
                let ext = registered.preferredFilenameExtension ?? URL(fileURLWithPath: defaultFilename).pathExtension
                let baseName = suggestedName ?? URL(fileURLWithPath: defaultFilename).deletingPathExtension().lastPathComponent
                let filename = ext.isEmpty ? baseName : "\(baseName).\(ext)"
                let mimeType = registered.preferredMIMEType ?? "application/octet-stream"
                continuation.resume(returning: (data, filename, mimeType, registered))
            }
        }
    }
}

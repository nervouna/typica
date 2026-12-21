#if os(macOS)
import Foundation
import Observation
import TypicaCore
import TypicaShareExtension
import UniformTypeIdentifiers

@MainActor
@Observable
public final class MacCollectionSession: Identifiable {
    enum Source: Hashable {
        case link
        case file
    }

    enum Destination: Hashable {
        case unspecified
        case root
        case folder(String)
    }

    var source: Source = .link
    var link = ""
    var title = ""
    var destination: Destination
    var tags = ""
    private(set) var filePayload: ShareIngestionPayload?
    private(set) var fileError: String?
    private(set) var isReadingFile = false
    var isSaving = false
    var isSaved = false

    var folderId: String? {
        if case .folder(let id) = destination { return id }
        return nil
    }

    init(destination: Destination) {
        self.destination = destination
    }

    func isCurrent(store: TypicaWorkspaceStore, layout: WorkspaceLayoutState) -> Bool {
        !store.isAppLocked && layout.collectionSession === self
    }

    func loadFile(
        _ url: URL,
        store: TypicaWorkspaceStore,
        layout: WorkspaceLayoutState,
        loader: @MainActor (URL) async throws -> ShareIngestionPayload = MacCollectionSession.readFile
    ) async {
        guard isCurrent(store: store, layout: layout), !Task.isCancelled else { return }
        filePayload = nil
        fileError = nil
        isReadingFile = true
        defer { isReadingFile = false }

        do {
            let payload = try await loader(url)
            guard isCurrent(store: store, layout: layout), !Task.isCancelled else { return }
            filePayload = payload
        } catch {
            guard isCurrent(store: store, layout: layout), !Task.isCancelled else { return }
            fileError = error.localizedDescription
        }
    }

    func payloadForSave() throws -> ShareIngestionPayload {
        switch source {
        case .link:
            let trimmed = link.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.contains(where: \.isWhitespace),
                  let url = URL(string: trimmed, encodingInvalidCharacters: false),
                  let scheme = url.scheme?.lowercased(), ["http", "https"].contains(scheme),
                  let host = url.host, !host.isEmpty else {
                throw WorkspaceError.invalidInput("Enter a valid HTTP or HTTPS link.")
            }
            return .url(url, title: nil, notes: nil)
        case .file:
            guard let filePayload, !isReadingFile else {
                throw WorkspaceError.invalidInput("Choose a readable file.")
            }
            return filePayload
        }
    }

    private nonisolated static func readFile(_ url: URL) async throws -> ShareIngestionPayload {
        let task = Task.detached(priority: .userInitiated) { () throws -> ShareIngestionPayload in
            let accessed = url.startAccessingSecurityScopedResource()
            defer {
                if accessed { url.stopAccessingSecurityScopedResource() }
            }

            let maxBytes = 128 * 1024 * 1024
            let values = try url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey, .contentTypeKey])
            guard values.isRegularFile == true else {
                throw WorkspaceError.invalidInput("Choose a regular file.")
            }
            guard (values.fileSize ?? 0) <= maxBytes else {
                throw WorkspaceError.invalidInput("Choose a file no larger than 128 MB.")
            }

            let handle = try FileHandle(forReadingFrom: url)
            defer { try? handle.close() }
            var data = Data()
            while true {
                try Task.checkCancellation()
                let readSize = min(1024 * 1024, maxBytes + 1 - data.count)
                guard let chunk = try handle.read(upToCount: readSize), !chunk.isEmpty else { break }
                data.append(chunk)
                guard data.count <= maxBytes else {
                    throw WorkspaceError.invalidInput("Choose a file no larger than 128 MB.")
                }
            }

            let filename = url.lastPathComponent
            let type = values.contentType ?? UTType(filenameExtension: url.pathExtension)
            let kind = SharePayloadClassifier.classifyKind(utType: type, filename: filename)
            let mime = SharePayloadClassifier.defaultMimeType(for: type, filename: filename, kind: kind)
            switch kind {
            case .image: return .image(data: data, filename: filename, mimeType: mime, caption: nil)
            case .audio: return .audio(data: data, filename: filename, mimeType: mime, notes: nil)
            case .video: return .video(data: data, filename: filename, mimeType: mime, notes: nil)
            default: return .file(data: data, filename: filename, mimeType: mime, notes: nil)
            }
        }
        return try await withTaskCancellationHandler {
            try await task.value
        } onCancel: {
            task.cancel()
        }
    }
}
#endif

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

    struct FileRead: Equatable {
        let id = UUID()
        let url: URL
    }

    var source: Source = .link {
        didSet {
            guard source != oldValue else { return }
            sourceRevision = UUID()
            filePicker = nil
            fileRead = nil
            fileError = nil
        }
    }
    var link = ""
    var title = ""
    var destination: Destination
    var tags = ""
    var linkNotes = ""
    var fileNotes = ""
    private(set) var sourceRevision = UUID()
    private var filePicker: UUID?
    private(set) var fileRead: FileRead?
    private(set) var confirmedFile: MacCollectionFile?
    private(set) var fileError: String?
    var isSaving = false
    var isSaved = false

    var isReadingFile: Bool { fileRead != nil }
    var filePayload: ShareIngestionPayload? { confirmedFile?.payload }

    var folderId: String? {
        if case .folder(let id) = destination { return id }
        return nil
    }

    var linkHost: String? { validatedLink?.host(percentEncoded: true) }

    var tagNames: [String] {
        tags.split { $0 == "," || $0 == "，" }
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
    }

    private var validatedLink: URL? {
        let trimmed = link.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.contains(where: \.isWhitespace),
              let url = URL(string: trimmed, encodingInvalidCharacters: false),
              let scheme = url.scheme?.lowercased(), ["http", "https"].contains(scheme),
              let host = url.host(percentEncoded: true), !host.isEmpty,
              host.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || ".-_:[]".contains($0)) }) else {
            return nil
        }
        return url
    }

    init(destination: Destination) {
        self.destination = destination
    }

    func isCurrent(store: TypicaWorkspaceStore, layout: WorkspaceLayoutState) -> Bool {
        !store.isAppLocked && layout.collectionSession === self
    }

    func beginFilePicker(store: TypicaWorkspaceStore, layout: WorkspaceLayoutState) -> UUID? {
        guard canEditFile(store: store, layout: layout), filePicker == nil else { return nil }
        let picker = UUID()
        filePicker = picker
        fileRead = nil
        fileError = nil
        sourceRevision = UUID()
        return picker
    }

    func cancelFilePicker(_ picker: UUID) {
        guard filePicker == picker else { return }
        filePicker = nil
    }

    func finishFilePicker(
        _ picker: UUID,
        result: Result<[URL], Error>,
        store: TypicaWorkspaceStore,
        layout: WorkspaceLayoutState
    ) {
        guard filePicker == picker else { return }
        filePicker = nil
        guard canEditFile(store: store, layout: layout) else { return }
        switch result {
        case .success(let urls):
            if let url = urls.first {
                requestFileRead(url)
            }
        case .failure(let error):
            fileError = macCollectionText("Couldn’t choose a file. %@", detail: error.localizedDescription)
        }
    }

    func loadFile(
        _ url: URL,
        store: TypicaWorkspaceStore,
        layout: WorkspaceLayoutState,
        loader: @MainActor (URL) async throws -> ShareIngestionPayload = MacCollectionSession.readFile
    ) async {
        guard canEditFile(store: store, layout: layout), !Task.isCancelled else { return }
        let read = requestFileRead(url)
        await loadFile(read, store: store, layout: layout, loader: loader)
    }

    func loadFile(
        _ read: FileRead,
        store: TypicaWorkspaceStore,
        layout: WorkspaceLayoutState,
        loader: @MainActor (URL) async throws -> ShareIngestionPayload = MacCollectionSession.readFile
    ) async {
        guard fileRead == read else { return }
        defer {
            if fileRead == read { fileRead = nil }
        }

        guard canCompleteRead(read, store: store, layout: layout) else { return }
        do {
            let payload = try await loader(read.url)
            guard canCompleteRead(read, store: store, layout: layout) else { return }
            let preview = Task.detached(priority: .userInitiated) {
                try Task.checkCancellation()
                return MacCollectionFile(payload: payload)
            }
            let file = try await withTaskCancellationHandler {
                try await preview.value
            } onCancel: {
                preview.cancel()
            }
            guard canCompleteRead(read, store: store, layout: layout) else { return }
            guard let file else {
                throw WorkspaceError.invalidInput(macCollectionText("Choose a readable file."))
            }
            confirmedFile = file
            fileNotes = ""
        } catch {
            guard canCompleteRead(read, store: store, layout: layout) else { return }
            if case WorkspaceError.invalidInput(let message) = error {
                fileError = message
            } else {
                fileError = macCollectionText("Couldn’t read the file. %@", detail: error.localizedDescription)
            }
        }
    }

    func payloadForSave() throws -> ShareIngestionPayload {
        switch source {
        case .link:
            guard let url = validatedLink else {
                throw WorkspaceError.invalidInput(macCollectionText("Enter a valid HTTP or HTTPS link."))
            }
            return .url(url, title: nil, notes: linkNotes)
        case .file:
            guard let confirmedFile, !isReadingFile, filePicker == nil else {
                throw WorkspaceError.invalidInput(macCollectionText("Choose a readable file."))
            }
            return confirmedFile.payloadForSave(notes: fileNotes)
        }
    }

    private func canEditFile(store: TypicaWorkspaceStore, layout: WorkspaceLayoutState) -> Bool {
        source == .file && !isSaving && !isSaved && isCurrent(store: store, layout: layout)
    }

    private func canCompleteRead(
        _ read: FileRead,
        store: TypicaWorkspaceStore,
        layout: WorkspaceLayoutState
    ) -> Bool {
        fileRead == read && canEditFile(store: store, layout: layout) && !Task.isCancelled
    }

    @discardableResult
    private func requestFileRead(_ url: URL) -> FileRead {
        let read = FileRead(url: url)
        sourceRevision = UUID()
        filePicker = nil
        confirmedFile = nil
        fileError = nil
        fileRead = read
        return read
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
                throw WorkspaceError.invalidInput(macCollectionText("Choose a regular file."))
            }
            guard (values.fileSize ?? 0) <= maxBytes else {
                throw WorkspaceError.invalidInput(macCollectionText("Choose a file no larger than 128 MB."))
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
                    throw WorkspaceError.invalidInput(macCollectionText("Choose a file no larger than 128 MB."))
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

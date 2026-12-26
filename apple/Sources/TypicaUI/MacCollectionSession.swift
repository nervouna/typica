#if os(macOS)
import Darwin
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

    var linkHost: String? { validatedLink?.host }

    var tagNames: [String] {
        tags.split { $0 == "," || $0 == "，" }
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
    }

    private static let asciiCharacters = CharacterSet(charactersIn: "\u{0}"..."\u{7F}")
    private static let hostCharacters = CharacterSet.alphanumerics.union(CharacterSet(charactersIn: ".-_"))

    private var validatedLink: (url: URL, host: String)? {
        let trimmed = link.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.unicodeScalars.contains(where: {
                  $0.properties.isWhitespace || $0.properties.generalCategory == .control
              }),
              let encoded = trimmed.addingPercentEncoding(withAllowedCharacters: Self.asciiCharacters),
              let url = URL(string: encoded, encodingInvalidCharacters: false),
              url.absoluteString == encoded,
              let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https",
              let components = URLComponents(url: url, resolvingAgainstBaseURL: false),
              let parsedString = components.string, parsedString == encoded,
              let hostRange = components.rangeOfHost,
              let host = Self.validatedHost(parsedString[hostRange]) else {
            return nil
        }

        let portSuffix = parsedString[hostRange.upperBound...].prefix { !"/?#".contains($0) }
        if !portSuffix.isEmpty {
            guard portSuffix.first == ":", let port = url.port, (1...65535).contains(port) else {
                return nil
            }
        }

        return (url, host)
    }

    private static func validatedHost(_ encoded: Substring) -> String? {
        if encoded.first == "[", encoded.last == "]" {
            return validatedIPLiteral(encoded.dropFirst().dropLast())
        }

        guard let host = encoded.removingPercentEncoding, !host.isEmpty,
              host.unicodeScalars.allSatisfy(hostCharacters.contains) else {
            return nil
        }

        let name = host.hasSuffix(".") ? host.dropLast() : host[...]
        let labels = name.split(separator: ".", omittingEmptySubsequences: false)
        guard !labels.isEmpty, labels.allSatisfy({ !$0.isEmpty }) else { return nil }
        return host
    }

    private static func validatedIPLiteral(_ encoded: Substring) -> String? {
        let parts = encoded.split(separator: "%", maxSplits: 1, omittingEmptySubsequences: false)
        var address = in6_addr()
        guard let literal = parts.first,
              literal.withCString({ inet_pton(AF_INET6, $0, &address) }) == 1 else {
            return nil
        }

        if parts.count == 1 { return "[\(literal)]" }

        let escapedZone = parts[1]
        guard escapedZone.hasPrefix("25"), let zone = escapedZone.dropFirst(2).removingPercentEncoding,
              !zone.isEmpty, zone.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || ".-_~".contains($0)) }) else {
            return nil
        }
        return "[\(literal)%\(zone)]"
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
            guard let url = validatedLink?.url else {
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

import Foundation
import Observation
import TypicaCore

#if os(macOS)
import PDFKit
#endif

@MainActor
public final class ViewerDraftSyncCoordinator {
    private var pendingModelDraft: String?
    private var loadedBaselineDraft: String?

    public init() {}

    public func recordLoadedBaseline(_ serialized: String) {
        pendingModelDraft = nil
        loadedBaselineDraft = serialized
    }

    public func pushModelDraft(_ serialized: String, into sourceText: inout String) {
        if let baseline = loadedBaselineDraft, serialized == baseline {
            return
        }
        loadedBaselineDraft = nil
        guard serialized != sourceText else {
            return
        }
        pendingModelDraft = serialized
        sourceText = serialized
    }

    public func shouldReloadForSourceTextChange(_ newValue: String) -> Bool {
        if let pending = pendingModelDraft {
            pendingModelDraft = nil
            if pending == newValue {
                return false
            }
        }
        return true
    }

    public func reset() {
        pendingModelDraft = nil
        loadedBaselineDraft = nil
    }
}

public enum BlobTempFileStore {
    public static func fileExtension(forMimeType mimeType: String, filename: String? = nil) -> String {
        if let filename, !filename.isEmpty {
            let ext = URL(fileURLWithPath: filename).pathExtension
            if !ext.isEmpty {
                return ext
            }
        }
        let lowered = mimeType.lowercased()
        switch lowered {
        case "image/png": return "png"
        case "image/jpeg": return "jpg"
        case "image/webp": return "webp"
        case "image/heic": return "heic"
        case "image/gif": return "gif"
        case "image/svg+xml": return "svg"
        case "audio/m4a", "audio/mp4": return "m4a"
        case "audio/mpeg": return "mp3"
        case "audio/wav": return "wav"
        case "audio/ogg": return "ogg"
        case "video/mp4": return "mp4"
        case "video/quicktime": return "mov"
        case "video/webm": return "webm"
        case "application/pdf": return "pdf"
        case "text/csv": return "csv"
        case "text/tab-separated-values": return "tsv"
        case "application/x-ndjson", "application/jsonl": return "jsonl"
        case "application/json": return "json"
        case "application/xml", "text/xml": return "xml"
        case "text/html": return "html"
        default: return "bin"
        }
    }

    public static func writeCachedFile(
        data: Data,
        itemId: String,
        preferredExtension: String
    ) -> URL? {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-blob-preview", isDirectory: true)
        do {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            let safeId = itemId.replacingOccurrences(of: "/", with: "_")
            let ext = preferredExtension.isEmpty ? "bin" : preferredExtension
            let target = dir.appendingPathComponent("\(safeId).\(ext)", isDirectory: false)
            try data.write(to: target, options: .atomic)
            return target
        } catch {
            return nil
        }
    }
}

private enum SidecarPayloadCodec {
    static func decodeObject(from text: String) -> [String: Any]? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.hasPrefix("{"),
              let data = trimmed.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return nil
        }
        return obj
    }

    static func encodeObject(_ dict: [String: Any]) -> String {
        guard let data = try? JSONSerialization.data(withJSONObject: dict, options: [.sortedKeys, .prettyPrinted]),
              let str = String(data: data, encoding: .utf8) else {
            return "{}"
        }
        return str
    }
}

@MainActor
@Observable
public final class ImageViewerViewModel {
    public var zoomScale: Double = 1.0
    public var caption: String = ""
    public var altText: String = ""
    public var ocrText: String = ""
    public var sourceURL: URL?
    public private(set) var imageData: Data?
    public private(set) var thumbnailData: Data?
    public private(set) var isThumbnailFromLocalCache: Bool = false
    public private(set) var isLoadingThumbnail: Bool = false
    public private(set) var isFetchingFullImage: Bool = false
    public private(set) var fetchError: String?
    public private(set) var mimeType: String = "image/png"
    public private(set) var blobSha256: String?

    private var fields: [String: Any] = [:]
    private var activeItemId: String?
    private(set) var session = UUID()

    #if os(macOS)
    private(set) var allowsPreview = false
    private(set) var rawDraft = ""
    private var originalDraft = ""
    private(set) var preview: ImagePreview?
    private(set) var downloadFailed = false
    private(set) var isLoadingPreview = false
    #endif

    public init() {}

    #if os(macOS)
    func matches(_ item: WorkspaceItem) -> Bool {
        item.kind == .image && !item.id.isEmpty && !item.decryptionLocked
            && allowsPreview == (item.encryptionMode == .none)
            && activeItemId == item.id && blobSha256 == item.blobSha256 && mimeType == item.mimeType
    }

    func clear() {
        activeItemId = nil
        allowsPreview = false
        session = UUID()
        blobSha256 = nil
        imageData = nil
        thumbnailData = nil
        isThumbnailFromLocalCache = false
        isLoadingThumbnail = false
        isFetchingFullImage = false
        fetchError = nil
        sourceURL = nil
        rawDraft = ""
        originalDraft = ""
        fields = [:]
        caption = ""
        altText = ""
        ocrText = ""
        resetZoom()
        preview = nil
        downloadFailed = false
        isLoadingPreview = false
    }
    #endif

    public func load(item: WorkspaceItem, cachedBlobData: Data?, contentOverride: String? = nil) {
        #if os(macOS)
        guard item.kind == .image, !item.id.isEmpty, !item.decryptionLocked else {
            clear()
            return
        }
        #endif
        let raw = contentOverride ?? item.contentInline ?? ""
        let object = SidecarPayloadCodec.decodeObject(from: raw)
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        var urlString = (object?["url"] as? String) ?? (object?["blob_url"] as? String)
        if object == nil && (trimmed.lowercased().hasPrefix("http://") || trimmed.lowercased().hasPrefix("https://")) {
            urlString = trimmed
        }
        let url = urlString.flatMap(URL.init(string:))
        #if os(macOS)
        if !matches(item) || sourceURL != url {
            clear()
        }
        allowsPreview = item.encryptionMode == .none
        imageData = allowsPreview ? cachedBlobData : nil
        rawDraft = raw
        originalDraft = raw
        #else
        if activeItemId != item.id || blobSha256 != item.blobSha256 || item.encryptionMode == .e2eeV1 || item.decryptionLocked {
            session = UUID()
            thumbnailData = nil
            isThumbnailFromLocalCache = false
            isLoadingThumbnail = false
            isFetchingFullImage = false
            fetchError = nil
        }
        imageData = cachedBlobData
        #endif
        activeItemId = item.id
        mimeType = item.mimeType
        blobSha256 = item.blobSha256
        fields = object ?? [:]
        sourceURL = url
        if object == nil {
            if let urlString {
                fields["url"] = urlString
            } else if !raw.isEmpty {
                fields["caption"] = raw
            }
        }
        caption = (fields["caption"] as? String) ?? ""
        altText = (fields[altKey] as? String) ?? ""
        ocrText = (fields[ocrKey] as? String) ?? ""
    }

    private var altKey: String {
        stringKey("alt", fallback: "alt_text")
    }

    private var ocrKey: String {
        stringKey("ocr_text", fallback: "ocr")
    }

    private func stringKey(_ primary: String, fallback: String) -> String {
        if fields[primary] is String {
            return primary
        }
        return fields[fallback] is String ? fallback : primary
    }

    #if os(macOS)
    func edit(
        _ field: ReferenceWritableKeyPath<ImageViewerViewModel, String>,
        value: String,
        session: UUID,
        source: String
    ) -> String? {
        guard activeItemId != nil, self.session == session, source == rawDraft, self[keyPath: field] != value else {
            return nil
        }
        self[keyPath: field] = value
        rawDraft = serializedContentInline()
        return rawDraft
    }

    func magnify(by factor: Double) {
        zoomScale = min(8, max(0.25, zoomScale * factor))
    }

    func loadPreview(
        session: UUID,
        download: Bool = false,
        using read: () async -> ImagePreview?
    ) async {
        guard allowsPreview, self.session == session, !Task.isCancelled else { return }
        isLoadingPreview = !download
        isFetchingFullImage = download
        downloadFailed = false
        let result = await read()
        guard self.session == session else { return }
        isLoadingPreview = false
        isFetchingFullImage = false
        guard !Task.isCancelled else { return }
        if let result {
            preview = result
        } else {
            downloadFailed = download
        }
    }
    #endif

    public func zoomIn() {
        zoomScale = min(8.0, zoomScale * 1.25)
    }

    public func zoomOut() {
        zoomScale = max(0.25, zoomScale / 1.25)
    }

    public func resetZoom() {
        zoomScale = 1.0
    }

    public func serializedContentInline() -> String {
        #if os(macOS)
        var payload = fields
        var changed = false
        for (key, value) in [("caption", caption), (altKey, altText), (ocrKey, ocrText)] {
            let original = (fields[key] as? String) ?? ""
            if value != original {
                payload[key] = value
                changed = true
            }
        }
        return changed ? SidecarPayloadCodec.encodeObject(payload) : originalDraft
        #else
        let known: Set<String> = ["caption", "alt", "alt_text", "ocr_text", "ocr", "url", "blob_url"]
        var payload = fields.filter { !known.contains($0.key) }
        if !caption.isEmpty {
            payload["caption"] = caption
        }
        if !altText.isEmpty {
            payload["alt"] = altText
        }
        if !ocrText.isEmpty {
            payload["ocr_text"] = ocrText
        }
        if let sourceURL {
            payload["url"] = sourceURL.absoluteString
        }
        return SidecarPayloadCodec.encodeObject(payload)
        #endif
    }

    public func loadThumbnail(item: WorkspaceItem, bridge: TypicaWorkspaceBridge?) async {
        #if os(macOS)
        guard allowsPreview, matches(item) else { return }
        #else
        guard item.encryptionMode != .e2eeV1, !item.decryptionLocked else {
            thumbnailData = nil
            isThumbnailFromLocalCache = false
            return
        }
        #endif
        guard let sha256 = item.blobSha256, !sha256.isEmpty, let bridge else { return }
        let request = session
        isLoadingThumbnail = true
        defer {
            if session == request {
                isLoadingThumbnail = false
            }
        }
        guard let result = try? await bridge.loadBlobThumbnailAsync(sha256: sha256),
              !Task.isCancelled, session == request else { return }
        thumbnailData = result.bytes
        isThumbnailFromLocalCache = result.fromCache
    }

    public func fetchFullImage(item: WorkspaceItem, bridge: TypicaWorkspaceBridge?, pinned: Bool = false) async {
        #if os(macOS)
        guard allowsPreview, matches(item) else { return }
        #endif
        guard let sha256 = item.blobSha256, !sha256.isEmpty, let bridge else { return }
        let request = session
        isFetchingFullImage = true
        fetchError = nil
        defer {
            if session == request {
                isFetchingFullImage = false
            }
        }
        do {
            let data = try await bridge.fetchBlobAsync(sha256: sha256, pinned: pinned)
            guard !Task.isCancelled, session == request else { return }
            imageData = data
        } catch {
            guard !Task.isCancelled, session == request else { return }
            fetchError = error.localizedDescription
        }
    }
}

public struct MediaTranscriptSegment: Identifiable, Hashable, Sendable {
    public let id: Int
    public let timestampSeconds: Double
    public let formattedTimestamp: String
    public let text: String

    public init(id: Int, timestampSeconds: Double, formattedTimestamp: String, text: String) {
        self.id = id
        self.timestampSeconds = timestampSeconds
        self.formattedTimestamp = formattedTimestamp
        self.text = text
    }
}

@MainActor
@Observable
public final class MediaPlayerViewModel {
    public let kind: ItemKind
    public var sourceURL: URL?
    public var playbackURL: URL?
    public var posterURL: URL?
    public var mediaURL: URL? {
        get { playbackURL }
        set { playbackURL = newValue }
    }
    public private(set) var isUsingLocalCache: Bool = false
    public private(set) var posterImageData: Data?
    public private(set) var isPosterFromLocalCache: Bool = false
    public private(set) var isLoadingPoster: Bool = false
    public private(set) var isFetchingMediaBlob: Bool = false
    public private(set) var playbackError: String?
    public var currentTimeSeconds: Double = 0
    public var durationSeconds: Double = 0
    public var isPlaying: Bool = false
    public var playbackRate: Float = 1.0
    public var transcriptText: String = "" {
        didSet {
            segments = Self.parseTranscriptSegments(transcriptText)
        }
    }
    public var notesText: String = ""
    public private(set) var segments: [MediaTranscriptSegment] = []

    private var extraFields: [String: Any] = [:]
    private var sourceURLFieldKey: String = "url"
    private var posterURLFieldKey: String?
    #if os(macOS)
    private var activeTransferTarget: DocumentPreviewTarget?
    private var transferGeneration = UUID()
    #else
    private var activeItemId: String?
    private var activeBlobSha256: String?
    #endif

    public init(kind: ItemKind) {
        self.kind = kind
    }

    public func load(item: WorkspaceItem, bridge: TypicaWorkspaceBridge?, contentOverride: String? = nil) {
        #if os(macOS)
        let target = DocumentPreviewTarget(item)
        let sameMediaTarget = activeTransferTarget == target
        if !sameMediaTarget {
            invalidateMediaSelection()
            activeTransferTarget = target
        }
        #else
        let sameMediaTarget = (activeItemId == item.id && activeBlobSha256 == item.blobSha256 && item.encryptionMode != .e2eeV1 && !item.decryptionLocked)
        activeItemId = item.id
        activeBlobSha256 = item.blobSha256
        #endif
        playbackError = nil
        extraFields = [:]
        sourceURL = nil
        playbackURL = nil
        posterURL = nil
        sourceURLFieldKey = "url"
        posterURLFieldKey = nil
        durationSeconds = 0
        isUsingLocalCache = false
        if !sameMediaTarget {
            posterImageData = nil
            isPosterFromLocalCache = false
            isLoadingPoster = false
            isFetchingMediaBlob = false
        }

        #if os(macOS)
        if target.isLocked {
            transcriptText = ""
            notesText = ""
            return
        }
        #endif

        let raw = contentOverride ?? item.contentInline ?? ""
        if let dict = SidecarPayloadCodec.decodeObject(from: raw) {
            transcriptText = (dict["transcript"] as? String) ?? ""
            notesText = (dict["notes"] as? String) ?? ""
            if let duration = dict["duration"] as? Double {
                durationSeconds = duration
            }
            if let urlStr = dict["url"] as? String, let parsed = URL(string: urlStr) {
                sourceURL = parsed
                sourceURLFieldKey = "url"
            } else if let streamStr = dict["stream_url"] as? String, let parsed = URL(string: streamStr) {
                sourceURL = parsed
                sourceURLFieldKey = "stream_url"
            }
            if let posterStr = dict["poster_url"] as? String, let parsed = URL(string: posterStr) {
                posterURL = parsed
                posterURLFieldKey = "poster_url"
            } else if let thumbStr = dict["thumb_url"] as? String, let parsed = URL(string: thumbStr) {
                posterURL = parsed
                posterURLFieldKey = "thumb_url"
            }
            playbackURL = sourceURL
            var known: Set<String> = ["transcript", "notes", "duration"]
            if sourceURL != nil {
                known.insert(sourceURLFieldKey)
            }
            if let posterURLFieldKey {
                known.insert(posterURLFieldKey)
            }
            for (k, v) in dict where !known.contains(k) {
                extraFields[k] = v
            }
        } else {
            let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.lowercased().hasPrefix("http://") || trimmed.lowercased().hasPrefix("https://") {
                sourceURL = URL(string: trimmed)
                playbackURL = sourceURL
                transcriptText = ""
                notesText = ""
            } else {
                transcriptText = raw
                notesText = ""
            }
        }

        #if os(macOS)
        guard target.allowsPreview else {
            playbackURL = nil
            return
        }
        #endif
        if let sha256 = item.blobSha256,
           let bridge,
           let blobData = try? bridge.getCachedBlob(sha256: sha256) {
            let ext = BlobTempFileStore.fileExtension(forMimeType: item.mimeType)
            if let localURL = BlobTempFileStore.writeCachedFile(
                data: blobData,
                itemId: item.id,
                preferredExtension: ext
            ) {
                playbackURL = localURL
                isUsingLocalCache = true
            }
        }

        segments = Self.parseTranscriptSegments(transcriptText)
    }

    public func loadPosterThumbnail(item: WorkspaceItem, bridge: TypicaWorkspaceBridge?) async {
        #if os(macOS)
        guard let generation = currentTransferGeneration(for: item), !isLoadingPoster else { return }
        #else
        activeItemId = item.id
        activeBlobSha256 = item.blobSha256
        #endif
        guard item.encryptionMode != .e2eeV1, !item.decryptionLocked else {
            posterImageData = nil
            isPosterFromLocalCache = false
            return
        }
        guard let sha256 = item.blobSha256, !sha256.isEmpty, let bridge else {
            return
        }
        isLoadingPoster = true
        defer {
            #if os(macOS)
            if transferGeneration == generation {
                isLoadingPoster = false
            }
            #else
            if activeItemId == item.id && activeBlobSha256 == item.blobSha256 {
                isLoadingPoster = false
            }
            #endif
        }
        guard let result = try? await bridge.loadBlobThumbnailAsync(sha256: sha256) else {
            return
        }
        #if os(macOS)
        guard currentTransferGeneration(for: item) == generation else { return }
        #else
        guard !Task.isCancelled, activeItemId == item.id, activeBlobSha256 == item.blobSha256 else {
            return
        }
        #endif
        posterImageData = result.bytes
        isPosterFromLocalCache = result.fromCache
    }

    public func fetchMediaBlob(item: WorkspaceItem, bridge: TypicaWorkspaceBridge?, pinned: Bool = true) async {
        #if os(macOS)
        guard let sha = item.blobSha256, !sha.isEmpty, let bridge else { return }
        await fetchMediaBlob(item: item) {
            try await bridge.fetchBlobAsync(sha256: sha, pinned: pinned)
        }
        #else
        activeItemId = item.id
        activeBlobSha256 = item.blobSha256
        guard let sha256 = item.blobSha256, !sha256.isEmpty, let bridge else {
            return
        }
        isFetchingMediaBlob = true
        playbackError = nil
        defer {
            if activeItemId == item.id && activeBlobSha256 == item.blobSha256 {
                isFetchingMediaBlob = false
            }
        }
        do {
            let data = try await bridge.fetchBlobAsync(sha256: sha256, pinned: pinned)
            guard !Task.isCancelled, activeItemId == item.id, activeBlobSha256 == item.blobSha256 else {
                return
            }
            let ext = BlobTempFileStore.fileExtension(forMimeType: item.mimeType)
            if let localURL = BlobTempFileStore.writeCachedFile(
                data: data,
                itemId: item.id,
                preferredExtension: ext
            ) {
                playbackURL = localURL
                isUsingLocalCache = true
            }
        } catch {
            guard !Task.isCancelled, activeItemId == item.id, activeBlobSha256 == item.blobSha256 else {
                return
            }
            playbackError = error.localizedDescription
        }
        #endif
    }

    #if os(macOS)
    func invalidateMediaSelection() {
        activeTransferTarget = nil
        transferGeneration = UUID()
        currentTimeSeconds = 0
        isPlaying = false
        playbackRate = 1
        isLoadingPoster = false
        isFetchingMediaBlob = false
    }

    private func currentTransferGeneration(for item: WorkspaceItem) -> UUID? {
        let target = DocumentPreviewTarget(item)
        guard activeTransferTarget == target, target.allowsPreview, !Task.isCancelled else { return nil }
        return transferGeneration
    }

    func fetchMediaBlob(item: WorkspaceItem, fetch: () async throws -> Data) async {
        guard let generation = currentTransferGeneration(for: item), !isFetchingMediaBlob else { return }
        isFetchingMediaBlob = true
        playbackError = nil
        defer {
            if transferGeneration == generation {
                isFetchingMediaBlob = false
            }
        }
        do {
            let data = try await fetch()
            guard currentTransferGeneration(for: item) == generation else { return }
            let ext = BlobTempFileStore.fileExtension(forMimeType: item.mimeType)
            playbackURL = BlobTempFileStore.writeCachedFile(data: data, itemId: item.id, preferredExtension: ext)
                ?? sourceURL
            isUsingLocalCache = playbackURL?.isFileURL == true
        } catch {
            guard currentTransferGeneration(for: item) == generation else { return }
            playbackError = error.localizedDescription
        }
    }
    #endif

    public func seek(toSeconds seconds: Double) {
        currentTimeSeconds = max(0, seconds)
    }

    public func insertTimestampAtCurrentTime() {
        let stamp = Self.formatTimestamp(currentTimeSeconds)
        if transcriptText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            transcriptText = "[\(stamp)] "
        } else {
            let suffix = transcriptText.hasSuffix("\n") ? "" : "\n"
            transcriptText += "\(suffix)[\(stamp)] "
        }
    }

    public func serializedContentInline() -> String {
        var payload = extraFields
        if let sourceURL, !sourceURL.isFileURL {
            payload[sourceURLFieldKey] = sourceURL.absoluteString
        }
        if let posterURL, let posterURLFieldKey {
            payload[posterURLFieldKey] = posterURL.absoluteString
        }
        if !transcriptText.isEmpty {
            payload["transcript"] = transcriptText
        }
        if !notesText.isEmpty {
            payload["notes"] = notesText
        }
        if durationSeconds > 0 {
            payload["duration"] = durationSeconds
        }
        return SidecarPayloadCodec.encodeObject(payload)
    }

    public static func formatTimestamp(_ seconds: Double) -> String {
        #if os(macOS)
        let total = Int(exactly: max(0, seconds.rounded(.down))) ?? 0
        #else
        let total = max(0, Int(seconds.rounded(.down)))
        #endif
        let hrs = total / 3600
        let mins = (total % 3600) / 60
        let secs = total % 60
        if hrs > 0 {
            return String(format: "%02d:%02d:%02d", hrs, mins, secs)
        }
        return String(format: "%02d:%02d", mins, secs)
    }

    public static func parseTranscriptSegments(_ text: String) -> [MediaTranscriptSegment] {
        var parsed: [MediaTranscriptSegment] = []
        let lines = text.components(separatedBy: .newlines)
        for (idx, line) in lines.enumerated() {
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            guard trimmed.hasPrefix("["),
                  let closeBracket = trimmed.firstIndex(of: "]") else {
                continue
            }
            let stampStr = String(trimmed[trimmed.index(after: trimmed.startIndex)..<closeBracket])
            guard let seconds = parseTimestampSeconds(stampStr) else {
                continue
            }
            let bodyStart = trimmed.index(after: closeBracket)
            let body = trimmed[bodyStart...].trimmingCharacters(in: .whitespaces)
            parsed.append(
                MediaTranscriptSegment(
                    id: idx,
                    timestampSeconds: seconds,
                    formattedTimestamp: stampStr,
                    text: body
                )
            )
        }
        return parsed
    }

    private static func parseTimestampSeconds(_ raw: String) -> Double? {
        let parts = raw.split(separator: ":").compactMap { Double($0) }
        switch parts.count {
        case 2:
            return parts[0] * 60.0 + parts[1]
        case 3:
            return parts[0] * 3600.0 + parts[1] * 60.0 + parts[2]
        default:
            return nil
        }
    }
}

public struct CsvTableData: Equatable, Sendable {
    public let headers: [String]
    public let rows: [[String]]

    public init(headers: [String], rows: [[String]]) {
        self.headers = headers
        self.rows = rows
    }
}

public enum CsvTableParser {
    public static func parse(_ text: String, delimiter: Character = ",") -> CsvTableData {
        let normalized = text.replacingOccurrences(of: "\r\n", with: "\n")
            .replacingOccurrences(of: "\r", with: "\n")
        var allRows: [[String]] = []
        var currentRow: [String] = []
        var currentField = ""
        var inQuotes = false

        let chars = Array(normalized)
        var i = 0
        while i < chars.count {
            let ch = chars[i]
            if inQuotes {
                if ch == "\"" {
                    if i + 1 < chars.count && chars[i + 1] == "\"" {
                        currentField.append("\"")
                        i += 2
                        continue
                    } else {
                        inQuotes = false
                    }
                } else {
                    currentField.append(ch)
                }
            } else {
                if ch == "\"" {
                    inQuotes = true
                } else if ch == delimiter {
                    currentRow.append(currentField)
                    currentField = ""
                } else if ch == "\n" {
                    currentRow.append(currentField)
                    if !(currentRow.count == 1 && currentRow[0].isEmpty) {
                        allRows.append(currentRow)
                    }
                    currentRow = []
                    currentField = ""
                } else {
                    currentField.append(ch)
                }
            }
            i += 1
        }

        if !currentField.isEmpty || !currentRow.isEmpty {
            currentRow.append(currentField)
            allRows.append(currentRow)
        }

        guard let first = allRows.first else {
            return CsvTableData(headers: [], rows: [])
        }
        return CsvTableData(headers: first, rows: Array(allRows.dropFirst()))
    }
}

public enum FilePreviewKind: String, Equatable, Sendable {
    case pdf
    case csv
    case text
    case binary
}

@MainActor
@Observable
public final class FileViewerViewModel {
    public private(set) var previewKind: FilePreviewKind = .binary
    public var filename: String = ""
    public private(set) var mimeType: String = "application/octet-stream"
    public private(set) var byteSize: Int = 0
    public var notesText: String = ""
    public private(set) var csvData: CsvTableData?
    public private(set) var textPreview: String?
    public private(set) var fileData: Data?
    public private(set) var localFileURL: URL?
    #if os(macOS)
    private(set) var pdfDocument: PDFDocument?
    private var previewTarget: DocumentPreviewTarget?
    @ObservationIgnored private var parsedPDFData: Data?

    var hasInvalidPDF: Bool {
        previewKind == .pdf && fileData != nil && pdfDocument == nil
    }

    var canDownloadBlob: Bool {
        previewTarget?.allowsPreview == true && previewTarget?.blob?.isEmpty == false && fileData == nil
    }
    #endif

    private var extraFields: [String: Any] = [:]

    public init() {}

    public func load(
        item: WorkspaceItem,
        cachedBlobData: Data?,
        mimeTypeOverride: String? = nil,
        contentOverride: String? = nil
    ) {
        let effectiveMime = (mimeTypeOverride ?? item.mimeType).lowercased()
        mimeType = effectiveMime
        extraFields = [:]
        csvData = nil
        textPreview = nil
        localFileURL = nil

        let content = contentOverride ?? item.contentInline ?? ""
        #if os(macOS)
        let target = DocumentPreviewTarget(item)
        previewTarget = target
        let raw = target.isLocked ? "" : content
        let allowsPreview = target.allowsPreview
        let allowsInlinePreview = target.blob?.isEmpty != false
        #else
        let raw = content
        let allowsPreview = true
        let allowsInlinePreview = true
        #endif
        let sidecar = SidecarPayloadCodec.decodeObject(from: raw)
        if let dict = sidecar {
            filename = (dict["filename"] as? String) ?? item.title
            notesText = (dict["notes"] as? String) ?? ""
            let known: Set<String> = ["filename", "notes"]
            for (k, v) in dict where !known.contains(k) {
                extraFields[k] = v
            }
        } else {
            filename = item.title
            notesText = raw
        }

        let effectiveData: Data?
        if allowsPreview {
            let hasInlinePreview = allowsInlinePreview && !raw.isEmpty && sidecar == nil
            effectiveData = cachedBlobData ?? (hasInlinePreview ? Data(raw.utf8) : nil)
        } else {
            effectiveData = nil
        }
        byteSize = effectiveData?.count ?? 0
        fileData = effectiveData

        if let effectiveData {
            let ext = BlobTempFileStore.fileExtension(forMimeType: effectiveMime, filename: filename)
            localFileURL = BlobTempFileStore.writeCachedFile(
                data: effectiveData,
                itemId: item.id,
                preferredExtension: ext
            )
        }

        let loweredName = filename.lowercased()
        if effectiveMime == "application/pdf" || loweredName.hasSuffix(".pdf") {
            previewKind = .pdf
        } else if effectiveMime.contains("csv") || effectiveMime.contains("tab-separated") || loweredName.hasSuffix(".csv") || loweredName.hasSuffix(".tsv") {
            previewKind = .csv
            if let data = effectiveData, let text = String(data: data, encoding: .utf8) {
                let delimiter: Character = (effectiveMime.contains("tab-separated") || loweredName.hasSuffix(".tsv")) ? "\t" : ","
                csvData = CsvTableParser.parse(text, delimiter: delimiter)
            }
        } else if effectiveMime.hasPrefix("text/") || effectiveMime.contains("json") || effectiveMime.contains("xml") {
            previewKind = .text
            if let data = effectiveData {
                textPreview = String(data: data, encoding: .utf8)
            }
        } else if let data = effectiveData, let utf8 = String(data: data, encoding: .utf8), !utf8.contains("\0") {
            previewKind = .text
            textPreview = utf8
        } else {
            previewKind = .binary
        }

        #if os(macOS)
        preparePDF(from: previewKind == .pdf ? effectiveData : nil)
        #endif
    }

    #if os(macOS)
    private func preparePDF(from data: Data?) {
        guard parsedPDFData != data else { return }
        parsedPDFData = data
        if let data, let document = PDFDocument(data: data), document.pageCount > 0 || document.isLocked {
            pdfDocument = document
        } else {
            pdfDocument = nil
        }
    }
    #endif

    public func serializedContentInline() -> String {
        var payload = extraFields
        if !filename.isEmpty {
            payload["filename"] = filename
        }
        if !notesText.isEmpty {
            payload["notes"] = notesText
        }
        return SidecarPayloadCodec.encodeObject(payload)
    }
}

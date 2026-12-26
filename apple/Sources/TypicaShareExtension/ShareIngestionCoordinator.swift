import Foundation
import TypicaCore
import UniformTypeIdentifiers

public protocol ShareBlobUploadTransport: Sendable {
    func send(_ request: URLRequest, body: Data?) async throws -> (Data, HTTPURLResponse)
}

public final class URLSessionShareBlobUploadTransport: ShareBlobUploadTransport, @unchecked Sendable {
    private let session: URLSession

    public init(session: URLSession = .shared) {
        self.session = session
    }

    public func send(_ request: URLRequest, body: Data?) async throws -> (Data, HTTPURLResponse) {
        let (data, response): (Data, URLResponse)
        if let body {
            (data, response) = try await session.upload(for: request, from: body)
        } else {
            (data, response) = try await session.data(for: request)
        }
        guard let http = response as? HTTPURLResponse else {
            throw WorkspaceError.sync("Invalid upload response")
        }
        return (data, http)
    }
}

public final class ShareIngestionCoordinator: @unchecked Sendable {
    public struct PreparedIngestion: Sendable {
        fileprivate let itemID: String
        fileprivate let kind: ItemKind
        fileprivate let title: String
        fileprivate let contentInline: String?
        fileprivate let stagedBlob: StagedShareBlobDescriptor?
    }

    public let containerBaseURL: URL
    public let stagedBlobsDirectoryURL: URL
    public let bridge: TypicaWorkspaceBridge
    private let fileManager: FileManager

    public convenience init(
        containerBaseURL: URL? = nil,
        blobMaxBytes: UInt64 = 128 * 1024 * 1024,
        fileManager: FileManager = .default
    ) throws {
        let resolvedBase = TypicaAppIdentity.resolveStorageBaseURL(
            overrideBaseURL: containerBaseURL,
            fileManager: fileManager
        )
        try fileManager.createDirectory(at: resolvedBase, withIntermediateDirectories: true)
        let locations = TypicaWorkspaceBridge.defaultStorageLocations(appGroupOrSupportBase: resolvedBase)
        let bridge = try TypicaWorkspaceBridge(
            databaseURL: locations.databaseURL,
            blobsDirectoryURL: locations.blobsDirectoryURL,
            blobMaxBytes: blobMaxBytes
        )
        try self.init(bridge: bridge, containerBaseURL: resolvedBase, fileManager: fileManager)
    }

    public init(
        bridge: TypicaWorkspaceBridge,
        containerBaseURL: URL,
        fileManager: FileManager = .default
    ) throws {
        let stagedDir = containerBaseURL.appendingPathComponent("staged-blobs", isDirectory: true)
        try fileManager.createDirectory(at: stagedDir, withIntermediateDirectories: true)
        self.containerBaseURL = containerBaseURL
        self.stagedBlobsDirectoryURL = stagedDir
        self.fileManager = fileManager
        self.bridge = bridge
    }

    public func listFolders() throws -> [WorkspaceFolder] {
        try bridge.listFolders()
    }

    @discardableResult
    public func ingest(
        _ payload: ShareIngestionPayload,
        titleOverride: String? = nil,
        folderId: String? = nil,
        tagNames: [String] = [],
        pinned: Bool = false,
        encrypt: Bool = false
    ) throws -> ShareIngestionResult {
        let start = DispatchTime.now()
        let prepared = try prepareIngestion(payload, titleOverride: titleOverride)
        let pendingBeforeSave = try bridge.outboxPendingCount()
        let item = try createPreparedItem(
            prepared,
            folderId: folderId,
            tagNames: tagNames,
            pinned: pinned,
            encrypt: encrypt,
            actor: "share_extension"
        )
        try publishUploadManifest(for: prepared)
        let pendingCount = (try? bridge.outboxPendingCount()) ?? (pendingBeforeSave + 1)
        let nanos = DispatchTime.now().uptimeNanoseconds - start.uptimeNanoseconds
        return ShareIngestionResult(
            item: item,
            stagedBlob: prepared.stagedBlob,
            elapsedMilliseconds: Double(nanos) / 1_000_000.0,
            outboxPendingCount: pendingCount
        )
    }

    public func prepareIngestion(
        _ payload: ShareIngestionPayload,
        titleOverride: String?,
        preserveInlineUTF8BOM: Bool = false
    ) throws -> PreparedIngestion {
        try Task.checkCancellation()
        let itemId = UUID().uuidString.lowercased()
        let effectiveTitle = resolvedTitle(payload: payload, override: titleOverride)

        let kind: ItemKind
        let contentInline: String?
        let stagedBlob: StagedShareBlobDescriptor?

        switch payload {
        case .url(let url, _, let notes):
            kind = .link
            stagedBlob = nil
            var dict: [String: Any] = ["url": url.absoluteString]
            if let host = url.host, !host.isEmpty {
                dict["site_name"] = host
            }
            if let notes, !notes.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                dict["notes"] = notes
            }
            contentInline = encodeJSON(dict)

        case .markdown(let body, _):
            kind = .markdown
            stagedBlob = nil
            contentInline = body

        case .text(let body, _):
            kind = .plaintext
            stagedBlob = nil
            contentInline = body

        case .image(let data, let filename, let mimeType, let caption):
            kind = .image
            let descriptor = try stageBlob(
                data: data,
                filename: filename,
                mimeType: mimeType,
                itemId: itemId
            )
            stagedBlob = descriptor
            var dict: [String: Any] = [
                "filename": filename,
                "mime_type": mimeType,
                "byte_size": data.count,
                "blob_sha256": descriptor.sha256,
                "staged_blob_path": descriptor.relativePath,
            ]
            if let caption, !caption.isEmpty {
                dict["caption"] = caption
            }
            contentInline = encodeJSON(dict)

        case .audio(let data, let filename, let mimeType, let notes):
            kind = .audio
            let descriptor = try stageBlob(
                data: data,
                filename: filename,
                mimeType: mimeType,
                itemId: itemId
            )
            stagedBlob = descriptor
            var dict: [String: Any] = [
                "filename": filename,
                "mime_type": mimeType,
                "byte_size": data.count,
                "blob_sha256": descriptor.sha256,
                "staged_blob_path": descriptor.relativePath,
            ]
            if let notes, !notes.isEmpty {
                dict["notes"] = notes
            }
            contentInline = encodeJSON(dict)

        case .video(let data, let filename, let mimeType, let notes):
            kind = .video
            let descriptor = try stageBlob(
                data: data,
                filename: filename,
                mimeType: mimeType,
                itemId: itemId
            )
            stagedBlob = descriptor
            var dict: [String: Any] = [
                "filename": filename,
                "mime_type": mimeType,
                "byte_size": data.count,
                "blob_sha256": descriptor.sha256,
                "staged_blob_path": descriptor.relativePath,
            ]
            if let notes, !notes.isEmpty {
                dict["notes"] = notes
            }
            contentInline = encodeJSON(dict)

        case .file(let data, let filename, let mimeType, let notes):
            let classified = SharePayloadClassifier.classifyKind(
                utType: UTType(mimeType: mimeType),
                filename: filename
            )
            let isInlineTextFormat = (classified == .json || classified == .jsonl || classified == .xml || classified == .html || classified == .markdown || classified == .plaintext)
            if isInlineTextFormat,
               data.count <= 256 * 1024,
               let textBody = String(data: data, encoding: .utf8) {
                kind = classified
                stagedBlob = nil
                contentInline = preserveInlineUTF8BOM ? String(decoding: data, as: UTF8.self) : textBody
            } else {
                kind = .file
                let descriptor = try stageBlob(
                    data: data,
                    filename: filename,
                    mimeType: mimeType,
                    itemId: itemId
                )
                stagedBlob = descriptor
                var dict: [String: Any] = [
                    "filename": filename,
                    "mime_type": mimeType,
                    "byte_size": data.count,
                    "blob_sha256": descriptor.sha256,
                    "staged_blob_path": descriptor.relativePath,
                ]
                if let notes, !notes.isEmpty {
                    dict["notes"] = notes
                }
                contentInline = encodeJSON(dict)
            }
        }

        return PreparedIngestion(
            itemID: itemId,
            kind: kind,
            title: effectiveTitle,
            contentInline: contentInline,
            stagedBlob: stagedBlob
        )
    }

    public func createPreparedItem(
        _ prepared: PreparedIngestion,
        folderId: String?,
        tagNames: [String],
        pinned: Bool = false,
        encrypt: Bool = false,
        actor: String,
        recoverPersistedItem: Bool = false
    ) throws -> WorkspaceItemDetail {
        do {
            return try bridge.createItem(
                WorkspaceItemCreate(
                    id: prepared.itemID,
                    kind: prepared.kind,
                    title: prepared.title,
                    contentInline: prepared.contentInline,
                    folderId: folderId,
                    tagNames: tagNames,
                    pinned: pinned,
                    encrypt: encrypt
                ),
                blobSha256: prepared.stagedBlob?.sha256,
                mimeType: prepared.stagedBlob?.mimeType,
                actor: actor
            )
        } catch {
            guard recoverPersistedItem, let persisted = try? bridge.getItem(id: prepared.itemID) else {
                throw error
            }
            return persisted
        }
    }

    public func publishUploadManifest(for prepared: PreparedIngestion) throws {
        if let stagedBlob = prepared.stagedBlob {
            try persistStagedManifest(stagedBlob)
        }
    }

    public static func pendingStagedBlobs(
        containerBaseURL: URL? = nil,
        fileManager: FileManager = .default
    ) throws -> [StagedShareBlobDescriptor] {
        let resolvedBase = TypicaAppIdentity.resolveStorageBaseURL(
            overrideBaseURL: containerBaseURL,
            fileManager: fileManager
        )
        let stagedDir = resolvedBase.appendingPathComponent("staged-blobs", isDirectory: true)
        guard fileManager.fileExists(atPath: stagedDir.path) else {
            return []
        }
        let urls = try fileManager.contentsOfDirectory(
            at: stagedDir,
            includingPropertiesForKeys: nil
        )
        let decoder = JSONDecoder()
        var results: [StagedShareBlobDescriptor] = []
        for url in urls where url.pathExtension == "json" {
            let data = try Data(contentsOf: url)
            if let descriptor = try? decoder.decode(StagedShareBlobDescriptor.self, from: data) {
                results.append(descriptor)
            }
        }
        return results.sorted { $0.createdAtMs < $1.createdAtMs }
    }

    public func pendingStagedBlobs() throws -> [StagedShareBlobDescriptor] {
        try Self.pendingStagedBlobs(containerBaseURL: containerBaseURL, fileManager: fileManager)
    }

    public func stagedBlobData(for descriptor: StagedShareBlobDescriptor) throws -> Data {
        let blobURL = containerBaseURL.appendingPathComponent(descriptor.relativePath, isDirectory: false)
        return try Data(contentsOf: blobURL, options: .mappedIfSafe)
    }

    public func markStagedBlobUploaded(sha256: String) throws {
        guard Self.isValidSha256(sha256) else {
            throw WorkspaceError.invalidInput("Invalid SHA-256 digest")
        }
        let manifestURL = stagedBlobsDirectoryURL.appendingPathComponent("\(sha256).json", isDirectory: false)
        let blobURL = stagedBlobsDirectoryURL.appendingPathComponent("\(sha256).blob", isDirectory: false)
        if fileManager.fileExists(atPath: manifestURL.path) {
            try fileManager.removeItem(at: manifestURL)
        }
        if fileManager.fileExists(atPath: blobURL.path) {
            try fileManager.removeItem(at: blobURL)
        }
    }

    private static func isValidSha256(_ value: String) -> Bool {
        guard value.count == 64 else {
            return false
        }
        return value.unicodeScalars.allSatisfy { scalar in
            (0x30...0x39).contains(scalar.value) || (0x61...0x66).contains(scalar.value)
        }
    }

    private func stageBlob(
        data: Data,
        filename: String,
        mimeType: String,
        itemId: String
    ) throws -> StagedShareBlobDescriptor {
        let sha256 = try bridge.registerLocalBlob(mimeType: mimeType, bytes: data, pinned: true)
        try Task.checkCancellation()
        let relativePath = "staged-blobs/\(sha256).blob"
        let blobURL = stagedBlobsDirectoryURL.appendingPathComponent("\(sha256).blob", isDirectory: false)
        if !fileManager.fileExists(atPath: blobURL.path) {
            try data.write(to: blobURL, options: .atomic)
        }

        return StagedShareBlobDescriptor(
            sha256: sha256,
            mimeType: mimeType,
            byteSize: data.count,
            relativePath: relativePath,
            filename: filename,
            itemId: itemId,
            createdAtMs: Int64(Date().timeIntervalSince1970 * 1000)
        )
    }

    private func persistStagedManifest(_ descriptor: StagedShareBlobDescriptor) throws {
        let manifestURL = stagedBlobsDirectoryURL.appendingPathComponent("\(descriptor.sha256).json")
        if (try? manifestURL.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true {
            return
        }
        let temporaryURL = stagedBlobsDirectoryURL.appendingPathComponent("\(UUID().uuidString).tmp")
        defer { try? fileManager.removeItem(at: temporaryURL) }
        let manifestData = try JSONEncoder().encode(descriptor)
        try manifestData.write(to: temporaryURL, options: .withoutOverwriting)
        do {
            try fileManager.linkItem(at: temporaryURL, to: manifestURL)
        } catch {
            guard (try? manifestURL.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true else {
                throw error
            }
        }
    }

    private func resolvedTitle(payload: ShareIngestionPayload, override: String?) -> String {
        if let override {
            let trimmed = override.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                return trimmed
            }
        }
        return payload.defaultTitle
    }

    private func encodeJSON(_ dict: [String: Any]) -> String {
        guard let data = try? JSONSerialization.data(withJSONObject: dict, options: [.sortedKeys]),
              let json = String(data: data, encoding: .utf8) else {
            return "{}"
        }
        return json
    }
}

public struct ShareBackgroundUploader: Sendable {
    private static let defaultMultipartThresholdBytes = 20 * 1024 * 1024
    private static let defaultMultipartPartSizeBytes = 5 * 1024 * 1024
    private static let maxMultipartParts = 10_000

    private let coordinator: ShareIngestionCoordinator
    private let transport: any ShareBlobUploadTransport

    public init(
        containerBaseURL: URL? = nil,
        transport: any ShareBlobUploadTransport = URLSessionShareBlobUploadTransport()
    ) throws {
        self.coordinator = try ShareIngestionCoordinator(containerBaseURL: containerBaseURL)
        self.transport = transport
    }

    public init(
        coordinator: ShareIngestionCoordinator,
        transport: any ShareBlobUploadTransport = URLSessionShareBlobUploadTransport()
    ) {
        self.coordinator = coordinator
        self.transport = transport
    }

    @discardableResult
    public func uploadPendingBlobs(endpointURL: String, bearerToken: String) async throws -> Int {
        guard let baseURL = TypicaEndpointValidator.normalizedEndpointURL(endpointURL) else {
            throw WorkspaceError.invalidInput("Invalid sync endpoint URL")
        }

        let pending = try coordinator.pendingStagedBlobs()
        var uploadedCount = 0

        for descriptor in pending {
            let blobData = try coordinator.stagedBlobData(for: descriptor)
            let presignResponse = try await requestPresign(
                baseURL: baseURL,
                token: bearerToken,
                descriptor: descriptor
            )
            let commitURL = try Self.resolveEndpointURL(
                rawURL: presignResponse.commitUrl,
                baseURL: baseURL,
                defaultPath: "v1/blobs/commit"
            )
            if !presignResponse.exists {
                let thresholdBytes = presignResponse.multipart?.thresholdBytes ?? Self.defaultMultipartThresholdBytes
                let normalizedMethod = presignResponse.uploadMethod?
                    .trimmingCharacters(in: .whitespacesAndNewlines)
                    .uppercased()
                let useMultipart = normalizedMethod == "MULTIPART"
                    || (normalizedMethod == nil && (presignResponse.multipart != nil || (presignResponse.uploadUrl == nil && blobData.count > thresholdBytes)))

                if useMultipart {
                    try await uploadMultipartAndCommit(
                        baseURL: baseURL,
                        token: bearerToken,
                        descriptor: descriptor,
                        bytes: blobData,
                        presign: presignResponse,
                        commitURL: commitURL
                    )
                } else {
                    let uploadURL = try Self.resolveUploadURL(
                        rawUploadURL: presignResponse.uploadUrl,
                        baseURL: baseURL,
                        sha256: descriptor.sha256
                    )
                    try await uploadBytes(
                        uploadURL: uploadURL,
                        baseURL: baseURL,
                        token: bearerToken,
                        bytes: blobData
                    )
                    try await commitBlob(
                        commitURL: commitURL,
                        baseURL: baseURL,
                        token: bearerToken,
                        descriptor: descriptor
                    )
                }
            } else {
                try await commitBlob(
                    commitURL: commitURL,
                    baseURL: baseURL,
                    token: bearerToken,
                    descriptor: descriptor
                )
            }
            try coordinator.markStagedBlobUploaded(sha256: descriptor.sha256)
            uploadedCount += 1
        }
        return uploadedCount
    }

    private static func resolveEndpointURL(
        rawURL: String?,
        baseURL: URL,
        defaultPath: String
    ) throws -> URL {
        if let trimmed = rawURL?.trimmingCharacters(in: .whitespacesAndNewlines),
           !trimmed.isEmpty {
            guard let resolved = URL(string: trimmed, relativeTo: baseURL)?.absoluteURL,
                  TypicaEndpointValidator.isAllowed(resolved) else {
                throw WorkspaceError.invalidInput("Invalid blob endpoint URL")
            }
            return resolved
        }
        return baseURL.appendingPathComponent(defaultPath)
    }

    private static func resolveUploadURL(
        rawUploadURL: String?,
        baseURL: URL,
        sha256: String
    ) throws -> URL {
        if let trimmed = rawUploadURL?.trimmingCharacters(in: .whitespacesAndNewlines),
           !trimmed.isEmpty {
            guard let resolved = URL(string: trimmed, relativeTo: baseURL)?.absoluteURL,
                  TypicaEndpointValidator.isAllowed(resolved) else {
                throw WorkspaceError.invalidInput("Invalid blob upload endpoint URL")
            }
            return resolved
        }
        return baseURL.appendingPathComponent("v1/blobs/upload/\(sha256)")
    }

    private static func multipartURL(
        baseURL: URL,
        uploadId: String,
        suffixSegments: [String] = [],
        sha256Query: String? = nil
    ) throws -> URL {
        let allowedSegmentChars = CharacterSet.urlPathAllowed.subtracting(CharacterSet(charactersIn: "/"))
        guard let encodedUploadId = uploadId.addingPercentEncoding(withAllowedCharacters: allowedSegmentChars),
              !encodedUploadId.isEmpty else {
            throw WorkspaceError.invalidInput("Invalid multipart upload_id")
        }
        guard var components = URLComponents(url: baseURL, resolvingAgainstBaseURL: false) else {
            throw WorkspaceError.invalidInput("Invalid sync endpoint URL")
        }
        var basePath = components.percentEncodedPath
        while basePath.hasSuffix("/") {
            basePath.removeLast()
        }
        var segments = ["v1", "blobs", "multipart", encodedUploadId]
        segments.append(contentsOf: suffixSegments)
        components.percentEncodedPath = basePath + "/" + segments.joined(separator: "/")
        if let sha256Query {
            components.queryItems = [URLQueryItem(name: "sha256", value: sha256Query)]
        } else {
            components.queryItems = nil
        }
        guard let url = components.url, TypicaEndpointValidator.isAllowed(url) else {
            throw WorkspaceError.invalidInput("Invalid multipart endpoint URL")
        }
        return url
    }

    private static func isSameOrigin(_ target: URL, as baseURL: URL) -> Bool {
        let targetPort = target.port ?? defaultPort(forScheme: target.scheme)
        let basePort = baseURL.port ?? defaultPort(forScheme: baseURL.scheme)
        return target.scheme?.lowercased() == baseURL.scheme?.lowercased()
            && target.host?.lowercased() == baseURL.host?.lowercased()
            && targetPort == basePort
    }

    private static func defaultPort(forScheme scheme: String?) -> Int? {
        switch scheme?.lowercased() {
        case "https": return 443
        case "http": return 80
        default: return nil
        }
    }

    private struct MultipartPresignInfo: Decodable {
        let createUrl: String?
        let partSizeBytes: Int?
        let thresholdBytes: Int?

        enum CodingKeys: String, CodingKey {
            case createUrl = "create_url"
            case partSizeBytes = "part_size_bytes"
            case thresholdBytes = "threshold_bytes"
        }
    }

    private struct PresignResponse: Decodable {
        let exists: Bool?
        let uploadMethod: String?
        let uploadUrl: String?
        let commitUrl: String?
        let multipart: MultipartPresignInfo?

        enum CodingKeys: String, CodingKey {
            case exists
            case uploadMethod = "upload_method"
            case uploadUrl = "upload_url"
            case commitUrl = "commit_url"
            case multipart
        }
    }

    private struct MultipartCreateResponse: Decodable {
        let deduplicated: Bool?
        let exists: Bool?
        let uploadId: String?

        enum CodingKeys: String, CodingKey {
            case deduplicated
            case exists
            case uploadId = "upload_id"
        }
    }

    private struct MultipartPartResponse: Decodable {
        let partNumber: Int
        let etag: String

        enum CodingKeys: String, CodingKey {
            case partNumber = "part_number"
            case etag
        }
    }

    private struct MultipartCompleteResponse: Decodable {
        let sha256: String
        let byteSize: Int

        enum CodingKeys: String, CodingKey {
            case sha256
            case byteSize = "byte_size"
        }
    }

    private func requestPresign(
        baseURL: URL,
        token: String,
        descriptor: StagedShareBlobDescriptor
    ) async throws -> (exists: Bool, uploadMethod: String?, uploadUrl: String?, commitUrl: String?, multipart: MultipartPresignInfo?) {
        var request = URLRequest(url: baseURL.appendingPathComponent("v1/blobs/presign"))
        request.httpMethod = "POST"
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        let bodyObj: [String: Any] = [
            "sha256": descriptor.sha256,
            "mime_type": descriptor.mimeType,
            "byte_size": descriptor.byteSize,
            "is_encrypted": false,
        ]
        let bodyData = try JSONSerialization.data(withJSONObject: bodyObj, options: [.sortedKeys])
        let (data, http) = try await transport.send(request, body: bodyData)
        guard (200..<300).contains(http.statusCode) else {
            throw WorkspaceError.sync("Presign failed with HTTP \(http.statusCode)")
        }
        let decoded = try JSONDecoder().decode(PresignResponse.self, from: data)
        return (
            decoded.exists ?? false,
            decoded.uploadMethod,
            decoded.uploadUrl,
            decoded.commitUrl,
            decoded.multipart
        )
    }

    private func uploadMultipartAndCommit(
        baseURL: URL,
        token: String,
        descriptor: StagedShareBlobDescriptor,
        bytes: Data,
        presign: (exists: Bool, uploadMethod: String?, uploadUrl: String?, commitUrl: String?, multipart: MultipartPresignInfo?),
        commitURL: URL
    ) async throws {
        let createURL = try Self.resolveEndpointURL(
            rawURL: presign.multipart?.createUrl,
            baseURL: baseURL,
            defaultPath: "v1/blobs/multipart/create"
        )
        let created = try await createMultipartUpload(
            createURL: createURL,
            baseURL: baseURL,
            token: token,
            descriptor: descriptor
        )
        if (created.deduplicated ?? false) || (created.exists ?? false) {
            try await commitBlob(
                commitURL: commitURL,
                baseURL: baseURL,
                token: token,
                descriptor: descriptor
            )
            return
        }
        guard let uploadId = created.uploadId?.trimmingCharacters(in: .whitespacesAndNewlines),
              !uploadId.isEmpty else {
            throw WorkspaceError.sync("Multipart create response missing upload_id")
        }

        let partSize = presign.multipart?.partSizeBytes ?? Self.defaultMultipartPartSizeBytes
        guard partSize > 0 else {
            await bestEffortAbortMultipartUpload(
                baseURL: baseURL,
                uploadId: uploadId,
                sha256: descriptor.sha256,
                token: token
            )
            throw WorkspaceError.sync("Multipart part_size_bytes must be positive")
        }

        do {
            let parts = try await uploadMultipartParts(
                baseURL: baseURL,
                uploadId: uploadId,
                partSize: partSize,
                sha256: descriptor.sha256,
                token: token,
                bytes: bytes
            )
            try await completeMultipartUpload(
                baseURL: baseURL,
                uploadId: uploadId,
                token: token,
                descriptor: descriptor,
                parts: parts
            )
            try await commitBlob(
                commitURL: commitURL,
                baseURL: baseURL,
                token: token,
                descriptor: descriptor
            )
        } catch {
            await bestEffortAbortMultipartUpload(
                baseURL: baseURL,
                uploadId: uploadId,
                sha256: descriptor.sha256,
                token: token
            )
            throw error
        }
    }

    private func createMultipartUpload(
        createURL: URL,
        baseURL: URL,
        token: String,
        descriptor: StagedShareBlobDescriptor
    ) async throws -> MultipartCreateResponse {
        var request = URLRequest(url: createURL)
        request.httpMethod = "POST"
        if Self.isSameOrigin(createURL, as: baseURL) {
            request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        let bodyObj: [String: Any] = [
            "sha256": descriptor.sha256,
            "mime_type": descriptor.mimeType,
            "byte_size": descriptor.byteSize,
        ]
        let bodyData = try JSONSerialization.data(withJSONObject: bodyObj, options: [.sortedKeys])
        let (data, http) = try await transport.send(request, body: bodyData)
        guard (200..<300).contains(http.statusCode) else {
            throw WorkspaceError.sync("Multipart create failed with HTTP \(http.statusCode)")
        }
        return try JSONDecoder().decode(MultipartCreateResponse.self, from: data)
    }

    private func uploadMultipartParts(
        baseURL: URL,
        uploadId: String,
        partSize: Int,
        sha256: String,
        token: String,
        bytes: Data
    ) async throws -> [[String: Any]] {
        let partCount = bytes.isEmpty ? 1 : (bytes.count + partSize - 1) / partSize
        guard partCount <= Self.maxMultipartParts else {
            throw WorkspaceError.sync("Multipart upload requires \(partCount) parts, exceeding \(Self.maxMultipartParts)")
        }

        var completedParts: [[String: Any]] = []
        completedParts.reserveCapacity(partCount)

        for index in 0..<partCount {
            let partNumber = index + 1
            let chunk: Data
            if bytes.isEmpty {
                chunk = Data()
            } else {
                let offset = index * partSize
                let end = min(bytes.count, offset + partSize)
                chunk = Data(bytes[(bytes.startIndex + offset)..<(bytes.startIndex + end)])
            }
            let partURL = try Self.multipartURL(
                baseURL: baseURL,
                uploadId: uploadId,
                suffixSegments: ["part", "\(partNumber)"],
                sha256Query: sha256
            )
            var request = URLRequest(url: partURL)
            request.httpMethod = "PUT"
            request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
            request.setValue("application/octet-stream", forHTTPHeaderField: "Content-Type")
            let (data, http) = try await transport.send(request, body: chunk)
            guard (200..<300).contains(http.statusCode) else {
                throw WorkspaceError.sync("Multipart part \(partNumber) upload failed with HTTP \(http.statusCode)")
            }
            let decoded = try JSONDecoder().decode(MultipartPartResponse.self, from: data)
            let trimmedEtag = decoded.etag.trimmingCharacters(in: .whitespacesAndNewlines)
            guard decoded.partNumber == partNumber, !trimmedEtag.isEmpty else {
                throw WorkspaceError.sync("Multipart part \(partNumber) response invalid")
            }
            completedParts.append([
                "part_number": decoded.partNumber,
                "etag": trimmedEtag,
            ])
        }
        return completedParts
    }

    private func completeMultipartUpload(
        baseURL: URL,
        uploadId: String,
        token: String,
        descriptor: StagedShareBlobDescriptor,
        parts: [[String: Any]]
    ) async throws {
        let completeURL = try Self.multipartURL(
            baseURL: baseURL,
            uploadId: uploadId,
            suffixSegments: ["complete"]
        )
        var request = URLRequest(url: completeURL)
        request.httpMethod = "POST"
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        let bodyObj: [String: Any] = [
            "sha256": descriptor.sha256,
            "parts": parts,
            "mime_type": descriptor.mimeType,
            "byte_size": descriptor.byteSize,
        ]
        let bodyData = try JSONSerialization.data(withJSONObject: bodyObj, options: [.sortedKeys])
        let (data, http) = try await transport.send(request, body: bodyData)
        guard (200..<300).contains(http.statusCode) else {
            throw WorkspaceError.sync("Multipart complete failed with HTTP \(http.statusCode)")
        }
        let decoded = try JSONDecoder().decode(MultipartCompleteResponse.self, from: data)
        guard decoded.sha256 == descriptor.sha256, decoded.byteSize == descriptor.byteSize else {
            throw WorkspaceError.sync("Multipart complete metadata mismatch")
        }
    }

    private func bestEffortAbortMultipartUpload(
        baseURL: URL,
        uploadId: String,
        sha256: String,
        token: String
    ) async {
        guard let abortURL = try? Self.multipartURL(
            baseURL: baseURL,
            uploadId: uploadId,
            sha256Query: sha256
        ) else {
            return
        }
        var request = URLRequest(url: abortURL)
        request.httpMethod = "DELETE"
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        _ = try? await transport.send(request, body: nil)
    }

    private func uploadBytes(
        uploadURL: URL,
        baseURL: URL,
        token: String,
        bytes: Data
    ) async throws {
        var request = URLRequest(url: uploadURL)
        request.httpMethod = "PUT"
        if Self.isSameOrigin(uploadURL, as: baseURL) {
            request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }
        request.setValue("application/octet-stream", forHTTPHeaderField: "Content-Type")
        let (_, http) = try await transport.send(request, body: bytes)
        guard (200..<300).contains(http.statusCode) else {
            throw WorkspaceError.sync("Blob upload failed with HTTP \(http.statusCode)")
        }
    }

    private func commitBlob(
        commitURL: URL,
        baseURL: URL,
        token: String,
        descriptor: StagedShareBlobDescriptor
    ) async throws {
        var request = URLRequest(url: commitURL)
        request.httpMethod = "POST"
        if Self.isSameOrigin(commitURL, as: baseURL) {
            request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        let bodyObj: [String: Any] = [
            "sha256": descriptor.sha256,
            "mime_type": descriptor.mimeType,
            "byte_size": descriptor.byteSize,
            "is_encrypted": false,
        ]
        let bodyData = try JSONSerialization.data(withJSONObject: bodyObj, options: [.sortedKeys])
        let (_, http) = try await transport.send(request, body: bodyData)
        guard (200..<300).contains(http.statusCode) else {
            throw WorkspaceError.sync("Blob commit failed with HTTP \(http.statusCode)")
        }
    }
}

import Foundation
import TypicaCore

public enum ShareFlowError: Error, LocalizedError, Equatable, Sendable {
    case vaultItemNotShareable
    case invalidEndpoint
    case notSignedIn
    case invalidInput(String)
    case syncFailed(String)
    case offlineOrUnreachable(String)
    case httpError(status: Int, message: String)
    case decodingFailed

    public var errorDescription: String? {
        switch self {
        case .vaultItemNotShareable:
            return "Encrypted Privacy Vault items (e2ee_v1) cannot be publicly shared."
        case .invalidEndpoint:
            return "Enter a valid HTTPS server endpoint URL (or HTTP for localhost)."
        case .notSignedIn:
            return "Sign in or configure a bearer token to manage public shares."
        case .invalidInput(let message):
            return message
        case .syncFailed(let message):
            return "Failed to save and sync item before sharing: \(message)"
        case .offlineOrUnreachable(let message):
            return "Unable to reach server (offline or unreachable): \(message)"
        case .httpError(let status, let message):
            return "Server returned HTTP \(status): \(message)"
        case .decodingFailed:
            return "Unable to decode public share response."
        }
    }
}

public struct PublicShareRecord: Codable, Identifiable, Equatable, Hashable, Sendable {
    public var id: String { slug }
    public let slug: String
    public let itemId: String
    public let hasPassword: Bool
    public let expiresAt: Int64?
    public let allowDownload: Bool
    public let createdAt: Int64
    public let revokedAt: Int64?
    public let shareUrl: String

    enum CodingKeys: String, CodingKey {
        case slug
        case itemId = "item_id"
        case hasPassword = "has_password"
        case expiresAt = "expires_at"
        case allowDownload = "allow_download"
        case createdAt = "created_at"
        case revokedAt = "revoked_at"
        case shareUrl = "share_url"
    }

    public init(
        slug: String,
        itemId: String,
        hasPassword: Bool,
        expiresAt: Int64?,
        allowDownload: Bool,
        createdAt: Int64,
        revokedAt: Int64?,
        shareUrl: String
    ) {
        self.slug = slug
        self.itemId = itemId
        self.hasPassword = hasPassword
        self.expiresAt = expiresAt
        self.allowDownload = allowDownload
        self.createdAt = createdAt
        self.revokedAt = revokedAt
        self.shareUrl = shareUrl
    }

    public var isRevoked: Bool {
        revokedAt != nil
    }

    public func isExpired(at date: Date = Date()) -> Bool {
        guard let expiresAt else {
            return false
        }
        return Double(expiresAt) <= date.timeIntervalSince1970 * 1000.0
    }

    public func isActive(at date: Date = Date()) -> Bool {
        !isRevoked && !isExpired(at: date)
    }

    public func resolvedURL(endpoint: URL) -> URL {
        TypicaShareAPIClient.resolveShareURL(endpoint: endpoint, shareUrl: shareUrl, slug: slug)
    }
}

public struct CreatePublicShareRequest: Codable, Equatable, Sendable {
    public let itemId: String
    public let slug: String?
    public let password: String?
    public let expiresInSeconds: Int?
    public let expiresAt: Int64?
    public let allowDownload: Bool

    enum CodingKeys: String, CodingKey {
        case itemId = "item_id"
        case slug
        case password
        case expiresInSeconds = "expires_in_seconds"
        case expiresAt = "expires_at"
        case allowDownload = "allow_download"
    }

    public init(
        itemId: String,
        slug: String? = nil,
        password: String? = nil,
        expiresInSeconds: Int? = nil,
        expiresAt: Int64? = nil,
        allowDownload: Bool = true
    ) {
        let trimmedSlug = slug?.trimmingCharacters(in: .whitespacesAndNewlines)
        self.itemId = itemId.trimmingCharacters(in: .whitespacesAndNewlines)
        self.slug = (trimmedSlug?.isEmpty == false) ? trimmedSlug : nil
        self.password = (password?.isEmpty == false) ? password : nil
        self.expiresInSeconds = expiresInSeconds
        self.expiresAt = expiresAt
        self.allowDownload = allowDownload
    }
}

public struct PublicShareListResponse: Codable, Equatable, Sendable {
    public let shares: [PublicShareRecord]
}

public struct RevokePublicShareResponse: Codable, Equatable, Sendable {
    public let ok: Bool
    public let slug: String
    public let revokedAt: Int64

    enum CodingKeys: String, CodingKey {
        case ok
        case slug
        case revokedAt = "revoked_at"
    }
}

private struct ShareErrorBodyResponse: Decodable {
    let error: String?
    let message: String?
}

public struct TypicaShareAPIClient: Sendable {
    private static let slugPattern = "^[A-Za-z0-9_-]{4,64}$"
    private let transport: any AuthHTTPTransport

    public init(transport: any AuthHTTPTransport = URLSessionAuthTransport()) {
        self.transport = transport
    }

    public static func isValidSlug(_ slug: String) -> Bool {
        slug.range(of: slugPattern, options: .regularExpression) != nil
    }

    public static func resolveShareURL(endpoint: URL, shareUrl: String, slug: String) -> URL {
        let trimmedShareUrl = shareUrl.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmedShareUrl.lowercased().hasPrefix("https://") || trimmedShareUrl.lowercased().hasPrefix("http://"),
           let absolute = URL(string: trimmedShareUrl) {
            return absolute
        }
        let relativePath: String
        if !trimmedShareUrl.isEmpty {
            relativePath = trimmedShareUrl.hasPrefix("/") ? trimmedShareUrl : "/\(trimmedShareUrl)"
        } else {
            let allowed = CharacterSet.urlPathAllowed.subtracting(CharacterSet(charactersIn: "/"))
            let encodedSlug = slug.addingPercentEncoding(withAllowedCharacters: allowed) ?? slug
            relativePath = "/s/\(encodedSlug)"
        }
        if let resolved = URL(string: relativePath, relativeTo: endpoint)?.absoluteURL,
           let scheme = resolved.scheme?.lowercased(),
           scheme == "https" || scheme == "http" {
            return resolved
        }
        var components = URLComponents()
        components.scheme = endpoint.scheme
        components.host = endpoint.host
        components.port = endpoint.port
        components.path = relativePath
        return components.url ?? endpoint.appendingPathComponent("s").appendingPathComponent(slug)
    }

    public func listShares(
        endpoint: URL,
        token: String,
        itemId: String? = nil
    ) async throws -> [PublicShareRecord] {
        var components = URLComponents(
            url: endpoint.appendingPathComponent("v1/shares"),
            resolvingAgainstBaseURL: false
        )
        if let itemId {
            let trimmed = itemId.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                components?.queryItems = [URLQueryItem(name: "item_id", value: trimmed)]
            }
        }
        guard let targetURL = components?.url else {
            throw ShareFlowError.invalidEndpoint
        }
        var request = URLRequest(url: targetURL)
        request.httpMethod = "GET"
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        if !token.isEmpty {
            request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }
        let response: PublicShareListResponse = try await send(request)
        return response.shares
    }

    public func createShare(
        endpoint: URL,
        token: String,
        item: WorkspaceItem,
        slug: String? = nil,
        password: String? = nil,
        expiresInSeconds: Int? = nil,
        expiresAt: Int64? = nil,
        allowDownload: Bool = true
    ) async throws -> PublicShareRecord {
        let request = CreatePublicShareRequest(
            itemId: item.id,
            slug: slug,
            password: password,
            expiresInSeconds: expiresInSeconds,
            expiresAt: expiresAt,
            allowDownload: allowDownload
        )
        return try await createShare(
            endpoint: endpoint,
            token: token,
            request: request,
            encryptionMode: item.encryptionMode
        )
    }

    public func createShare(
        endpoint: URL,
        token: String,
        request payload: CreatePublicShareRequest,
        encryptionMode: EncryptionMode = .none
    ) async throws -> PublicShareRecord {
        guard encryptionMode != .e2eeV1 else {
            throw ShareFlowError.vaultItemNotShareable
        }
        guard !payload.itemId.isEmpty else {
            throw ShareFlowError.invalidInput("Select an item before creating a share link.")
        }
        if let slug = payload.slug, !Self.isValidSlug(slug) {
            throw ShareFlowError.invalidInput(
                "Custom slug must be 4-64 characters using letters, numbers, '-' or '_'."
            )
        }
        if payload.expiresInSeconds != nil && payload.expiresAt != nil {
            throw ShareFlowError.invalidInput(
                "Provide either a relative expiry duration or an explicit expiry timestamp."
            )
        }
        if let seconds = payload.expiresInSeconds, seconds < 1 || seconds > 315_360_000 {
            throw ShareFlowError.invalidInput("Expiry duration must be between 1 second and 10 years.")
        }

        let targetURL = endpoint.appendingPathComponent("v1/shares")
        var request = URLRequest(url: targetURL)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        if !token.isEmpty {
            request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }
        request.httpBody = try JSONEncoder().encode(payload)
        return try await send(request)
    }

    @discardableResult
    public func revokeShare(
        endpoint: URL,
        token: String,
        slug: String
    ) async throws -> RevokePublicShareResponse {
        let trimmed = slug.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            throw ShareFlowError.invalidInput("Share slug must not be empty.")
        }
        let allowed = CharacterSet.urlPathAllowed.subtracting(CharacterSet(charactersIn: "/"))
        let encodedSlug = trimmed.addingPercentEncoding(withAllowedCharacters: allowed) ?? trimmed
        let targetURL = endpoint.appendingPathComponent("v1/shares/\(encodedSlug)")
        var request = URLRequest(url: targetURL)
        request.httpMethod = "DELETE"
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        if !token.isEmpty {
            request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }
        return try await send(request)
    }

    private func send<T: Decodable>(_ request: URLRequest) async throws -> T {
        let data: Data
        let response: HTTPURLResponse
        do {
            (data, response) = try await transport.send(request)
        } catch let urlError as URLError {
            throw ShareFlowError.offlineOrUnreachable(urlError.localizedDescription)
        } catch let shareError as ShareFlowError {
            throw shareError
        } catch {
            throw ShareFlowError.offlineOrUnreachable(error.localizedDescription)
        }

        guard (200..<300).contains(response.statusCode) else {
            throw decodeError(status: response.statusCode, data: data)
        }
        do {
            return try JSONDecoder().decode(T.self, from: data)
        } catch {
            throw ShareFlowError.decodingFailed
        }
    }

    private func decodeError(status: Int, data: Data) -> ShareFlowError {
        if let decoded = try? JSONDecoder().decode(ShareErrorBodyResponse.self, from: data) {
            if let message = decoded.message, !message.isEmpty {
                return .httpError(status: status, message: message)
            }
            if let error = decoded.error, !error.isEmpty {
                return .httpError(status: status, message: error)
            }
        }
        let fallback = String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines)
        return .httpError(status: status, message: (fallback?.isEmpty == false ? fallback! : "Request failed"))
    }
}

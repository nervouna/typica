import Foundation
import TypicaCore

public protocol AuthHTTPTransport: Sendable {
    func send(_ request: URLRequest) async throws -> (Data, HTTPURLResponse)
}

public final class URLSessionAuthTransport: AuthHTTPTransport, @unchecked Sendable {
    private let session: URLSession

    public init(session: URLSession = .shared) {
        self.session = session
    }

    public func send(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        let (data, response) = try await session.data(for: request)
        guard let http = response as? HTTPURLResponse else {
            throw AuthFlowError.decodingFailed
        }
        return (data, http)
    }
}

public struct AuthOwnerInfo: Codable, Equatable, Sendable {
    public let username: String
}

public struct AuthSessionResponse: Codable, Equatable, Sendable {
    public let owner: AuthOwnerInfo
    public let token: String
    public let tokenId: String
    public let tokenType: String
    public let scopes: [String]
    public let expiresAt: Int64?

    enum CodingKeys: String, CodingKey {
        case owner
        case token
        case tokenId = "token_id"
        case tokenType = "token_type"
        case scopes
        case expiresAt = "expires_at"
    }
}

public enum AuthTokenType: String, CaseIterable, Codable, Sendable {
    case pat
    case mcp
    case session

    public var displayTitle: String {
        switch self {
        case .pat: return "PAT"
        case .mcp: return "MCP"
        case .session: return "Session"
        }
    }
}

public enum AuthTokenScope: String, CaseIterable, Codable, Sendable {
    case itemsRead = "items:read"
    case itemsWrite = "items:write"
    case search = "search"
    case aiRead = "ai:read"
    case owner = "owner"
}

public struct AuthTokenRecord: Codable, Identifiable, Equatable, Sendable {
    public let id: String
    public let name: String
    public let tokenType: String
    public let scopes: [String]
    public let folderScope: [String]?
    public let expiresAt: Int64?
    public let lastUsedAt: Int64?
    public let revokedAt: Int64?
    public let createdAt: Int64

    enum CodingKeys: String, CodingKey {
        case id
        case name
        case tokenType = "token_type"
        case scopes
        case folderScope = "folder_scope"
        case expiresAt = "expires_at"
        case lastUsedAt = "last_used_at"
        case revokedAt = "revoked_at"
        case createdAt = "created_at"
    }
}

public struct CreatedTokenResponse: Codable, Equatable, Sendable {
    public let id: String
    public let name: String
    public let token: String
    public let tokenType: String
    public let scopes: [String]
    public let folderScope: [String]?
    public let expiresAt: Int64?
    public let createdAt: Int64

    enum CodingKeys: String, CodingKey {
        case id
        case name
        case token
        case tokenType = "token_type"
        case scopes
        case folderScope = "folder_scope"
        case expiresAt = "expires_at"
        case createdAt = "created_at"
    }
}

public struct AuthTokenListResponse: Codable, Equatable, Sendable {
    public let tokens: [AuthTokenRecord]
}

public struct VaultParamsResponse: Codable, Equatable, Sendable {
    public let configured: Bool
    public let vaultKdfSalt: String?
    public let vaultKeyCheck: String?
    public let updatedAt: Int64?

    enum CodingKeys: String, CodingKey {
        case configured
        case vaultKdfSalt = "vault_kdf_salt"
        case vaultKeyCheck = "vault_key_check"
        case updatedAt = "updated_at"
    }
}

public struct PasskeyRegisterOptionsResponse: Decodable, Sendable {
    public struct Options: Decodable, Sendable {
        public struct RelyingParty: Decodable, Sendable {
            public let id: String?
            public let name: String
        }

        public struct User: Decodable, Sendable {
            public let id: String
            public let name: String
            public let displayName: String?
        }

        public struct CredentialDescriptor: Decodable, Sendable {
            public let id: String
        }

        public let challenge: String
        public let rp: RelyingParty
        public let user: User
        public let excludeCredentials: [CredentialDescriptor]?
    }

    public let challengeId: String
    public let expiresAt: Int64?
    public let options: Options

    enum CodingKeys: String, CodingKey {
        case challengeId = "challenge_id"
        case expiresAt = "expires_at"
        case options
    }
}

public struct PasskeyRegisterVerifyResponse: Codable, Equatable, Sendable {
    public let verified: Bool
    public let credentialId: String
    public let deviceName: String
    public let credentialDeviceType: String?
    public let credentialBackedUp: Bool?
    public let createdAt: Int64?

    enum CodingKeys: String, CodingKey {
        case verified
        case credentialId = "credential_id"
        case deviceName = "device_name"
        case credentialDeviceType = "credential_device_type"
        case credentialBackedUp = "credential_backed_up"
        case createdAt = "created_at"
    }
}

public struct PasskeyLoginOptionsResponse: Decodable, Sendable {
    public struct Options: Decodable, Sendable {
        public struct CredentialDescriptor: Decodable, Sendable {
            public let id: String
        }

        public let challenge: String
        public let rpId: String?
        public let allowCredentials: [CredentialDescriptor]?
    }

    public let challengeId: String
    public let expiresAt: Int64?
    public let options: Options

    enum CodingKeys: String, CodingKey {
        case challengeId = "challenge_id"
        case expiresAt = "expires_at"
        case options
    }
}

public struct PasskeyLoginVerifyResponse: Codable, Equatable, Sendable {
    public let verified: Bool
    public let owner: AuthOwnerInfo
    public let credentialId: String
    public let token: String
    public let tokenId: String
    public let tokenType: String
    public let scopes: [String]
    public let expiresAt: Int64?

    enum CodingKeys: String, CodingKey {
        case verified
        case owner
        case credentialId = "credential_id"
        case token
        case tokenId = "token_id"
        case tokenType = "token_type"
        case scopes
        case expiresAt = "expires_at"
    }
}

public struct PasskeyRecord: Codable, Identifiable, Equatable, Sendable {
    public let credentialId: String
    public let deviceName: String
    public let transports: [String]
    public let createdAt: Int64
    public let lastUsedAt: Int64?

    public var id: String { credentialId }

    enum CodingKeys: String, CodingKey {
        case credentialId = "credential_id"
        case deviceName = "device_name"
        case transports
        case createdAt = "created_at"
        case lastUsedAt = "last_used_at"
    }

    public init(
        credentialId: String,
        deviceName: String,
        transports: [String],
        createdAt: Int64,
        lastUsedAt: Int64?
    ) {
        self.credentialId = credentialId
        self.deviceName = deviceName
        self.transports = transports
        self.createdAt = createdAt
        self.lastUsedAt = lastUsedAt
    }
}

public struct PasskeyListResponse: Codable, Equatable, Sendable {
    public let passkeys: [PasskeyRecord]

    public init(passkeys: [PasskeyRecord]) {
        self.passkeys = passkeys
    }
}

public struct RevokePasskeyResponse: Codable, Equatable, Sendable {
    public let ok: Bool
    public let credentialId: String
    public let deleted: Bool

    enum CodingKeys: String, CodingKey {
        case ok
        case credentialId = "credential_id"
        case deleted
    }

    public init(ok: Bool, credentialId: String, deleted: Bool) {
        self.ok = ok
        self.credentialId = credentialId
        self.deleted = deleted
    }
}

public struct ChangePasswordRequest: Codable, Equatable, Sendable {
    public let currentPassword: String
    public let newPassword: String
    public let revokeOtherSessions: Bool

    enum CodingKeys: String, CodingKey {
        case currentPassword = "current_password"
        case newPassword = "new_password"
        case revokeOtherSessions = "revoke_other_sessions"
    }

    public init(
        currentPassword: String,
        newPassword: String,
        revokeOtherSessions: Bool = true
    ) {
        self.currentPassword = currentPassword
        self.newPassword = newPassword
        self.revokeOtherSessions = revokeOtherSessions
    }
}

public struct ChangePasswordResponse: Codable, Equatable, Sendable {
    public let ok: Bool
    public let updatedAt: Int64
    public let revokedSessions: Int

    enum CodingKeys: String, CodingKey {
        case ok
        case updatedAt = "updated_at"
        case revokedSessions = "revoked_sessions"
    }

    public init(ok: Bool, updatedAt: Int64, revokedSessions: Int) {
        self.ok = ok
        self.updatedAt = updatedAt
        self.revokedSessions = revokedSessions
    }
}

private struct ErrorBodyResponse: Decodable {
    let error: String?
    let message: String?
    let retryAfterSeconds: Int?

    enum CodingKeys: String, CodingKey {
        case error
        case message
        case retryAfterSeconds = "retry_after_seconds"
    }
}

public struct TypicaAuthAPIClient: Sendable {
    private let transport: any AuthHTTPTransport

    public init(transport: any AuthHTTPTransport = URLSessionAuthTransport()) {
        self.transport = transport
    }

    public static func normalizeEndpoint(_ raw: String) throws -> URL {
        guard let url = TypicaEndpointValidator.normalizedEndpointURL(raw) else {
            throw AuthFlowError.invalidEndpoint
        }
        return url
    }

    public func loginWithPassword(
        endpoint: URL,
        username: String,
        password: String,
        deviceName: String?
    ) async throws -> AuthSessionResponse {
        var body: [String: Any] = [
            "username": username,
            "password": password,
        ]
        if let deviceName, !deviceName.isEmpty {
            body["device_name"] = deviceName
        }
        return try await sendJSON(
            endpoint: endpoint,
            path: "/v1/auth/login/password",
            method: "POST",
            token: nil,
            bodyObject: body
        )
    }

    public func setupOwner(
        endpoint: URL,
        username: String,
        password: String,
        bootstrapSecret: String?,
        deviceName: String?
    ) async throws -> AuthSessionResponse {
        var body: [String: Any] = [
            "username": username,
            "password": password,
        ]
        if let deviceName, !deviceName.isEmpty {
            body["device_name"] = deviceName
        }
        if let bootstrapSecret, !bootstrapSecret.isEmpty {
            body["bootstrap_secret"] = bootstrapSecret
        }
        return try await sendJSON(
            endpoint: endpoint,
            path: "/v1/auth/setup",
            method: "POST",
            token: nil,
            bodyObject: body
        )
    }

    public func logout(endpoint: URL, token: String) async throws {
        let _: [String: Bool] = try await sendEmptyOrIgnorable(
            endpoint: endpoint,
            path: "/v1/auth/logout",
            method: "POST",
            token: token
        )
    }

    public func fetchPasskeyRegistrationOptions(
        endpoint: URL,
        token: String
    ) async throws -> PasskeyRegisterOptionsResponse {
        try await sendJSON(
            endpoint: endpoint,
            path: "/v1/auth/passkey/register/options",
            method: "POST",
            token: token,
            bodyObject: [:]
        )
    }

    public func verifyPasskeyRegistration(
        endpoint: URL,
        token: String,
        body: [String: Any]
    ) async throws -> PasskeyRegisterVerifyResponse {
        try await sendJSON(
            endpoint: endpoint,
            path: "/v1/auth/passkey/register/verify",
            method: "POST",
            token: token,
            bodyObject: body
        )
    }

    public func fetchPasskeyLoginOptions(endpoint: URL) async throws -> PasskeyLoginOptionsResponse {
        try await sendJSON(
            endpoint: endpoint,
            path: "/v1/auth/passkey/login/options",
            method: "POST",
            token: nil,
            bodyObject: [:]
        )
    }

    public func verifyPasskeyLogin(
        endpoint: URL,
        body: [String: Any]
    ) async throws -> PasskeyLoginVerifyResponse {
        try await sendJSON(
            endpoint: endpoint,
            path: "/v1/auth/passkey/login/verify",
            method: "POST",
            token: nil,
            bodyObject: body
        )
    }

    public func listPasskeys(endpoint: URL, token: String) async throws -> [PasskeyRecord] {
        let res: PasskeyListResponse = try await sendJSON(
            endpoint: endpoint,
            path: "/v1/auth/passkeys",
            method: "GET",
            token: token,
            bodyObject: nil
        )
        return res.passkeys
    }

    @discardableResult
    public func revokePasskey(endpoint: URL, token: String, id: String) async throws -> RevokePasskeyResponse {
        let encodedId = Self.percentEncodePathSegment(id)
        return try await sendJSON(
            endpoint: endpoint,
            path: "/v1/auth/passkeys/\(encodedId)",
            method: "DELETE",
            token: token,
            bodyObject: nil
        )
    }

    public func changePassword(
        endpoint: URL,
        token: String,
        request: ChangePasswordRequest
    ) async throws -> ChangePasswordResponse {
        try await sendJSON(
            endpoint: endpoint,
            path: "/v1/auth/password",
            method: "PUT",
            token: token,
            bodyObject: [
                "current_password": request.currentPassword,
                "new_password": request.newPassword,
                "revoke_other_sessions": request.revokeOtherSessions,
            ]
        )
    }

    public func changePassword(
        endpoint: URL,
        token: String,
        currentPassword: String,
        newPassword: String,
        revokeOtherSessions: Bool = true
    ) async throws -> ChangePasswordResponse {
        try await changePassword(
            endpoint: endpoint,
            token: token,
            request: ChangePasswordRequest(
                currentPassword: currentPassword,
                newPassword: newPassword,
                revokeOtherSessions: revokeOtherSessions
            )
        )
    }

    public func listTokens(endpoint: URL, token: String) async throws -> [AuthTokenRecord] {
        let res: AuthTokenListResponse = try await sendJSON(
            endpoint: endpoint,
            path: "/v1/auth/tokens",
            method: "GET",
            token: token,
            bodyObject: nil
        )
        return res.tokens
    }

    public func createToken(
        endpoint: URL,
        token: String,
        name: String,
        tokenType: AuthTokenType,
        scopes: [AuthTokenScope],
        folderScope: [String]? = nil,
        expiresInSeconds: Int? = nil
    ) async throws -> CreatedTokenResponse {
        var body: [String: Any] = [
            "name": name,
            "token_type": tokenType.rawValue,
            "scopes": scopes.map(\.rawValue),
        ]
        if let folderScope, !folderScope.isEmpty {
            body["folder_scope"] = folderScope
        }
        if let expiresInSeconds {
            body["expires_in_seconds"] = expiresInSeconds
        }
        return try await sendJSON(
            endpoint: endpoint,
            path: "/v1/auth/tokens",
            method: "POST",
            token: token,
            bodyObject: body
        )
    }

    public func revokeToken(endpoint: URL, token: String, id: String) async throws {
        let encodedId = Self.percentEncodePathSegment(id)
        let _: [String: Bool] = try await sendEmptyOrIgnorable(
            endpoint: endpoint,
            path: "/v1/auth/tokens/\(encodedId)",
            method: "DELETE",
            token: token
        )
    }

    private static func percentEncodePathSegment(_ value: String) -> String {
        let allowed = CharacterSet.urlPathAllowed.subtracting(CharacterSet(charactersIn: "/+"))
        return value.addingPercentEncoding(withAllowedCharacters: allowed) ?? value
    }

    public func fetchVaultParams(endpoint: URL, token: String) async throws -> VaultParamsResponse {
        try await sendJSON(
            endpoint: endpoint,
            path: "/v1/auth/vault/params",
            method: "GET",
            token: token,
            bodyObject: nil
        )
    }

    public func setupVaultParams(
        endpoint: URL,
        token: String,
        vaultKdfSalt: String,
        vaultKeyCheck: String,
        overwrite: Bool = false
    ) async throws -> VaultParamsResponse {
        try await sendJSON(
            endpoint: endpoint,
            path: "/v1/auth/vault/setup",
            method: "PUT",
            token: token,
            bodyObject: [
                "vault_kdf_salt": vaultKdfSalt,
                "vault_key_check": vaultKeyCheck,
                "overwrite": overwrite,
            ]
        )
    }

    private func makeRequest(
        endpoint: URL,
        path: String,
        method: String,
        token: String?,
        bodyObject: [String: Any]?
    ) throws -> URLRequest {
        guard var components = URLComponents(url: endpoint, resolvingAgainstBaseURL: false) else {
            throw AuthFlowError.invalidEndpoint
        }
        let basePath = components.percentEncodedPath
        let trimmedBase = basePath == "/" ? "" : basePath.replacingOccurrences(of: "/+$", with: "", options: .regularExpression)
        let trimmedPath = path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        components.percentEncodedPath = trimmedPath.isEmpty ? (trimmedBase.isEmpty ? "/" : trimmedBase) : "\(trimmedBase)/\(trimmedPath)"
        guard let targetURL = components.url else {
            throw AuthFlowError.invalidEndpoint
        }
        var request = URLRequest(url: targetURL)
        request.httpMethod = method
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        if let token, !token.isEmpty {
            request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }
        if let bodyObject {
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
            request.httpBody = try JSONSerialization.data(withJSONObject: bodyObject, options: [.sortedKeys])
        }
        return request
    }

    private func sendJSON<T: Decodable>(
        endpoint: URL,
        path: String,
        method: String,
        token: String?,
        bodyObject: [String: Any]?
    ) async throws -> T {
        let request = try makeRequest(
            endpoint: endpoint,
            path: path,
            method: method,
            token: token,
            bodyObject: bodyObject
        )
        let (data, response) = try await transport.send(request)
        guard (200..<300).contains(response.statusCode) else {
            throw decodeError(status: response.statusCode, data: data, response: response)
        }
        do {
            return try JSONDecoder().decode(T.self, from: data)
        } catch {
            throw AuthFlowError.decodingFailed
        }
    }

    private func sendEmptyOrIgnorable(
        endpoint: URL,
        path: String,
        method: String,
        token: String
    ) async throws -> [String: Bool] {
        let request = try makeRequest(
            endpoint: endpoint,
            path: path,
            method: method,
            token: token,
            bodyObject: nil
        )
        let (data, response) = try await transport.send(request)
        guard (200..<300).contains(response.statusCode) else {
            throw decodeError(status: response.statusCode, data: data, response: response)
        }
        return [:]
    }

    private func decodeError(status: Int, data: Data, response: HTTPURLResponse) -> AuthFlowError {
        let decoded = try? JSONDecoder().decode(ErrorBodyResponse.self, from: data)
        var baseMessage: String?
        if let message = decoded?.message, !message.isEmpty {
            baseMessage = message
        } else if let error = decoded?.error, !error.isEmpty {
            baseMessage = error
        }
        if baseMessage == nil {
            let fallback = String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines)
            baseMessage = (fallback?.isEmpty == false ? fallback! : "Request failed")
        }
        var finalMessage = baseMessage ?? "Request failed"
        if status == 429 {
            let headerRetry = response.value(forHTTPHeaderField: "Retry-After").flatMap { Int($0.trimmingCharacters(in: .whitespacesAndNewlines)) }
            let retryAfter = decoded?.retryAfterSeconds ?? headerRetry
            if let retryAfter, retryAfter > 0, !finalMessage.contains("\(retryAfter)") {
                finalMessage += " (retry after \(retryAfter)s)"
            }
        }
        return .httpError(status: status, message: finalMessage)
    }
}

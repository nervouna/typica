import Foundation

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

private struct ErrorBodyResponse: Decodable {
    let error: String?
    let message: String?
}

public struct TypicaAuthAPIClient: Sendable {
    private let transport: any AuthHTTPTransport

    public init(transport: any AuthHTTPTransport = URLSessionAuthTransport()) {
        self.transport = transport
    }

    public static func normalizeEndpoint(_ raw: String) throws -> URL {
        var trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        while trimmed.hasSuffix("/") {
            trimmed.removeLast()
        }
        guard let url = URL(string: trimmed),
              let scheme = url.scheme?.lowercased(),
              (scheme == "https" || scheme == "http"),
              let host = url.host,
              !host.isEmpty else {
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
        let allowed = CharacterSet.urlPathAllowed.subtracting(CharacterSet(charactersIn: "/"))
        let encodedId = id.addingPercentEncoding(withAllowedCharacters: allowed) ?? id
        let _: [String: Bool] = try await sendEmptyOrIgnorable(
            endpoint: endpoint,
            path: "/v1/auth/tokens/\(encodedId)",
            method: "DELETE",
            token: token
        )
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
        let targetURL = endpoint.appendingPathComponent(path.trimmingCharacters(in: CharacterSet(charactersIn: "/")))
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
            throw decodeError(status: response.statusCode, data: data)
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
            throw decodeError(status: response.statusCode, data: data)
        }
        return [:]
    }

    private func decodeError(status: Int, data: Data) -> AuthFlowError {
        if let decoded = try? JSONDecoder().decode(ErrorBodyResponse.self, from: data),
           let msg = decoded.error ?? decoded.message,
           !msg.isEmpty {
            return .httpError(status: status, message: msg)
        }
        let fallback = String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines)
        return .httpError(status: status, message: (fallback?.isEmpty == false ? fallback! : "Request failed"))
    }
}

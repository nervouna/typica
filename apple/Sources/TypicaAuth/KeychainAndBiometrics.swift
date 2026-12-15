import Foundation
import LocalAuthentication
import Security
import TypicaCore

public enum TypicaKeychainAccounts {
    public static let bearerToken = "auth.bearer_token"
    public static let vaultPassphrase = "vault.passphrase"
}

public enum AuthFlowError: Error, LocalizedError, Equatable, Sendable {
    case invalidEndpoint
    case invalidInput(String)
    case httpError(status: Int, message: String)
    case decodingFailed
    case keychainError(Int32)
    case biometricsUnavailable
    case biometricsFailed(String)
    case passkeyCancelled
    case passkeyFailed(String)
    case notSignedIn
    case vaultNotConfigured
    case vaultAlreadyConfiguredOnServer

    public var errorDescription: String? {
        switch self {
        case .invalidEndpoint:
            return "Enter a valid HTTPS server endpoint URL (or HTTP for localhost)."
        case .invalidInput(let message):
            return message
        case .httpError(let status, let message):
            return "Server returned HTTP \(status): \(message)"
        case .decodingFailed:
            return "Unable to decode server response."
        case .keychainError(let status):
            return "Keychain operation failed with status \(status)."
        case .biometricsUnavailable:
            return "Biometric authentication is unavailable on this device."
        case .biometricsFailed(let message):
            return message
        case .passkeyCancelled:
            return "Passkey authentication was cancelled."
        case .passkeyFailed(let message):
            return message
        case .notSignedIn:
            return "Sign in or configure a bearer token first."
        case .vaultNotConfigured:
            return "Privacy Vault is not configured on the server yet."
        case .vaultAlreadyConfiguredOnServer:
            return "Privacy Vault is already configured on the server. Import the existing server vault parameters instead."
        }
    }
}

public protocol KeychainStoring: Sendable {
    func saveSecret(_ data: Data, account: String, requireBiometry: Bool) throws
    func readSecret(account: String) throws -> Data?
    func deleteSecret(account: String) throws
}

public extension KeychainStoring {
    func saveString(_ value: String, account: String, requireBiometry: Bool) throws {
        guard let data = value.data(using: .utf8) else {
            throw AuthFlowError.invalidInput("Unable to encode secret as UTF-8")
        }
        try saveSecret(data, account: account, requireBiometry: requireBiometry)
    }

    func readString(account: String) throws -> String? {
        guard let data = try readSecret(account: account) else {
            return nil
        }
        return String(data: data, encoding: .utf8)
    }
}

public final class SystemKeychainStore: KeychainStoring, @unchecked Sendable {
    private let service: String

    public init(service: String = TypicaAppIdentity.bundleIdentifier) {
        self.service = service
    }

    public func saveSecret(_ data: Data, account: String, requireBiometry: Bool) throws {
        try deleteSecret(account: account)
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecValueData as String: data,
        ]
        if requireBiometry {
            var error: Unmanaged<CFError>?
            guard let access = SecAccessControlCreateWithFlags(
                nil,
                kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
                .biometryCurrentSet,
                &error
            ) else {
                throw AuthFlowError.keychainError(errSecParam)
            }
            query[kSecAttrAccessControl as String] = access
        } else {
            query[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        }
        let status = SecItemAdd(query as CFDictionary, nil)
        guard status == errSecSuccess else {
            throw AuthFlowError.keychainError(status)
        }
    }

    public func readSecret(account: String) throws -> Data? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound {
            return nil
        }
        guard status == errSecSuccess else {
            throw AuthFlowError.keychainError(status)
        }
        return result as? Data
    }

    public func deleteSecret(account: String) throws {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw AuthFlowError.keychainError(status)
        }
    }
}

public final class InMemoryKeychainStore: KeychainStoring, @unchecked Sendable {
    private let lock = NSLock()
    private var secrets: [String: (data: Data, requireBiometry: Bool)] = [:]

    public init() {}

    public func saveSecret(_ data: Data, account: String, requireBiometry: Bool) throws {
        lock.lock()
        defer { lock.unlock() }
        secrets[account] = (data, requireBiometry)
    }

    public func readSecret(account: String) throws -> Data? {
        lock.lock()
        defer { lock.unlock() }
        return secrets[account]?.data
    }

    public func deleteSecret(account: String) throws {
        lock.lock()
        defer { lock.unlock() }
        secrets.removeValue(forKey: account)
    }

    public func requiresBiometry(account: String) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return secrets[account]?.requireBiometry ?? false
    }
}

public final class SystemBiometricAuthenticator: TypicaBiometricEvaluating, @unchecked Sendable {
    public init() {}

    public func canEvaluateBiometrics() -> Bool {
        let context = LAContext()
        var error: NSError?
        return context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: &error)
    }

    public func evaluateBiometrics(reason: String) async throws -> Bool {
        let context = LAContext()
        var authError: NSError?
        guard context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: &authError) else {
            throw AuthFlowError.biometricsUnavailable
        }
        return try await withCheckedThrowingContinuation { continuation in
            context.evaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, localizedReason: reason) { success, error in
                if let error {
                    continuation.resume(throwing: AuthFlowError.biometricsFailed(error.localizedDescription))
                    return
                }
                continuation.resume(returning: success)
            }
        }
    }
}

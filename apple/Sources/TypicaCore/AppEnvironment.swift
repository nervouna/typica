import Foundation

#if os(macOS)
import Security
#endif

public enum TypicaAppIdentity {
    public static let bundleIdentifier = "io.damao.typica"
    public static let appGroupIdentifier = "group.io.damao.typica"

    public static func resolveStorageBaseURL(
        overrideBaseURL: URL? = nil,
        fileManager: FileManager = .default
    ) -> URL {
        resolveStorageBaseURL(
            overrideBaseURL: overrideBaseURL,
            fileManager: fileManager,
            applicationGroups: currentApplicationGroups
        )
    }

    static func resolveStorageBaseURL(
        overrideBaseURL: URL? = nil,
        fileManager: FileManager,
        applicationGroups: () -> [String]?
    ) -> URL {
        if let overrideBaseURL {
            return overrideBaseURL
        }
        #if os(macOS)
        let canUseAppGroup = applicationGroups()?.contains(appGroupIdentifier) == true
        #else
        let canUseAppGroup = true
        #endif
        if canUseAppGroup, let groupURL = fileManager.containerURL(
            forSecurityApplicationGroupIdentifier: appGroupIdentifier
        ) {
            return groupURL
        }
        let support = fileManager.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? fileManager.temporaryDirectory
        return support.appendingPathComponent("Typica", isDirectory: true)
    }

    private static func currentApplicationGroups() -> [String]? {
        #if os(macOS)
        guard let task = SecTaskCreateFromSelf(nil) else {
            return nil
        }
        return SecTaskCopyValueForEntitlement(
            task,
            "com.apple.security.application-groups" as CFString,
            nil
        ) as? [String]
        #else
        return nil
        #endif
    }
}

public protocol TypicaBiometricEvaluating: Sendable {
    func canEvaluateBiometrics() -> Bool
    func evaluateBiometrics(reason: String) async throws -> Bool
}

public enum TypicaEndpointValidator {
    private static let loopbackHosts: Set<String> = ["localhost", "127.0.0.1", "::1", "[::1]"]

    public static func isAllowed(_ url: URL) -> Bool {
        guard let scheme = url.scheme?.lowercased(),
              let rawHost = url.host ?? URLComponents(url: url, resolvingAgainstBaseURL: false)?.host else {
            return false
        }
        let host = rawHost.lowercased()
        guard !host.isEmpty else {
            return false
        }
        if scheme == "https" {
            return true
        }
        if scheme == "http" {
            return loopbackHosts.contains(host)
        }
        return false
    }

    public static func normalizedEndpointURL(_ raw: String) -> URL? {
        var trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        while trimmed.hasSuffix("/") {
            trimmed.removeLast()
        }
        guard let url = URL(string: trimmed), isAllowed(url) else {
            return nil
        }
        return url
    }
}

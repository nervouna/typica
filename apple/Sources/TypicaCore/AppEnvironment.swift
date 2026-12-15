import Foundation

public enum TypicaAppIdentity {
    public static let bundleIdentifier = "io.damao.typica"
    public static let appGroupIdentifier = "group.io.damao.typica"

    public static func resolveStorageBaseURL(
        overrideBaseURL: URL? = nil,
        fileManager: FileManager = .default
    ) -> URL {
        if let overrideBaseURL {
            return overrideBaseURL
        }
        if let groupURL = fileManager.containerURL(
            forSecurityApplicationGroupIdentifier: appGroupIdentifier
        ) {
            return groupURL
        }
        let support = fileManager.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? fileManager.temporaryDirectory
        return support.appendingPathComponent("Typica", isDirectory: true)
    }
}

public protocol TypicaBiometricEvaluating: Sendable {
    func canEvaluateBiometrics() -> Bool
    func evaluateBiometrics(reason: String) async throws -> Bool
}

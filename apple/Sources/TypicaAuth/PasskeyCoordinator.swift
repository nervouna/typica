import AuthenticationServices
import Foundation

#if canImport(AppKit)
import AppKit
#elseif canImport(UIKit)
import UIKit
#endif

public enum Base64URLCodec {
    public static func encode(_ data: Data) -> String {
        data.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }

    public static func decode(_ encoded: String) -> Data? {
        var base64 = encoded
            .replacingOccurrences(of: "-", with: "+")
            .replacingOccurrences(of: "_", with: "/")
        let remainder = base64.count % 4
        if remainder > 0 {
            base64 += String(repeating: "=", count: 4 - remainder)
        }
        return Data(base64Encoded: base64)
    }
}

public struct PasskeyRegistrationChallenge: Equatable, Sendable {
    public let challengeId: String
    public let rpId: String
    public let challenge: Data
    public let userID: Data
    public let userName: String

    public init(
        challengeId: String,
        rpId: String,
        challenge: Data,
        userID: Data,
        userName: String
    ) {
        self.challengeId = challengeId
        self.rpId = rpId
        self.challenge = challenge
        self.userID = userID
        self.userName = userName
    }
}

public struct PasskeyAssertionChallenge: Equatable, Sendable {
    public let challengeId: String
    public let rpId: String
    public let challenge: Data
    public let allowCredentialIDs: [Data]

    public init(
        challengeId: String,
        rpId: String,
        challenge: Data,
        allowCredentialIDs: [Data]
    ) {
        self.challengeId = challengeId
        self.rpId = rpId
        self.challenge = challenge
        self.allowCredentialIDs = allowCredentialIDs
    }
}

public struct PasskeyRegistrationCredential: Equatable, Sendable {
    public let credentialID: Data
    public let rawClientDataJSON: Data
    public let rawAttestationObject: Data

    public init(
        credentialID: Data,
        rawClientDataJSON: Data,
        rawAttestationObject: Data
    ) {
        self.credentialID = credentialID
        self.rawClientDataJSON = rawClientDataJSON
        self.rawAttestationObject = rawAttestationObject
    }
}

public struct PasskeyAssertionCredential: Equatable, Sendable {
    public let credentialID: Data
    public let rawClientDataJSON: Data
    public let rawAuthenticatorData: Data
    public let signature: Data
    public let userID: Data?

    public init(
        credentialID: Data,
        rawClientDataJSON: Data,
        rawAuthenticatorData: Data,
        signature: Data,
        userID: Data?
    ) {
        self.credentialID = credentialID
        self.rawClientDataJSON = rawClientDataJSON
        self.rawAuthenticatorData = rawAuthenticatorData
        self.signature = signature
        self.userID = userID
    }
}

public protocol PasskeyAuthorizing: Sendable {
    func registerPasskey(challenge: PasskeyRegistrationChallenge) async throws -> PasskeyRegistrationCredential
    func signInWithPasskey(challenge: PasskeyAssertionChallenge) async throws -> PasskeyAssertionCredential
}

@MainActor
private final class PasskeyAuthorizationDelegate: NSObject, ASAuthorizationControllerDelegate, ASAuthorizationControllerPresentationContextProviding {
    private var registrationContinuation: CheckedContinuation<PasskeyRegistrationCredential, Error>?
    private var assertionContinuation: CheckedContinuation<PasskeyAssertionCredential, Error>?
    private var activeController: ASAuthorizationController?

    func performRegistration(
        challenge: PasskeyRegistrationChallenge
    ) async throws -> PasskeyRegistrationCredential {
        let provider = ASAuthorizationPlatformPublicKeyCredentialProvider(relyingPartyIdentifier: challenge.rpId)
        let request = provider.createCredentialRegistrationRequest(
            challenge: challenge.challenge,
            name: challenge.userName,
            userID: challenge.userID
        )
        return try await withCheckedThrowingContinuation { continuation in
            self.registrationContinuation = continuation
            let controller = ASAuthorizationController(authorizationRequests: [request])
            controller.delegate = self
            controller.presentationContextProvider = self
            self.activeController = controller
            controller.performRequests()
        }
    }

    func performAssertion(
        challenge: PasskeyAssertionChallenge
    ) async throws -> PasskeyAssertionCredential {
        let provider = ASAuthorizationPlatformPublicKeyCredentialProvider(relyingPartyIdentifier: challenge.rpId)
        let request = provider.createCredentialAssertionRequest(challenge: challenge.challenge)
        if !challenge.allowCredentialIDs.isEmpty {
            request.allowedCredentials = challenge.allowCredentialIDs.map {
                ASAuthorizationPlatformPublicKeyCredentialDescriptor(credentialID: $0)
            }
        }
        return try await withCheckedThrowingContinuation { continuation in
            self.assertionContinuation = continuation
            let controller = ASAuthorizationController(authorizationRequests: [request])
            controller.delegate = self
            controller.presentationContextProvider = self
            self.activeController = controller
            controller.performRequests()
        }
    }

    nonisolated func authorizationController(
        controller: ASAuthorizationController,
        didCompleteWithAuthorization authorization: ASAuthorization
    ) {
        let credential = authorization.credential
        if let registration = credential as? ASAuthorizationPlatformPublicKeyCredentialRegistration {
            guard let attestation = registration.rawAttestationObject else {
                Task { @MainActor in
                    self.finishWithError(AuthFlowError.passkeyFailed("Missing attestation object"))
                }
                return
            }
            let payload = PasskeyRegistrationCredential(
                credentialID: registration.credentialID,
                rawClientDataJSON: registration.rawClientDataJSON,
                rawAttestationObject: attestation
            )
            Task { @MainActor in
                self.activeController = nil
                let cont = self.registrationContinuation
                self.registrationContinuation = nil
                cont?.resume(returning: payload)
            }
            return
        }

        if let assertion = credential as? ASAuthorizationPlatformPublicKeyCredentialAssertion {
            let payload = PasskeyAssertionCredential(
                credentialID: assertion.credentialID,
                rawClientDataJSON: assertion.rawClientDataJSON,
                rawAuthenticatorData: assertion.rawAuthenticatorData,
                signature: assertion.signature,
                userID: assertion.userID
            )
            Task { @MainActor in
                self.activeController = nil
                let cont = self.assertionContinuation
                self.assertionContinuation = nil
                cont?.resume(returning: payload)
            }
            return
        }

        Task { @MainActor in
            self.finishWithError(AuthFlowError.passkeyFailed("Unexpected authorization credential type"))
        }
    }

    nonisolated func authorizationController(
        controller: ASAuthorizationController,
        didCompleteWithError error: Error
    ) {
        let nsError = error as NSError
        let mapped: AuthFlowError
        if nsError.domain == ASAuthorizationError.errorDomain,
           nsError.code == ASAuthorizationError.canceled.rawValue {
            mapped = .passkeyCancelled
        } else {
            mapped = .passkeyFailed(error.localizedDescription)
        }
        Task { @MainActor in
            self.finishWithError(mapped)
        }
    }

    private func finishWithError(_ error: Error) {
        activeController = nil
        if let cont = registrationContinuation {
            registrationContinuation = nil
            cont.resume(throwing: error)
        }
        if let cont = assertionContinuation {
            assertionContinuation = nil
            cont.resume(throwing: error)
        }
    }

    func presentationAnchor(for controller: ASAuthorizationController) -> ASPresentationAnchor {
        #if canImport(AppKit)
        return NSApplication.shared.keyWindow ?? NSApplication.shared.windows.first ?? ASPresentationAnchor()
        #elseif canImport(UIKit)
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        let activeWindow = scenes
            .filter { $0.activationState == .foregroundActive }
            .flatMap(\.windows)
            .first(where: \.isKeyWindow)
            ?? scenes.flatMap(\.windows).first
        return activeWindow ?? ASPresentationAnchor()
        #endif
    }
}

public final class SystemPasskeyAuthorizer: PasskeyAuthorizing, @unchecked Sendable {
    public init() {}

    public func registerPasskey(
        challenge: PasskeyRegistrationChallenge
    ) async throws -> PasskeyRegistrationCredential {
        let delegate = await MainActor.run { PasskeyAuthorizationDelegate() }
        return try await delegate.performRegistration(challenge: challenge)
    }

    public func signInWithPasskey(
        challenge: PasskeyAssertionChallenge
    ) async throws -> PasskeyAssertionCredential {
        let delegate = await MainActor.run { PasskeyAuthorizationDelegate() }
        return try await delegate.performAssertion(challenge: challenge)
    }
}

public struct PasskeyCoordinator: Sendable {
    private let apiClient: TypicaAuthAPIClient
    private let authorizer: any PasskeyAuthorizing

    public init(
        apiClient: TypicaAuthAPIClient = TypicaAuthAPIClient(),
        authorizer: any PasskeyAuthorizing = SystemPasskeyAuthorizer()
    ) {
        self.apiClient = apiClient
        self.authorizer = authorizer
    }

    public func registerPasskey(
        endpoint: URL,
        token: String,
        deviceName: String
    ) async throws -> PasskeyRegisterVerifyResponse {
        let optionsResponse = try await apiClient.fetchPasskeyRegistrationOptions(
            endpoint: endpoint,
            token: token
        )
        let rpId = optionsResponse.options.rp.id ?? endpoint.host ?? ""
        guard !rpId.isEmpty,
              let challengeData = Base64URLCodec.decode(optionsResponse.options.challenge),
              let userIdData = Base64URLCodec.decode(optionsResponse.options.user.id) else {
            throw AuthFlowError.decodingFailed
        }
        let challenge = PasskeyRegistrationChallenge(
            challengeId: optionsResponse.challengeId,
            rpId: rpId,
            challenge: challengeData,
            userID: userIdData,
            userName: optionsResponse.options.user.name
        )
        let credential = try await authorizer.registerPasskey(challenge: challenge)
        let credIdEncoded = Base64URLCodec.encode(credential.credentialID)
        let verifyBody: [String: Any] = [
            "challenge_id": optionsResponse.challengeId,
            "device_name": deviceName,
            "response": [
                "id": credIdEncoded,
                "rawId": credIdEncoded,
                "type": "public-key",
                "authenticatorAttachment": "platform",
                "clientExtensionResults": [:],
                "response": [
                    "clientDataJSON": Base64URLCodec.encode(credential.rawClientDataJSON),
                    "attestationObject": Base64URLCodec.encode(credential.rawAttestationObject),
                    "transports": ["internal"],
                ],
            ],
        ]
        return try await apiClient.verifyPasskeyRegistration(
            endpoint: endpoint,
            token: token,
            body: verifyBody
        )
    }

    public func signInWithPasskey(endpoint: URL) async throws -> PasskeyLoginVerifyResponse {
        let optionsResponse = try await apiClient.fetchPasskeyLoginOptions(endpoint: endpoint)
        let rpId = optionsResponse.options.rpId ?? endpoint.host ?? ""
        guard !rpId.isEmpty,
              let challengeData = Base64URLCodec.decode(optionsResponse.options.challenge) else {
            throw AuthFlowError.decodingFailed
        }
        let allowedIDs: [Data] = (optionsResponse.options.allowCredentials ?? []).compactMap {
            Base64URLCodec.decode($0.id)
        }
        let challenge = PasskeyAssertionChallenge(
            challengeId: optionsResponse.challengeId,
            rpId: rpId,
            challenge: challengeData,
            allowCredentialIDs: allowedIDs
        )
        let assertion = try await authorizer.signInWithPasskey(challenge: challenge)
        let credIdEncoded = Base64URLCodec.encode(assertion.credentialID)
        var responseDict: [String: Any] = [
            "clientDataJSON": Base64URLCodec.encode(assertion.rawClientDataJSON),
            "authenticatorData": Base64URLCodec.encode(assertion.rawAuthenticatorData),
            "signature": Base64URLCodec.encode(assertion.signature),
        ]
        if let userID = assertion.userID, !userID.isEmpty {
            responseDict["userHandle"] = Base64URLCodec.encode(userID)
        }
        let verifyBody: [String: Any] = [
            "challenge_id": optionsResponse.challengeId,
            "response": [
                "id": credIdEncoded,
                "rawId": credIdEncoded,
                "type": "public-key",
                "authenticatorAttachment": "platform",
                "clientExtensionResults": [:],
                "response": responseDict,
            ],
        ]
        return try await apiClient.verifyPasskeyLogin(
            endpoint: endpoint,
            body: verifyBody
        )
    }
}

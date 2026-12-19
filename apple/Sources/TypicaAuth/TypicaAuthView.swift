import SwiftUI
import TypicaCore

public struct DeviceLockGateView: View {
    @Bindable var workspaceStore: TypicaWorkspaceStore
    @Bindable var authStore: TypicaAuthStore
    @State private var pinInput: String = ""
    @State private var errorMessage: String?
    @State private var isEvaluatingBiometrics: Bool = false

    public init(workspaceStore: TypicaWorkspaceStore, authStore: TypicaAuthStore) {
        self.workspaceStore = workspaceStore
        self.authStore = authStore
    }

    public var body: some View {
        let tokens = workspaceStore.activeTheme.tokens
        VStack(spacing: 20) {
            Spacer()

            VStack(spacing: 16) {
                Image(systemName: "lock.shield.fill")
                    .font(.system(size: 44))
                    .foregroundStyle(Color(authHex: tokens.accent))

                Text("Typica Locked")
                    .font(.title2.weight(.semibold))
                    .foregroundStyle(Color(authHex: tokens.fgPrimary))

                Text("Enter your local PIN or authenticate with biometrics to access your workspace.")
                    .font(.subheadline)
                    .foregroundStyle(Color(authHex: tokens.fgSecondary))
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: 320)

                VStack(spacing: 12) {
                    SecureField("Local PIN", text: $pinInput)
                        .textFieldStyle(.roundedBorder)
                        .frame(maxWidth: 260)
                        .onSubmit {
                            verifyPin()
                        }

                    if let errorMessage {
                        Text(errorMessage)
                            .font(.caption)
                            .foregroundStyle(Color(authHex: tokens.error))
                    }

                    HStack(spacing: 12) {
                        Button("Unlock with PIN") {
                            verifyPin()
                        }
                        .buttonStyle(.borderedProminent)
                        .disabled(pinInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)

                        if authStore.biometricAppUnlockEnabled && authStore.canUseBiometrics {
                            Button {
                                verifyBiometrics()
                            } label: {
                                Label("Biometrics", systemImage: "touchid")
                            }
                            .buttonStyle(.bordered)
                            .disabled(isEvaluatingBiometrics)
                        }
                    }
                }
            }
            .padding(28)
            .background(Color(authHex: tokens.bgElevated))
            .clipShape(RoundedRectangle(cornerRadius: 16))
            .overlay(
                RoundedRectangle(cornerRadius: 16)
                    .stroke(Color(authHex: tokens.border), lineWidth: 1)
            )

            Spacer()
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color(authHex: tokens.bgPrimary))
    }

    private func verifyPin() {
        do {
            let unlocked = try authStore.unlockAppWithPin(pinInput)
            if unlocked {
                pinInput = ""
                errorMessage = nil
            } else {
                pinInput = ""
                let attempts = workspaceStore.pinFailedAttempts
                let remaining = workspaceStore.pinLockoutRemainingSeconds
                if remaining > 0 {
                    let unit = remaining == 1 ? "second" : "seconds"
                    errorMessage = "Incorrect PIN. Too many failed attempts. Try again in \(remaining) \(unit)."
                } else {
                    errorMessage = "Incorrect PIN (\(attempts) failed attempt\(attempts == 1 ? "" : "s"))."
                }
            }
        } catch {
            pinInput = ""
            errorMessage = error.localizedDescription
        }
    }

    private func verifyBiometrics() {
        isEvaluatingBiometrics = true
        Task { @MainActor in
            defer { isEvaluatingBiometrics = false }
            do {
                let unlocked = try await authStore.unlockAppWithBiometrics()
                if unlocked {
                    errorMessage = nil
                } else {
                    errorMessage = "Biometric verification did not succeed."
                }
            } catch {
                errorMessage = error.localizedDescription
            }
        }
    }
}

public struct TypicaAuthView: View {
    @Bindable var workspaceStore: TypicaWorkspaceStore
    @Bindable var authStore: TypicaAuthStore

    @State private var selectedTab: AuthSectionTab = .account
    @State private var username: String = ""
    @State private var password: String = ""
    @State private var passkeyDeviceName: String = "Typica Apple Device"
    @State private var patTokenInput: String = ""
    @State private var currentPasswordInput: String = ""
    @State private var newPasswordInput: String = ""
    @State private var confirmNewPasswordInput: String = ""
    @State private var revokeOtherSessions: Bool = true

    @State private var newTokenName: String = ""
    @State private var newTokenType: AuthTokenType = .pat
    @State private var selectedScopes: Set<AuthTokenScope> = [.itemsRead, .itemsWrite, .search]

    @State private var pinEntry: String = ""
    @State private var pinConfirmation: String = ""

    @State private var vaultPassphrase: String = ""
    @State private var vaultConfirmPassphrase: String = ""
    @State private var recoveryConfirmed: Bool = false
    @State private var recoveryUnlockInput: String = ""
    @State private var recoveryRotateInput: String = ""
    @State private var rotatedPassphrase: String = ""
    @State private var confirmRotatedPassphrase: String = ""

    public enum AuthSectionTab: String, CaseIterable, Identifiable {
        case account = "Account & Passkey"
        case tokens = "PAT / MCP"
        case deviceLock = "PIN & Biometrics"
        case vault = "Privacy Vault"

        public var id: String { rawValue }
    }

    public init(workspaceStore: TypicaWorkspaceStore, authStore: TypicaAuthStore) {
        self.workspaceStore = workspaceStore
        self.authStore = authStore
    }

    public var body: some View {
        let tokens = workspaceStore.activeTheme.tokens
        VStack(spacing: 0) {
            ViewThatFits(in: .horizontal) {
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Auth & Privacy Vault")
                            .font(.headline)
                            .foregroundStyle(Color(authHex: tokens.fgPrimary))
                        Text(authStore.isSignedIn ? "Connected: \(authStore.signedInUsername ?? "Owner")" : "Local Workspace Mode")
                            .font(.caption)
                            .foregroundStyle(Color(authHex: tokens.fgMuted))
                    }
                    Spacer()
                    Picker("Section", selection: $selectedTab) {
                        ForEach(AuthSectionTab.allCases) { tab in
                            Text(tab.rawValue).tag(tab)
                        }
                    }
                    .pickerStyle(.segmented)
                    .frame(maxWidth: 460)
                }
                VStack(alignment: .leading, spacing: 10) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Auth & Privacy Vault")
                            .font(.headline)
                            .foregroundStyle(Color(authHex: tokens.fgPrimary))
                        Text(authStore.isSignedIn ? "Connected: \(authStore.signedInUsername ?? "Owner")" : "Local Workspace Mode")
                            .font(.caption)
                            .foregroundStyle(Color(authHex: tokens.fgMuted))
                    }
                    Picker("Section", selection: $selectedTab) {
                        ForEach(AuthSectionTab.allCases) { tab in
                            Text(tab.rawValue).tag(tab)
                        }
                    }
                    .pickerStyle(.segmented)
                }
            }
            .padding(16)
            .background(Color(authHex: tokens.bgSecondary))

            Divider()

            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    if let error = authStore.errorMessage {
                        Label(error, systemImage: "exclamationmark.triangle.fill")
                            .font(.caption)
                            .foregroundStyle(Color(authHex: tokens.error))
                            .padding(10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(Color(authHex: tokens.error).opacity(0.12))
                            .clipShape(RoundedRectangle(cornerRadius: 8))
                    } else if let status = authStore.statusMessage {
                        Label(status, systemImage: "checkmark.circle.fill")
                            .font(.caption)
                            .foregroundStyle(Color(authHex: tokens.success))
                            .padding(10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(Color(authHex: tokens.success).opacity(0.12))
                            .clipShape(RoundedRectangle(cornerRadius: 8))
                    }

                    switch selectedTab {
                    case .account:
                        accountSection
                    case .tokens:
                        tokensSection
                    case .deviceLock:
                        deviceLockSection
                    case .vault:
                        vaultSection
                    }
                }
                .padding(16)
            }
        }
        #if os(macOS)
        .frame(minWidth: 520, idealWidth: 720, minHeight: 460, idealHeight: 580)
        #endif
        .background(Color(authHex: tokens.bgPrimary))
        .onChange(of: authStore.isSignedIn) { _, signedIn in
            if !signedIn {
                clearSensitiveInputs()
            }
        }
        .onChange(of: authStore.normalizedEndpointURL) { _, _ in
            clearSensitiveInputs()
        }
    }

    private func clearSensitiveInputs() {
        password = ""
        currentPasswordInput = ""
        newPasswordInput = ""
        confirmNewPasswordInput = ""
        revokeOtherSessions = true
    }

    private var accountSection: some View {
        VStack(alignment: .leading, spacing: 14) {
            GroupBox("Cloudflare Worker Endpoint") {
                VStack(alignment: .leading, spacing: 10) {
                    TextField("https://notes.example.com", text: $authStore.endpointURL)
                        .textFieldStyle(.roundedBorder)
                    HStack {
                        if authStore.isSignedIn {
                            Label("Sync Configured", systemImage: "checkmark.seal.fill")
                                .font(.caption)
                                .foregroundStyle(.green)
                            Spacer()
                            Button("Sign Out", role: .destructive) {
                                Task {
                                    do {
                                        try await authStore.logout()
                                    } catch {
                                        authStore.errorMessage = error.localizedDescription
                                    }
                                }
                            }
                            .buttonStyle(.bordered)
                        } else {
                            Text("Not signed in")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                }
                .padding(.vertical, 4)
            }

            GroupBox("Password & Passkey Sign-In") {
                VStack(alignment: .leading, spacing: 10) {
                    TextField("Username", text: $username)
                        .textFieldStyle(.roundedBorder)
                    SecureField("Password", text: $password)
                        .textFieldStyle(.roundedBorder)
                    HStack(spacing: 10) {
                        Button("Sign In with Password") {
                            Task {
                                do {
                                    try await authStore.loginWithPassword(username: username, password: password)
                                    password = ""
                                    try? await authStore.refreshPasskeys()
                                } catch {
                                    authStore.errorMessage = error.localizedDescription
                                }
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .disabled(username.isEmpty || password.isEmpty || authStore.isBusy)

                        Button {
                            Task {
                                do {
                                    try await authStore.loginWithPasskey()
                                    try? await authStore.refreshPasskeys()
                                } catch {
                                    authStore.errorMessage = error.localizedDescription
                                }
                            }
                        } label: {
                            Label("Sign In with Passkey", systemImage: "person.badge.key.fill")
                        }
                        .buttonStyle(.bordered)
                        .disabled(authStore.isBusy)
                    }

                    if authStore.isSignedIn {
                        Divider()
                        HStack(spacing: 10) {
                            TextField("Device Name for Passkey", text: $passkeyDeviceName)
                                .textFieldStyle(.roundedBorder)
                            Button("Enroll Passkey") {
                                Task {
                                    do {
                                        _ = try await authStore.registerPasskey(deviceName: passkeyDeviceName)
                                        try? await authStore.refreshPasskeys()
                                    } catch {
                                        authStore.errorMessage = error.localizedDescription
                                    }
                                }
                            }
                            .buttonStyle(.bordered)
                            .disabled(authStore.isBusy)
                        }
                    }
                }
                .padding(.vertical, 4)
            }

            if authStore.isSignedIn {
                enrolledPasskeysSection
                rotatePasswordSection
            }

            GroupBox("Personal Access Token (Direct Sync)") {
                VStack(alignment: .leading, spacing: 10) {
                    SecureField("Paste Bearer PAT", text: $patTokenInput)
                        .textFieldStyle(.roundedBorder)
                    Button("Save Endpoint & PAT to Keychain") {
                        do {
                            try authStore.configureManualPAT(
                                endpoint: authStore.endpointURL,
                                token: patTokenInput
                            )
                            patTokenInput = ""
                        } catch {
                            authStore.errorMessage = error.localizedDescription
                        }
                    }
                    .buttonStyle(.bordered)
                    .disabled(patTokenInput.isEmpty)
                }
                .padding(.vertical, 4)
            }
        }
    }

    private var enrolledPasskeysSection: some View {
        GroupBox("Enrolled Passkeys") {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Button("Refresh Passkeys") {
                        Task {
                            _ = try? await authStore.refreshPasskeys()
                        }
                    }
                    .buttonStyle(.bordered)
                    .disabled(!authStore.isSignedIn || authStore.isBusy)
                    Spacer()
                }

                if authStore.passkeys.isEmpty {
                    Text("No enrolled passkeys loaded.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(authStore.passkeys) { passkey in
                        HStack(alignment: .center, spacing: 12) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(passkey.deviceName)
                                    .font(.subheadline.weight(.medium))
                                Text(passkeyTimestampsSummary(passkey))
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                if !passkey.transports.isEmpty {
                                    Text("Transports: \(passkey.transports.joined(separator: ", "))")
                                        .font(.caption2)
                                        .foregroundStyle(.secondary)
                                }
                            }
                            Spacer()
                            Button("Revoke", role: .destructive) {
                                Task {
                                    _ = try? await authStore.revokePasskey(id: passkey.credentialId)
                                }
                            }
                            .buttonStyle(.bordered)
                            .disabled(authStore.isBusy)
                        }
                    }
                }
            }
            .padding(.vertical, 4)
        }
    }

    private var rotatePasswordSection: some View {
        GroupBox("Rotate Owner Password") {
            VStack(alignment: .leading, spacing: 10) {
                SecureField("Current Password", text: $currentPasswordInput)
                    .textFieldStyle(.roundedBorder)
                SecureField("New Password (8+ characters)", text: $newPasswordInput)
                    .textFieldStyle(.roundedBorder)
                SecureField("Confirm New Password", text: $confirmNewPasswordInput)
                    .textFieldStyle(.roundedBorder)
                Toggle("Revoke other active sessions", isOn: $revokeOtherSessions)

                HStack {
                    Button("Update Owner Password") {
                        Task {
                            do {
                                _ = try await authStore.changePassword(
                                    currentPassword: currentPasswordInput,
                                    newPassword: newPasswordInput,
                                    confirmation: confirmNewPasswordInput,
                                    revokeOtherSessions: revokeOtherSessions
                                )
                                currentPasswordInput = ""
                                newPasswordInput = ""
                                confirmNewPasswordInput = ""
                            } catch {
                                if authStore.errorMessage == nil {
                                    authStore.errorMessage = error.localizedDescription
                                }
                            }
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(
                        currentPasswordInput.isEmpty
                            || newPasswordInput.isEmpty
                            || confirmNewPasswordInput.isEmpty
                            || !authStore.isSignedIn
                            || authStore.isBusy
                    )
                    Spacer()
                }

                if let rotation = authStore.lastPasswordRotation {
                    let sessionWord = rotation.revokedSessions == 1 ? "session" : "sessions"
                    Text("Last rotated \(Self.formatEpochMilliseconds(rotation.updatedAt)) — \(rotation.revokedSessions) other \(sessionWord) revoked.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            .padding(.vertical, 4)
        }
    }

    private func passkeyTimestampsSummary(_ passkey: PasskeyRecord) -> String {
        let createdText = Self.formatEpochMilliseconds(passkey.createdAt)
        let lastUsedText = passkey.lastUsedAt.map(Self.formatEpochMilliseconds) ?? "Never"
        return "Created: \(createdText) · Last used: \(lastUsedText)"
    }

    private static func formatEpochMilliseconds(_ epochMs: Int64) -> String {
        Date(timeIntervalSince1970: TimeInterval(epochMs) / 1000.0)
            .formatted(date: .abbreviated, time: .shortened)
    }

    private var tokensSection: some View {
        VStack(alignment: .leading, spacing: 14) {
            GroupBox("Create Scoped PAT / MCP Token") {
                VStack(alignment: .leading, spacing: 10) {
                    HStack {
                        TextField("Token Name (e.g. Claude Desktop MCP)", text: $newTokenName)
                            .textFieldStyle(.roundedBorder)
                        Picker("Type", selection: $newTokenType) {
                            Text("PAT").tag(AuthTokenType.pat)
                            Text("MCP").tag(AuthTokenType.mcp)
                        }
                        .frame(width: 120)
                    }

                    LazyVGrid(
                        columns: [GridItem(.adaptive(minimum: 115), alignment: .leading)],
                        alignment: .leading,
                        spacing: 8
                    ) {
                        ForEach(AuthTokenScope.allCases, id: \.self) { scope in
                            Toggle(scope.rawValue, isOn: Binding(
                                get: { selectedScopes.contains(scope) },
                                set: { enabled in
                                    if enabled {
                                        selectedScopes.insert(scope)
                                    } else {
                                        selectedScopes.remove(scope)
                                    }
                                }
                            ))
                            #if os(macOS)
                            .toggleStyle(.checkbox)
                            #else
                            .toggleStyle(.button)
                            #endif
                            .font(.caption)
                        }
                    }

                    Button("Generate Token") {
                        Task {
                            do {
                                _ = try await authStore.createScopedToken(
                                    name: newTokenName,
                                    tokenType: newTokenType,
                                    scopes: Array(selectedScopes)
                                )
                                newTokenName = ""
                                try? await authStore.refreshTokens()
                            } catch {
                                authStore.errorMessage = error.localizedDescription
                            }
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(newTokenName.isEmpty || selectedScopes.isEmpty || !authStore.isSignedIn)

                    if let rawToken = authStore.lastCreatedRawToken {
                        Text("Copy token now (shown once): \(rawToken)")
                            .font(.caption.monospaced())
                            .textSelection(.enabled)
                            .padding(8)
                            .background(Color.secondary.opacity(0.12))
                            .clipShape(RoundedRectangle(cornerRadius: 6))
                    }
                }
                .padding(.vertical, 4)
            }

            GroupBox("Active Tokens") {
                VStack(alignment: .leading, spacing: 8) {
                    Button("Refresh Tokens") {
                        Task {
                            do {
                                try await authStore.refreshTokens()
                            } catch {
                                authStore.errorMessage = error.localizedDescription
                            }
                        }
                    }
                    .buttonStyle(.bordered)
                    .disabled(!authStore.isSignedIn)

                    ForEach(authStore.tokens) { token in
                        HStack {
                            VStack(alignment: .leading, spacing: 2) {
                                Text("\(token.name) (\(token.tokenType))")
                                    .font(.subheadline.weight(.medium))
                                Text(token.scopes.joined(separator: ", "))
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                            Spacer()
                            Button("Revoke", role: .destructive) {
                                Task {
                                    do {
                                        try await authStore.revokeToken(id: token.id)
                                    } catch {
                                        authStore.errorMessage = error.localizedDescription
                                    }
                                }
                            }
                            .buttonStyle(.bordered)
                        }
                    }
                }
                .padding(.vertical, 4)
            }
        }
    }

    private var deviceLockSection: some View {
        VStack(alignment: .leading, spacing: 14) {
            GroupBox("Local Device PIN Gate") {
                VStack(alignment: .leading, spacing: 10) {
                    Label(
                        workspaceStore.pinConfigured ? "Local PIN Configured" : "No Local PIN Configured",
                        systemImage: workspaceStore.pinConfigured ? "checkmark.shield.fill" : "shield.slash"
                    )
                    .font(.subheadline)

                    SecureField("New PIN (4+ digits or characters)", text: $pinEntry)
                        .textFieldStyle(.roundedBorder)
                    SecureField("Confirm PIN", text: $pinConfirmation)
                        .textFieldStyle(.roundedBorder)

                    HStack {
                        Button("Save Local PIN") {
                            do {
                                try authStore.setLocalPin(pin: pinEntry, confirmation: pinConfirmation)
                                pinEntry = ""
                                pinConfirmation = ""
                            } catch {
                                authStore.errorMessage = error.localizedDescription
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .disabled(pinEntry.isEmpty || pinConfirmation.isEmpty)

                        if workspaceStore.pinConfigured {
                            Button("Lock Workspace Now") {
                                try? authStore.lockApp()
                            }
                            .buttonStyle(.bordered)
                        }
                    }
                }
                .padding(.vertical, 4)
            }

            GroupBox("Biometric Gate (Touch ID / Face ID)") {
                VStack(alignment: .leading, spacing: 8) {
                    Toggle("Allow Biometric App Unlock", isOn: Binding(
                        get: { authStore.biometricAppUnlockEnabled },
                        set: { authStore.setBiometricAppUnlockEnabled($0) }
                    ))
                    Text(
                        authStore.canUseBiometrics
                            ? "Biometric hardware available via LocalAuthentication."
                            : "Biometrics currently unavailable; PIN remains primary unlock."
                    )
                    .font(.caption)
                    .foregroundStyle(.secondary)
                }
                .padding(.vertical, 4)
            }
        }
    }

    private var vaultSection: some View {
        VStack(alignment: .leading, spacing: 14) {
            if authStore.vaultServerSyncPending {
                GroupBox("Privacy Vault Server Sync Pending") {
                    VStack(alignment: .leading, spacing: 10) {
                        Text("Local Privacy Vault credentials have not been confirmed by the server. Retry syncing them or import the existing server vault parameters.")
                            .font(.caption)
                            .foregroundStyle(.orange)
                        HStack {
                            Button("Retry Server Vault Sync") {
                                Task {
                                    do {
                                        try await authStore.retrySyncVaultParamsToServer()
                                    } catch {
                                        authStore.errorMessage = error.localizedDescription
                                    }
                                }
                            }
                            .buttonStyle(.borderedProminent)
                            .disabled(!authStore.isSignedIn || authStore.isBusy)

                            Button("Import Existing Server Vault Params") {
                                Task {
                                    do {
                                        try await authStore.syncVaultParamsFromServer()
                                    } catch {
                                        authStore.errorMessage = error.localizedDescription
                                    }
                                }
                            }
                            .buttonStyle(.bordered)
                            .disabled(!authStore.isSignedIn || authStore.isBusy)
                        }
                    }
                    .padding(.vertical, 4)
                }
            }

            if authStore.hasIncompleteRemoteRotationOutbox {
                GroupBox("Pending Rekeyed Vault Sync") {
                    VStack(alignment: .leading, spacing: 10) {
                        Text("Remote vault credentials rotated, but \(workspaceStore.syncStatus.outboxPending) rekeyed \(workspaceStore.syncStatus.outboxPending == 1 ? "item remains" : "items remain") in the outbox. Run Sync Now to finish uploading.")
                            .font(.caption)
                            .foregroundStyle(.orange)
                        Button("Sync Now") {
                            Task {
                                await authStore.syncIncompleteVaultRotationOutbox()
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .disabled(workspaceStore.syncStatus.isSyncing || authStore.isBusy)
                    }
                    .padding(.vertical, 4)
                }
            }

            if let recovery = authStore.pendingRecoverySetup {
                GroupBox("24-Word Privacy Vault Recovery Key") {
                    VStack(alignment: .leading, spacing: 10) {
                        Text("Store these 24 words offline. Losing your passphrase and recovery key permanently locks your E2EE vault.")
                            .font(.caption)
                            .foregroundStyle(.orange)
                        Text(recovery.recoveryKeyMnemonic)
                            .font(.body.monospaced())
                            .textSelection(.enabled)
                            .padding(10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(Color.secondary.opacity(0.12))
                            .clipShape(RoundedRectangle(cornerRadius: 8))
                        Text("Base32: \(recovery.recoveryKeyBase32)")
                            .font(.caption.monospaced())
                            .textSelection(.enabled)
                        Toggle("I have stored my 24-word recovery key safely.", isOn: $recoveryConfirmed)
                        Button("Continue") {
                            authStore.acknowledgeRecoveryKeySaved()
                            recoveryConfirmed = false
                        }
                        .buttonStyle(.borderedProminent)
                        .disabled(!recoveryConfirmed)
                    }
                    .padding(.vertical, 4)
                }
                .onChange(of: recovery.recoveryKeyBase32) { _, _ in
                    recoveryConfirmed = false
                }
            }

            if !workspaceStore.vaultConfigured {
                GroupBox("Initialize E2EE Privacy Vault") {
                    VStack(alignment: .leading, spacing: 10) {
                        SecureField("Vault Passphrase (8+ characters)", text: $vaultPassphrase)
                            .textFieldStyle(.roundedBorder)
                        SecureField("Confirm Vault Passphrase", text: $vaultConfirmPassphrase)
                            .textFieldStyle(.roundedBorder)
                        HStack {
                            Button("Create Privacy Vault") {
                                guard vaultPassphrase == vaultConfirmPassphrase else {
                                    authStore.errorMessage = "Vault passphrases do not match."
                                    return
                                }
                                Task {
                                    do {
                                        _ = try await authStore.setupPrivacyVault(passphrase: vaultPassphrase)
                                        vaultPassphrase = ""
                                        vaultConfirmPassphrase = ""
                                    } catch {
                                        authStore.errorMessage = error.localizedDescription
                                    }
                                }
                            }
                            .buttonStyle(.borderedProminent)
                            .disabled(vaultPassphrase.isEmpty || vaultConfirmPassphrase.isEmpty)

                            if authStore.isSignedIn {
                                Button("Sync Vault Params from Server") {
                                    Task {
                                        do {
                                            try await authStore.syncVaultParamsFromServer()
                                        } catch {
                                            authStore.errorMessage = error.localizedDescription
                                        }
                                    }
                                }
                                .buttonStyle(.bordered)
                            }
                        }
                    }
                    .padding(.vertical, 4)
                }
            } else if !workspaceStore.vaultUnlocked {
                GroupBox("Unlock Privacy Vault") {
                    VStack(alignment: .leading, spacing: 10) {
                        SecureField("Vault Passphrase", text: $vaultPassphrase)
                            .textFieldStyle(.roundedBorder)
                        HStack {
                            Button("Unlock Vault") {
                                do {
                                    if try authStore.unlockVault(passphrase: vaultPassphrase) {
                                        vaultPassphrase = ""
                                    }
                                } catch {
                                    authStore.errorMessage = error.localizedDescription
                                }
                            }
                            .buttonStyle(.borderedProminent)
                            .disabled(vaultPassphrase.isEmpty)

                            if authStore.biometricVaultUnlockEnabled && authStore.canUseBiometrics {
                                Button {
                                    Task {
                                        do {
                                            _ = try await authStore.unlockVaultWithBiometrics()
                                        } catch {
                                            authStore.errorMessage = error.localizedDescription
                                        }
                                    }
                                } label: {
                                    Label("Unlock with Biometrics", systemImage: "touchid")
                                }
                                .buttonStyle(.bordered)
                            }
                        }
                    }
                    .padding(.vertical, 4)
                }

                GroupBox("Unlock with Recovery Key") {
                    VStack(alignment: .leading, spacing: 10) {
                        SecureField("24-Word Mnemonic or Base32 Recovery Key", text: $recoveryUnlockInput)
                            .textFieldStyle(.roundedBorder)
                        Button("Unlock with Recovery Key") {
                            do {
                                if try authStore.unlockVaultWithRecoveryKey(recoveryInput: recoveryUnlockInput) {
                                    recoveryUnlockInput = ""
                                }
                            } catch {
                                authStore.errorMessage = error.localizedDescription
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .disabled(recoveryUnlockInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || authStore.isBusy)
                    }
                    .padding(.vertical, 4)
                }

                recoveryKeyRotationSection
            } else {
                GroupBox("Privacy Vault Unlocked") {
                    VStack(alignment: .leading, spacing: 10) {
                        Label("XChaCha20-Poly1305 Vault Key Active in Memory", systemImage: "lock.open.fill")
                            .foregroundStyle(.green)

                        if !authStore.biometricVaultUnlockEnabled && authStore.canUseBiometrics {
                            SecureField("Confirm Passphrase for Biometric Keychain Cache", text: $vaultPassphrase)
                                .textFieldStyle(.roundedBorder)
                            Button("Enable Biometric Vault Unlock") {
                                do {
                                    try authStore.enableBiometricVaultUnlock(passphrase: vaultPassphrase)
                                    vaultPassphrase = ""
                                } catch {
                                    authStore.errorMessage = error.localizedDescription
                                }
                            }
                            .buttonStyle(.bordered)
                            .disabled(vaultPassphrase.isEmpty)
                        } else if authStore.biometricVaultUnlockEnabled {
                            Button("Disable Biometric Vault Unlock") {
                                try? authStore.disableBiometricVaultUnlock()
                            }
                            .buttonStyle(.bordered)
                        }

                        Button("Lock Privacy Vault", role: .destructive) {
                            authStore.lockVault()
                        }
                        .buttonStyle(.borderedProminent)
                    }
                    .padding(.vertical, 4)
                }

                recoveryKeyRotationSection
            }
        }
    }

    private var recoveryKeyRotationSection: some View {
        GroupBox("Rotate Passphrase with Recovery Key") {
            VStack(alignment: .leading, spacing: 10) {
                Text("Rotates the Privacy Vault passphrase and issues a new 24-word/Base32 recovery key.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                SecureField("Current 24-Word or Base32 Recovery Key", text: $recoveryRotateInput)
                    .textFieldStyle(.roundedBorder)
                SecureField("New Vault Passphrase (8+ characters)", text: $rotatedPassphrase)
                    .textFieldStyle(.roundedBorder)
                SecureField("Confirm New Vault Passphrase", text: $confirmRotatedPassphrase)
                    .textFieldStyle(.roundedBorder)
                Button("Rotate Passphrase & Recovery Key") {
                    guard rotatedPassphrase == confirmRotatedPassphrase else {
                        authStore.errorMessage = "Vault passphrases do not match."
                        return
                    }
                    Task {
                        do {
                            _ = try await authStore.recoverVaultWithRecoveryKey(
                                recoveryInput: recoveryRotateInput,
                                newPassphrase: rotatedPassphrase
                            )
                            recoveryRotateInput = ""
                            rotatedPassphrase = ""
                            confirmRotatedPassphrase = ""
                            recoveryConfirmed = false
                        } catch {
                            authStore.errorMessage = error.localizedDescription
                        }
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(
                    recoveryRotateInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                        || rotatedPassphrase.isEmpty
                        || confirmRotatedPassphrase.isEmpty
                        || authStore.isBusy
                )
            }
            .padding(.vertical, 4)
        }
    }
}

private extension Color {
    init(authHex hex: String) {
        let cleaned = hex.trimmingCharacters(in: CharacterSet.alphanumerics.inverted)
        var value: UInt64 = 0
        Scanner(string: cleaned).scanHexInt64(&value)
        let r, g, b, a: Double
        switch cleaned.count {
        case 3:
            r = Double((value >> 8) & 0xF) / 15.0
            g = Double((value >> 4) & 0xF) / 15.0
            b = Double(value & 0xF) / 15.0
            a = 1.0
        case 6:
            r = Double((value >> 16) & 0xFF) / 255.0
            g = Double((value >> 8) & 0xFF) / 255.0
            b = Double(value & 0xFF) / 255.0
            a = 1.0
        case 8:
            r = Double((value >> 24) & 0xFF) / 255.0
            g = Double((value >> 16) & 0xFF) / 255.0
            b = Double((value >> 8) & 0xFF) / 255.0
            a = Double(value & 0xFF) / 255.0
        default:
            r = 0.5
            g = 0.5
            b = 0.5
            a = 1.0
        }
        self.init(.sRGB, red: r, green: g, blue: b, opacity: a)
    }
}

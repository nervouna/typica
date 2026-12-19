package io.damao.typica.ui.auth

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Fingerprint
import androidx.compose.material.icons.filled.Key
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.LockOpen
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.ScrollableTabRow
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Tab
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.damao.typica.auth.AuthFlowException
import io.damao.typica.auth.AuthTokenScope
import io.damao.typica.auth.AuthTokenType
import io.damao.typica.auth.AuthUiState
import io.damao.typica.auth.PasskeyRecord
import io.damao.typica.auth.TypicaAuthStore
import io.damao.typica.state.AuthSectionTab
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.state.WorkspaceUiState
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.ui.theme.TypicaColors
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import java.text.DateFormat
import java.util.Date
import java.util.Locale

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TypicaAuthDialog(
    workspaceState: TypicaWorkspaceState,
    authStore: TypicaAuthStore,
    initialTab: AuthSectionTab,
    onDismiss: () -> Unit,
) {
    val colors = LocalTypicaColors.current
    val wsState by workspaceState.uiState.collectAsStateWithLifecycle()
    val authState by authStore.uiState.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()

    var selectedTab by remember(initialTab) { mutableStateOf(initialTab) }
    var username by remember { mutableStateOf("") }
    var password by remember { mutableStateOf("") }
    var passkeyDeviceName by remember { mutableStateOf("Typica Android Device") }
    var patTokenInput by remember { mutableStateOf("") }
    var currentPassword by remember(authState.formResetNonce) { mutableStateOf("") }
    var newPassword by remember(authState.formResetNonce) { mutableStateOf("") }
    var confirmNewPassword by remember(authState.formResetNonce) { mutableStateOf("") }
    var revokeOtherSessions by remember(authState.formResetNonce) { mutableStateOf(true) }

    var newTokenName by remember { mutableStateOf("") }
    var newTokenType by remember { mutableStateOf(AuthTokenType.PAT) }
    var selectedScopes by remember {
        mutableStateOf(setOf(AuthTokenScope.ITEMS_READ, AuthTokenScope.ITEMS_WRITE, AuthTokenScope.SEARCH))
    }

    var pinEntry by remember { mutableStateOf("") }
    var pinConfirmation by remember { mutableStateOf("") }

    var vaultPassphrase by remember { mutableStateOf("") }
    var vaultConfirmPassphrase by remember { mutableStateOf("") }
    var recoveryConfirmed by remember { mutableStateOf(false) }
    var recoveryKeyInput by remember { mutableStateOf("") }
    var rotationNewPassphrase by remember { mutableStateOf("") }
    var rotationConfirmPassphrase by remember { mutableStateOf("") }

    DisposableEffect(Unit) {
        authStore.refreshCapabilities()
        onDispose {
            password = ""
            patTokenInput = ""
            currentPassword = ""
            newPassword = ""
            confirmNewPassword = ""
            revokeOtherSessions = true
            pinEntry = ""
            pinConfirmation = ""
            vaultPassphrase = ""
            vaultConfirmPassphrase = ""
            recoveryKeyInput = ""
            rotationNewPassphrase = ""
            rotationConfirmPassphrase = ""
            authStore.clearSensitiveTransientState()
        }
    }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Scaffold(
            modifier = Modifier
                .fillMaxSize()
                .background(colors.bgPrimary),
            containerColor = colors.bgPrimary,
            topBar = {
                TopAppBar(
                    title = {
                        Column {
                            Text(
                                text = "Auth & Privacy Vault",
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Text(
                                text = if (authState.isSignedIn) {
                                    "Connected: ${authState.signedInUsername ?: "Owner"}"
                                } else {
                                    "Local Workspace Mode"
                                },
                                style = MaterialTheme.typography.labelSmall,
                                color = colors.fgMuted,
                            )
                        }
                    },
                    navigationIcon = {
                        IconButton(onClick = onDismiss) {
                            Icon(Icons.Default.Close, contentDescription = "Close Auth")
                        }
                    },
                )
            },
        ) { paddingValues ->
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(paddingValues),
            ) {
                ScrollableTabRow(
                    selectedTabIndex = selectedTab.ordinal,
                    edgePadding = 12.dp,
                ) {
                    AuthSectionTab.entries.forEach { tab ->
                        Tab(
                            selected = selectedTab == tab,
                            onClick = { selectedTab = tab },
                            text = { Text(tab.label, maxLines = 1) },
                        )
                    }
                }

                Column(
                    modifier = Modifier
                        .fillMaxSize()
                        .verticalScroll(rememberScrollState())
                        .padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    authState.errorMessage?.let { error ->
                        StatusBanner(
                            text = error,
                            tint = colors.error,
                        )
                    } ?: authState.statusMessage?.let { status ->
                        StatusBanner(
                            text = status,
                            tint = colors.success,
                        )
                    }

                    when (selectedTab) {
                        AuthSectionTab.ACCOUNT -> AccountSection(
                            authState = authState,
                            authStore = authStore,
                            colors = colors,
                            scope = scope,
                            username = username,
                            onUsernameChange = { username = it },
                            password = password,
                            onPasswordChange = { password = it },
                            passkeyDeviceName = passkeyDeviceName,
                            onPasskeyDeviceNameChange = { passkeyDeviceName = it },
                            patTokenInput = patTokenInput,
                            onPatTokenInputChange = { patTokenInput = it },
                            currentPassword = currentPassword,
                            onCurrentPasswordChange = { currentPassword = it },
                            newPassword = newPassword,
                            onNewPasswordChange = { newPassword = it },
                            confirmNewPassword = confirmNewPassword,
                            onConfirmNewPasswordChange = { confirmNewPassword = it },
                            revokeOtherSessions = revokeOtherSessions,
                            onRevokeOtherSessionsChange = { revokeOtherSessions = it },
                        )
                        AuthSectionTab.TOKENS -> TokensSection(
                            authState = authState,
                            authStore = authStore,
                            colors = colors,
                            scope = scope,
                            newTokenName = newTokenName,
                            onNewTokenNameChange = { newTokenName = it },
                            newTokenType = newTokenType,
                            onNewTokenTypeChange = { newTokenType = it },
                            selectedScopes = selectedScopes,
                            onSelectedScopesChange = { selectedScopes = it },
                        )
                        AuthSectionTab.DEVICE_LOCK -> DeviceLockSection(
                            wsState = wsState,
                            authState = authState,
                            authStore = authStore,
                            colors = colors,
                            pinEntry = pinEntry,
                            onPinEntryChange = { pinEntry = it },
                            pinConfirmation = pinConfirmation,
                            onPinConfirmationChange = { pinConfirmation = it },
                            onDismiss = onDismiss,
                        )
                        AuthSectionTab.VAULT -> VaultSection(
                            wsState = wsState,
                            authState = authState,
                            authStore = authStore,
                            colors = colors,
                            scope = scope,
                            vaultPassphrase = vaultPassphrase,
                            onVaultPassphraseChange = { vaultPassphrase = it },
                            vaultConfirmPassphrase = vaultConfirmPassphrase,
                            onVaultConfirmPassphraseChange = { vaultConfirmPassphrase = it },
                            recoveryConfirmed = recoveryConfirmed,
                            onRecoveryConfirmedChange = { recoveryConfirmed = it },
                            recoveryKeyInput = recoveryKeyInput,
                            onRecoveryKeyInputChange = { recoveryKeyInput = it },
                            rotationNewPassphrase = rotationNewPassphrase,
                            onRotationNewPassphraseChange = { rotationNewPassphrase = it },
                            rotationConfirmPassphrase = rotationConfirmPassphrase,
                            onRotationConfirmPassphraseChange = { rotationConfirmPassphrase = it },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun AccountSection(
    authState: AuthUiState,
    authStore: TypicaAuthStore,
    colors: TypicaColors,
    scope: CoroutineScope,
    username: String,
    onUsernameChange: (String) -> Unit,
    password: String,
    onPasswordChange: (String) -> Unit,
    passkeyDeviceName: String,
    onPasskeyDeviceNameChange: (String) -> Unit,
    patTokenInput: String,
    onPatTokenInputChange: (String) -> Unit,
    currentPassword: String,
    onCurrentPasswordChange: (String) -> Unit,
    newPassword: String,
    onNewPasswordChange: (String) -> Unit,
    confirmNewPassword: String,
    onConfirmNewPasswordChange: (String) -> Unit,
    revokeOtherSessions: Boolean,
    onRevokeOtherSessionsChange: (Boolean) -> Unit,
) {
    AuthGroupCard(title = "Cloudflare Worker Endpoint", colors = colors) {
        OutlinedTextField(
            value = authState.endpointUrl,
            onValueChange = authStore::updateEndpointUrl,
            label = { Text("https://notes.example.com") },
            singleLine = true,
            modifier = Modifier.fillMaxWidth(),
        )
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = if (authState.isSignedIn) {
                    "Sync Configured (${authState.authenticatedEndpointUrl ?: authState.endpointUrl})"
                } else {
                    "Not signed in"
                },
                style = MaterialTheme.typography.bodySmall,
                color = if (authState.isSignedIn) colors.success else colors.fgMuted,
            )
            if (authState.isSignedIn) {
                OutlinedButton(
                    onClick = { scope.launch { runCatching { authStore.logout() } } },
                    enabled = !authState.isBusy,
                ) {
                    Text("Sign Out")
                }
            }
        }
    }

    AuthGroupCard(title = "Password & Credential Manager Passkey", colors = colors) {
        OutlinedTextField(
            value = username,
            onValueChange = onUsernameChange,
            label = { Text("Username") },
            singleLine = true,
            modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            value = password,
            onValueChange = onPasswordChange,
            label = { Text("Password") },
            singleLine = true,
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
            modifier = Modifier.fillMaxWidth(),
        )
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Button(
                onClick = {
                    val pass = password
                    onPasswordChange("")
                    scope.launch {
                        runCatching { authStore.loginWithPassword(username, pass) }
                    }
                },
                enabled = username.isNotBlank() && password.isNotBlank() && !authState.isBusy,
                modifier = Modifier.weight(1f),
            ) {
                Text("Sign In")
            }
            OutlinedButton(
                onClick = {
                    scope.launch {
                        runCatching { authStore.loginWithPasskey() }
                    }
                },
                enabled = !authState.isBusy,
                modifier = Modifier.weight(1f),
            ) {
                Icon(Icons.Default.Key, contentDescription = null, modifier = Modifier.size(16.dp))
                Text(" Passkey")
            }
        }

        if (authState.isSignedIn) {
            HorizontalDivider(color = colors.border)
            OutlinedTextField(
                value = passkeyDeviceName,
                onValueChange = onPasskeyDeviceNameChange,
                label = { Text("Device Name for Passkey") },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
            OutlinedButton(
                onClick = {
                    scope.launch {
                        runCatching {
                            authStore.registerPasskey(passkeyDeviceName)
                            authStore.refreshPasskeys()
                        }
                    }
                },
                enabled = !authState.isBusy,
            ) {
                Text("Enroll Passkey via Credential Manager")
            }
        }
    }

    AuthGroupCard(title = "Enrolled Passkeys", colors = colors) {
        OutlinedButton(
            onClick = { scope.launch { runCatching { authStore.refreshPasskeys() } } },
            enabled = authState.isSignedIn && !authState.isBusy,
        ) {
            Text("Refresh Passkeys")
        }

        if (authState.passkeys.isEmpty()) {
            Text(
                text = "No enrolled passkeys loaded.",
                style = MaterialTheme.typography.bodySmall,
                color = colors.fgMuted,
            )
        } else {
            authState.passkeys.forEach { passkey ->
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(
                        modifier = Modifier.weight(1f),
                        verticalArrangement = Arrangement.spacedBy(2.dp),
                    ) {
                        Text(
                            text = passkey.deviceName.ifBlank { passkey.credentialId },
                            style = MaterialTheme.typography.bodyMedium,
                            fontWeight = FontWeight.Medium,
                        )
                        Text(
                            text = formatPasskeyTimestamps(passkey),
                            style = MaterialTheme.typography.labelSmall,
                            color = colors.fgMuted,
                        )
                        if (passkey.transports.isNotEmpty()) {
                            Text(
                                text = "Transports: ${passkey.transports.joinToString(", ")}",
                                style = MaterialTheme.typography.labelSmall,
                                color = colors.fgMuted,
                            )
                        }
                    }
                    OutlinedButton(
                        onClick = {
                            scope.launch {
                                runCatching { authStore.revokePasskey(passkey.credentialId) }
                            }
                        },
                        enabled = authState.isSignedIn && !authState.isBusy,
                    ) {
                        Text("Revoke", color = colors.error)
                    }
                }
            }
        }
    }

    AuthGroupCard(title = "Rotate Owner Password", colors = colors) {
        OutlinedTextField(
            value = currentPassword,
            onValueChange = onCurrentPasswordChange,
            label = { Text("Current Password") },
            singleLine = true,
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
            modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            value = newPassword,
            onValueChange = onNewPasswordChange,
            label = { Text("New Password (8+ characters)") },
            singleLine = true,
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
            modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            value = confirmNewPassword,
            onValueChange = onConfirmNewPasswordChange,
            label = { Text("Confirm New Password") },
            singleLine = true,
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
            modifier = Modifier.fillMaxWidth(),
        )
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = "Revoke other active sessions",
                style = MaterialTheme.typography.bodyMedium,
                modifier = Modifier.weight(1f),
            )
            Switch(
                checked = revokeOtherSessions,
                onCheckedChange = onRevokeOtherSessionsChange,
            )
        }
        Button(
            onClick = {
                val current = currentPassword
                val next = newPassword
                val confirm = confirmNewPassword
                val revokeOthers = revokeOtherSessions
                scope.launch {
                    try {
                        authStore.changePassword(
                            currentPassword = current,
                            newPassword = next,
                            confirmation = confirm,
                            revokeOtherSessions = revokeOthers,
                        )
                        onCurrentPasswordChange("")
                        onNewPasswordChange("")
                        onConfirmNewPasswordChange("")
                    } catch (err: CancellationException) {
                        throw err
                    } catch (_: Throwable) {
                    }
                }
            },
            enabled = currentPassword.isNotEmpty() &&
                newPassword.isNotEmpty() &&
                confirmNewPassword.isNotEmpty() &&
                authState.isSignedIn &&
                !authState.isBusy,
        ) {
            Text("Update Owner Password")
        }
        authState.lastPasswordRotation?.let { rotation ->
            val sessionWord = if (rotation.revokedSessions == 1) "session" else "sessions"
            Text(
                text = "Last rotated ${formatEpochMillis(rotation.updatedAt)} — ${rotation.revokedSessions} other $sessionWord revoked.",
                style = MaterialTheme.typography.labelSmall,
                color = colors.fgSecondary,
            )
        }
    }

    AuthGroupCard(title = "Personal Access Token (Direct Sync)", colors = colors) {
        OutlinedTextField(
            value = patTokenInput,
            onValueChange = onPatTokenInputChange,
            label = { Text("Paste Bearer PAT") },
            singleLine = true,
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
            modifier = Modifier.fillMaxWidth(),
        )
        OutlinedButton(
            onClick = {
                val raw = patTokenInput
                onPatTokenInputChange("")
                runCatching {
                    authStore.configureManualPat(authState.endpointUrl, raw)
                }.onFailure { err ->
                    if (err is AuthFlowException.InvalidEndpoint) {
                        authStore.updateEndpointUrl(authState.endpointUrl)
                    }
                }
            },
            enabled = patTokenInput.isNotBlank() && !authState.isBusy,
        ) {
            Text("Save Endpoint & PAT to Keystore")
        }
    }
}

private fun formatEpochMillis(epochMs: Long): String {
    return DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT, Locale.getDefault())
        .format(Date(epochMs))
}

private fun formatPasskeyTimestamps(passkey: PasskeyRecord): String {
    val createdText = formatEpochMillis(passkey.createdAt)
    val lastUsedText = passkey.lastUsedAt?.let(::formatEpochMillis) ?: "Never"
    return "Created: $createdText · Last used: $lastUsedText"
}

@Composable
private fun TokensSection(
    authState: AuthUiState,
    authStore: TypicaAuthStore,
    colors: TypicaColors,
    scope: CoroutineScope,
    newTokenName: String,
    onNewTokenNameChange: (String) -> Unit,
    newTokenType: AuthTokenType,
    onNewTokenTypeChange: (AuthTokenType) -> Unit,
    selectedScopes: Set<AuthTokenScope>,
    onSelectedScopesChange: (Set<AuthTokenScope>) -> Unit,
) {
    AuthGroupCard(title = "Create Scoped PAT / MCP Token", colors = colors) {
        OutlinedTextField(
            value = newTokenName,
            onValueChange = onNewTokenNameChange,
            label = { Text("Token Name (e.g. Claude Desktop MCP)") },
            singleLine = true,
            modifier = Modifier.fillMaxWidth(),
        )

        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            listOf(AuthTokenType.PAT, AuthTokenType.MCP).forEach { type ->
                FilterChip(
                    selected = newTokenType == type,
                    onClick = { onNewTokenTypeChange(type) },
                    label = { Text(type.displayTitle) },
                )
            }
        }

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            AuthTokenScope.entries.forEach { tokenScope ->
                val active = tokenScope in selectedScopes
                FilterChip(
                    selected = active,
                    onClick = {
                        onSelectedScopesChange(
                            if (active) selectedScopes - tokenScope else selectedScopes + tokenScope
                        )
                    },
                    label = { Text(tokenScope.wireValue) },
                )
            }
        }

        Button(
            onClick = {
                val name = newTokenName
                onNewTokenNameChange("")
                scope.launch {
                    runCatching {
                        authStore.createScopedToken(
                            name = name,
                            tokenType = newTokenType,
                            scopes = selectedScopes.toList(),
                        )
                        authStore.refreshTokens()
                    }
                }
            },
            enabled = newTokenName.isNotBlank() && selectedScopes.isNotEmpty() && authState.isSignedIn && !authState.isBusy,
        ) {
            Text("Generate Token")
        }

        authState.lastCreatedRawToken?.let { rawToken ->
            Surface(
                color = colors.bgSecondary,
                shape = RoundedCornerShape(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                SelectionContainer {
                    Text(
                        text = "Copy token now (shown once): $rawToken",
                        fontFamily = FontFamily.Monospace,
                        style = MaterialTheme.typography.bodySmall,
                        modifier = Modifier.padding(10.dp),
                    )
                }
            }
        }
    }

    AuthGroupCard(title = "Active Tokens", colors = colors) {
        OutlinedButton(
            onClick = { scope.launch { runCatching { authStore.refreshTokens() } } },
            enabled = authState.isSignedIn && !authState.isBusy,
        ) {
            Text("Refresh Tokens")
        }

        authState.tokens.forEach { token ->
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = "${token.name} (${token.tokenType})",
                        style = MaterialTheme.typography.bodyMedium,
                        fontWeight = FontWeight.Medium,
                    )
                    Text(
                        text = token.scopes.joinToString(", "),
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.fgMuted,
                    )
                }
                OutlinedButton(
                    onClick = { scope.launch { runCatching { authStore.revokeToken(token.id) } } },
                    enabled = !authState.isBusy,
                ) {
                    Text("Revoke", color = colors.error)
                }
            }
        }
    }
}

@Composable
private fun DeviceLockSection(
    wsState: WorkspaceUiState,
    authState: AuthUiState,
    authStore: TypicaAuthStore,
    colors: TypicaColors,
    pinEntry: String,
    onPinEntryChange: (String) -> Unit,
    pinConfirmation: String,
    onPinConfirmationChange: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    AuthGroupCard(title = "Local Device PIN Gate (Argon2id)", colors = colors) {
        Text(
            text = if (wsState.pinConfigured) "Local PIN Configured" else "No Local PIN Configured",
            style = MaterialTheme.typography.bodyMedium,
            fontWeight = FontWeight.Medium,
            color = if (wsState.pinConfigured) colors.success else colors.fgSecondary,
        )
        OutlinedTextField(
            value = pinEntry,
            onValueChange = onPinEntryChange,
            label = { Text("New PIN (4+ digits or characters)") },
            singleLine = true,
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
            modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            value = pinConfirmation,
            onValueChange = onPinConfirmationChange,
            label = { Text("Confirm PIN") },
            singleLine = true,
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
            modifier = Modifier.fillMaxWidth(),
        )
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(
                onClick = {
                    val p = pinEntry
                    val c = pinConfirmation
                    onPinEntryChange("")
                    onPinConfirmationChange("")
                    runCatching { authStore.setLocalPin(p, c) }
                },
                enabled = pinEntry.isNotEmpty() && pinConfirmation.isNotEmpty(),
            ) {
                Text("Save Local PIN")
            }
            if (wsState.pinConfigured) {
                OutlinedButton(
                    onClick = {
                        onDismiss()
                        runCatching { authStore.lockApp() }
                    }
                ) {
                    Text("Lock Workspace Now")
                }
            }
        }
    }

    AuthGroupCard(title = "Biometric Gate (BiometricPrompt)", colors = colors) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text("Allow Biometric App Unlock", style = MaterialTheme.typography.bodyMedium)
            Switch(
                checked = authState.biometricAppUnlockEnabled,
                onCheckedChange = authStore::setBiometricAppUnlockEnabled,
            )
        }
        Text(
            text = if (authState.canUseBiometrics) {
                "Strong biometric hardware available via Android BiometricPrompt."
            } else {
                "Strong biometrics currently unavailable; local PIN remains primary unlock."
            },
            style = MaterialTheme.typography.labelSmall,
            color = colors.fgMuted,
        )
    }
}

@Composable
private fun VaultSection(
    wsState: WorkspaceUiState,
    authState: AuthUiState,
    authStore: TypicaAuthStore,
    colors: TypicaColors,
    scope: CoroutineScope,
    vaultPassphrase: String,
    onVaultPassphraseChange: (String) -> Unit,
    vaultConfirmPassphrase: String,
    onVaultConfirmPassphraseChange: (String) -> Unit,
    recoveryConfirmed: Boolean,
    onRecoveryConfirmedChange: (Boolean) -> Unit,
    recoveryKeyInput: String,
    onRecoveryKeyInputChange: (String) -> Unit,
    rotationNewPassphrase: String,
    onRotationNewPassphraseChange: (String) -> Unit,
    rotationConfirmPassphrase: String,
    onRotationConfirmPassphraseChange: (String) -> Unit,
) {
    if (authState.vaultServerSyncPending) {
        AuthGroupCard(title = "Privacy Vault Server Sync Pending", colors = colors) {
            Text(
                text = "Local Privacy Vault credentials have not been confirmed by the server. Retry syncing them or import existing server vault parameters.",
                style = MaterialTheme.typography.bodySmall,
                color = colors.warning,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(
                    onClick = { scope.launch { runCatching { authStore.retrySyncVaultParamsToServer() } } },
                    enabled = authState.isSignedIn && !authState.isBusy,
                ) {
                    Text("Retry Server Sync")
                }
                OutlinedButton(
                    onClick = { scope.launch { runCatching { authStore.syncVaultParamsFromServer() } } },
                    enabled = authState.isSignedIn && !authState.isBusy,
                ) {
                    Text("Import Server Params")
                }
            }
        }
    }

    authState.incompleteRotationWarning?.let { warning ->
        AuthGroupCard(title = "Incomplete Remote Rotation", colors = colors) {
            Text(
                text = warning,
                style = MaterialTheme.typography.bodySmall,
                color = colors.warning,
            )
            Text(
                text = "Pending outbox items: ${wsState.outboxPending}",
                style = MaterialTheme.typography.labelSmall,
                color = colors.fgSecondary,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(
                    onClick = { scope.launch { runCatching { authStore.syncPendingVaultRotation() } } },
                    enabled = wsState.syncConfigured && !wsState.isSyncing && !authState.isBusy,
                ) {
                    Text(if (wsState.isSyncing) "Syncing..." else "Run Sync Now")
                }
                OutlinedButton(
                    onClick = { authStore.clearIncompleteRotationWarning() },
                    enabled = !authState.isBusy,
                ) {
                    Text("Dismiss")
                }
            }
        }
    }

    authState.pendingRecoverySetup?.let { recovery ->
        AuthGroupCard(title = "24-Word Privacy Vault Recovery Key", colors = colors) {
            Text(
                text = "Store these 24 words offline. Losing your passphrase and recovery key permanently locks your E2EE vault.",
                style = MaterialTheme.typography.bodySmall,
                color = colors.warning,
            )
            authState.lastVaultRotationResult?.let { rot ->
                val summary = if (rot.incompleteRemoteRotation) {
                    "Credentials rotated; ${rot.pendingOutbox} rekeyed item(s) still need Sync${rot.pushError?.let { ": $it" } ?: "."}"
                } else if (rot.syncedRemote) {
                    "Rotated and synced ${rot.rekeyedItems} item(s), ${rot.rekeyedRevisionsCount} revision(s)."
                } else {
                    "Rotated local vault credentials."
                }
                Text(
                    text = summary,
                    style = MaterialTheme.typography.labelSmall,
                    color = if (rot.incompleteRemoteRotation) colors.warning else colors.success,
                )
            }
            Surface(
                color = colors.bgSecondary,
                shape = RoundedCornerShape(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                SelectionContainer {
                    Column(
                        modifier = Modifier.padding(10.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Text(
                            text = recovery.recoveryKeyMnemonic,
                            fontFamily = FontFamily.Monospace,
                            style = MaterialTheme.typography.bodySmall,
                        )
                        Text(
                            text = "Base32: ${recovery.recoveryKeyBase32}",
                            fontFamily = FontFamily.Monospace,
                            style = MaterialTheme.typography.labelSmall,
                            color = colors.fgSecondary,
                        )
                    }
                }
            }
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("I stored my 24-word recovery key safely.", style = MaterialTheme.typography.bodySmall)
                Switch(
                    checked = recoveryConfirmed,
                    onCheckedChange = onRecoveryConfirmedChange,
                )
            }
            Button(
                onClick = {
                    authStore.acknowledgeRecoveryKeySaved()
                    onRecoveryConfirmedChange(false)
                },
                enabled = recoveryConfirmed,
            ) {
                Text("Continue")
            }
        }
    }

    when {
        !wsState.vaultConfigured -> {
            AuthGroupCard(title = "Initialize E2EE Privacy Vault", colors = colors) {
                OutlinedTextField(
                    value = vaultPassphrase,
                    onValueChange = onVaultPassphraseChange,
                    label = { Text("Vault Passphrase (8+ characters)") },
                    singleLine = true,
                    visualTransformation = PasswordVisualTransformation(),
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = vaultConfirmPassphrase,
                    onValueChange = onVaultConfirmPassphraseChange,
                    label = { Text("Confirm Vault Passphrase") },
                    singleLine = true,
                    visualTransformation = PasswordVisualTransformation(),
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                    modifier = Modifier.fillMaxWidth(),
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Button(
                        onClick = {
                            if (vaultPassphrase != vaultConfirmPassphrase) {
                                return@Button
                            }
                            val pass = vaultPassphrase
                            onVaultPassphraseChange("")
                            onVaultConfirmPassphraseChange("")
                            scope.launch {
                                runCatching { authStore.setupPrivacyVault(pass) }
                            }
                        },
                        enabled = vaultPassphrase.length >= 8 &&
                            vaultPassphrase == vaultConfirmPassphrase &&
                            !authState.isBusy,
                    ) {
                        Text("Create Privacy Vault")
                    }
                    if (authState.isSignedIn) {
                        OutlinedButton(
                            onClick = { scope.launch { runCatching { authStore.syncVaultParamsFromServer() } } },
                            enabled = !authState.isBusy,
                        ) {
                            Text("Sync from Server")
                        }
                    }
                }
            }
        }
        !wsState.vaultUnlocked -> {
            AuthGroupCard(title = "Unlock Privacy Vault", colors = colors) {
                OutlinedTextField(
                    value = vaultPassphrase,
                    onValueChange = onVaultPassphraseChange,
                    label = { Text("Vault Passphrase") },
                    singleLine = true,
                    visualTransformation = PasswordVisualTransformation(),
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                    modifier = Modifier.fillMaxWidth(),
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Button(
                        onClick = {
                            val pass = vaultPassphrase
                            onVaultPassphraseChange("")
                            runCatching { authStore.unlockVault(pass) }
                        },
                        enabled = vaultPassphrase.isNotEmpty() && !authState.isBusy,
                    ) {
                        Icon(Icons.Default.LockOpen, contentDescription = null, modifier = Modifier.size(16.dp))
                        Text(" Unlock Vault")
                    }
                    if (authState.biometricVaultUnlockEnabled && authState.canUseBiometrics) {
                        OutlinedButton(
                            onClick = { scope.launch { runCatching { authStore.unlockVaultWithBiometrics() } } },
                            enabled = !authState.isBusy,
                        ) {
                            Icon(Icons.Default.Fingerprint, contentDescription = null, modifier = Modifier.size(16.dp))
                            Text(" Biometrics")
                        }
                    }
                }
            }

            AuthGroupCard(title = "Unlock with Recovery Key", colors = colors) {
                OutlinedTextField(
                    value = recoveryKeyInput,
                    onValueChange = onRecoveryKeyInputChange,
                    label = { Text("24-Word or Base32 Recovery Key") },
                    minLines = 2,
                    maxLines = 4,
                    modifier = Modifier.fillMaxWidth(),
                )
                Button(
                    onClick = {
                        val rk = recoveryKeyInput
                        val result = runCatching { authStore.unlockVaultWithRecoveryKey(rk) }
                        if (result.getOrNull() == true) {
                            onRecoveryKeyInputChange("")
                        }
                    },
                    enabled = recoveryKeyInput.isNotBlank() && !authState.isBusy,
                ) {
                    Icon(Icons.Default.Key, contentDescription = null, modifier = Modifier.size(16.dp))
                    Text(" Unlock with Recovery Key")
                }
            }
        }
        else -> {
            AuthGroupCard(title = "Privacy Vault Unlocked", colors = colors) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(Icons.Default.LockOpen, contentDescription = null, tint = colors.success)
                    Text(
                        text = "XChaCha20-Poly1305 Vault Key Active in Memory",
                        style = MaterialTheme.typography.bodyMedium,
                        color = colors.success,
                    )
                }

                if (!authState.biometricVaultUnlockEnabled && authState.canUseBiometrics) {
                    OutlinedTextField(
                        value = vaultPassphrase,
                        onValueChange = onVaultPassphraseChange,
                        label = { Text("Confirm Passphrase for Keystore Biometric Cache") },
                        singleLine = true,
                        visualTransformation = PasswordVisualTransformation(),
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                        modifier = Modifier.fillMaxWidth(),
                    )
                    OutlinedButton(
                        onClick = {
                            val pass = vaultPassphrase
                            onVaultPassphraseChange("")
                            scope.launch {
                                runCatching { authStore.enableBiometricVaultUnlock(pass) }
                            }
                        },
                        enabled = vaultPassphrase.isNotEmpty() && !authState.isBusy,
                    ) {
                        Text("Enable Biometric Vault Unlock")
                    }
                } else if (authState.biometricVaultUnlockEnabled) {
                    OutlinedButton(
                        onClick = { authStore.disableBiometricVaultUnlock() },
                        enabled = !authState.isBusy,
                    ) {
                        Text("Disable Biometric Vault Unlock")
                    }
                }

                Button(
                    onClick = { authStore.lockVault() },
                    colors = ButtonDefaults.buttonColors(containerColor = colors.error),
                ) {
                    Icon(Icons.Default.Lock, contentDescription = null, modifier = Modifier.size(16.dp))
                    Text(" Lock & Redact Privacy Vault")
                }
            }
        }
    }

    if (wsState.vaultConfigured) {
        AuthGroupCard(title = "Rotate Passphrase with Recovery Key", colors = colors) {
            Text(
                text = if (wsState.syncConfigured || authState.isSignedIn) {
                    "Enter your 24-word or Base32 recovery key and a new passphrase to rotate and sync vault credentials."
                } else {
                    "Enter your 24-word or Base32 recovery key and a new passphrase to rotate local vault credentials."
                },
                style = MaterialTheme.typography.bodySmall,
                color = colors.fgSecondary,
            )
            OutlinedTextField(
                value = recoveryKeyInput,
                onValueChange = onRecoveryKeyInputChange,
                label = { Text("24-Word or Base32 Recovery Key") },
                minLines = 2,
                maxLines = 4,
                modifier = Modifier.fillMaxWidth(),
            )
            OutlinedTextField(
                value = rotationNewPassphrase,
                onValueChange = onRotationNewPassphraseChange,
                label = { Text("New Vault Passphrase (8+ characters)") },
                singleLine = true,
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                modifier = Modifier.fillMaxWidth(),
            )
            OutlinedTextField(
                value = rotationConfirmPassphrase,
                onValueChange = onRotationConfirmPassphraseChange,
                label = { Text("Confirm New Passphrase") },
                singleLine = true,
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                modifier = Modifier.fillMaxWidth(),
            )
            Button(
                onClick = {
                    val rk = recoveryKeyInput
                    val newPass = rotationNewPassphrase
                    scope.launch {
                        try {
                            authStore.recoverVaultWithRemoteSync(
                                recoveryInput = rk,
                                newPassphrase = newPass,
                            )
                            onRecoveryKeyInputChange("")
                            onRotationNewPassphraseChange("")
                            onRotationConfirmPassphraseChange("")
                            onRecoveryConfirmedChange(false)
                        } catch (err: CancellationException) {
                            throw err
                        } catch (_: Throwable) {
                        }
                    }
                },
                enabled = recoveryKeyInput.isNotBlank() &&
                    rotationNewPassphrase.length >= 8 &&
                    rotationNewPassphrase == rotationConfirmPassphrase &&
                    !authState.isBusy,
            ) {
                Text("Rotate Vault Passphrase")
            }
        }
    }
}

@Composable
private fun StatusBanner(
    text: String,
    tint: androidx.compose.ui.graphics.Color,
) {
    Surface(
        color = tint.copy(alpha = 0.14f),
        shape = RoundedCornerShape(8.dp),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Text(
            text = text,
            color = tint,
            style = MaterialTheme.typography.bodySmall,
            modifier = Modifier.padding(10.dp),
        )
    }
}

@Composable
private fun AuthGroupCard(
    title: String,
    colors: TypicaColors,
    content: @Composable () -> Unit,
) {
    Surface(
        color = colors.bgElevated,
        shape = RoundedCornerShape(12.dp),
        modifier = Modifier
            .fillMaxWidth()
            .border(1.dp, colors.border, RoundedCornerShape(12.dp)),
    ) {
        Column(
            modifier = Modifier.padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text(
                text = title,
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                color = colors.fgPrimary,
            )
            content()
        }
    }
}

package io.damao.typica.ui.auth

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Fingerprint
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.damao.typica.auth.TypicaAuthStore
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.ui.theme.LocalTypicaColors
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

@Composable
fun DeviceLockGateScreen(
    workspaceState: TypicaWorkspaceState,
    authStore: TypicaAuthStore,
    modifier: Modifier = Modifier,
) {
    val colors = LocalTypicaColors.current
    val wsState by workspaceState.uiState.collectAsStateWithLifecycle()
    val authState by authStore.uiState.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()

    var pinInput by remember { mutableStateOf("") }
    var isEvaluatingBiometrics by remember { mutableStateOf(false) }
    var countdownSeconds by remember(wsState.pinLockoutRemainingSeconds) {
        mutableIntStateOf(wsState.pinLockoutRemainingSeconds)
    }

    LaunchedEffect(wsState.pinLockoutRemainingSeconds) {
        countdownSeconds = wsState.pinLockoutRemainingSeconds
        while (countdownSeconds > 0) {
            delay(1_000L)
            countdownSeconds = (countdownSeconds - 1).coerceAtLeast(0)
        }
    }

    DisposableEffect(Unit) {
        authStore.refreshCapabilities()
        onDispose {
            pinInput = ""
        }
    }

    val submitPin = {
        val candidate = pinInput
        pinInput = ""
        authStore.unlockAppWithPin(candidate)
    }

    Box(
        modifier = modifier
            .fillMaxSize()
            .background(colors.bgPrimary)
            .padding(24.dp),
        contentAlignment = Alignment.Center,
    ) {
        Surface(
            color = colors.bgElevated,
            shape = RoundedCornerShape(16.dp),
            modifier = Modifier
                .widthIn(max = 380.dp)
                .fillMaxWidth()
                .border(1.dp, colors.border, RoundedCornerShape(16.dp)),
        ) {
            Column(
                modifier = Modifier.padding(24.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Icon(
                    imageVector = Icons.Default.Lock,
                    contentDescription = "Locked",
                    tint = colors.accent,
                    modifier = Modifier.size(44.dp),
                )

                Text(
                    text = "Typica Locked",
                    style = MaterialTheme.typography.titleLarge,
                    fontWeight = FontWeight.SemiBold,
                    color = colors.fgPrimary,
                )

                Text(
                    text = "Enter your local PIN or authenticate with biometrics to access your workspace.",
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.fgSecondary,
                    textAlign = TextAlign.Center,
                )

                OutlinedTextField(
                    value = pinInput,
                    onValueChange = { pinInput = it },
                    label = { Text("Local PIN") },
                    singleLine = true,
                    visualTransformation = PasswordVisualTransformation(),
                    keyboardOptions = KeyboardOptions(
                        keyboardType = KeyboardType.Password,
                        imeAction = ImeAction.Done,
                    ),
                    keyboardActions = KeyboardActions(
                        onDone = {
                            if (pinInput.isNotBlank() && countdownSeconds == 0) {
                                submitPin()
                            }
                        }
                    ),
                    modifier = Modifier.fillMaxWidth(),
                )

                val errorText = when {
                    countdownSeconds > 0 -> {
                        val unit = if (countdownSeconds == 1) "second" else "seconds"
                        "Too many failed PIN attempts. Try again in $countdownSeconds $unit."
                    }
                    else -> authState.errorMessage ?: wsState.lastError
                }

                if (!errorText.isNullOrBlank()) {
                    Text(
                        text = errorText,
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.error,
                        textAlign = TextAlign.Center,
                    )
                }

                Spacer(modifier = Modifier.height(4.dp))

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Button(
                        onClick = { submitPin() },
                        enabled = pinInput.isNotBlank() && countdownSeconds == 0,
                        modifier = Modifier.weight(1f),
                    ) {
                        Text("Unlock with PIN")
                    }

                    if (authState.biometricAppUnlockEnabled && authState.canUseBiometrics) {
                        OutlinedButton(
                            onClick = {
                                isEvaluatingBiometrics = true
                                scope.launch {
                                    try {
                                        runCatching { authStore.unlockAppWithBiometrics() }
                                    } finally {
                                        isEvaluatingBiometrics = false
                                    }
                                }
                            },
                            enabled = !isEvaluatingBiometrics,
                        ) {
                            Icon(
                                imageVector = Icons.Default.Fingerprint,
                                contentDescription = "Biometrics",
                                modifier = Modifier.size(18.dp),
                            )
                        }
                    }
                }
            }
        }
    }
}

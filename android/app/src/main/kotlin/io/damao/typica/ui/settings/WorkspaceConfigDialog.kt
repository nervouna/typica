package io.damao.typica.ui.settings

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.CloudOff
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import io.damao.typica.data.canSaveRemoteConfig
import io.damao.typica.data.validateConfigBaseRevisionInput
import io.damao.typica.settings.ThemeStudioController
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.ui.theme.TypicaColors
import uniffi.typica_ffi.FfiKeymapMode

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun WorkspaceConfigDialog(
    workspaceState: TypicaWorkspaceState,
    onDismiss: () -> Unit,
) {
    val colors = LocalTypicaColors.current
    val state by workspaceState.uiState.collectAsStateWithLifecycle()

    var configKeyInput by remember { mutableStateOf("theme.active") }
    var configValueJsonInput by remember { mutableStateOf("\"dark\"") }
    var configBaseRevisionInput by remember { mutableStateOf("") }
    var keymapOverridesDraft by remember {
        mutableStateOf(
            formatKeymapOverridesForEditor(state.keymapOverridesJson)
                ?: ThemeStudioController.DEFAULT_KEYMAP_OVERRIDES_TEMPLATE
        )
    }

    val baseRevisionValidation = remember(configBaseRevisionInput) {
        validateConfigBaseRevisionInput(configBaseRevisionInput)
    }
    val keymapOverridesValidationError = remember(keymapOverridesDraft) {
        val candidate = keymapOverridesDraft.trim().ifEmpty { "{\"version\":1}" }
        workspaceState.validateKeymapOverridesJson(candidate)
    }

    LaunchedEffect(workspaceState, state.syncConfigured, state.isAppLocked) {
        if (!state.isAppLocked) {
            workspaceState.refreshAiGlobalPolicy()
            workspaceState.refreshRemoteKeymapConfig()
            val trimmed = configKeyInput.trim()
            if (trimmed.isNotEmpty()) {
                workspaceState.refreshRemoteConfig(trimmed)
            }
        }
    }

    LaunchedEffect(state.keymapOverridesJson) {
        val formatted = formatKeymapOverridesForEditor(state.keymapOverridesJson)
        if (formatted != null) {
            keymapOverridesDraft = formatted
        } else if (state.keymapOverridesJson == null) {
            keymapOverridesDraft = ThemeStudioController.DEFAULT_KEYMAP_OVERRIDES_TEMPLATE
        }
    }

    LaunchedEffect(state.inspectedConfigEntry) {
        val entry = state.inspectedConfigEntry ?: return@LaunchedEffect
        if (entry.key == configKeyInput.trim()) {
            configValueJsonInput = entry.valueJson
            configBaseRevisionInput = entry.revision.toString()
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
                                text = "Workspace Config & AI",
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Text(
                                text = if (state.syncConfigured) {
                                    "Remote Sync Connected"
                                } else {
                                    "Offline Cached Mode"
                                },
                                style = MaterialTheme.typography.labelSmall,
                                color = colors.fgMuted,
                            )
                        }
                    },
                    navigationIcon = {
                        IconButton(onClick = onDismiss) {
                            Icon(Icons.Default.Close, contentDescription = "Close Workspace Config")
                        }
                    },
                )
            },
        ) { paddingValues ->
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(paddingValues)
                    .verticalScroll(rememberScrollState())
                    .padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                ConfigGroupCard(title = "Global AI Indexing (ai.global_enabled)", colors = colors) {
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
                                text = "Enable Workspace AI Indexing",
                                style = MaterialTheme.typography.bodyMedium,
                                fontWeight = FontWeight.Medium,
                                color = colors.fgPrimary,
                            )
                            Text(
                                text = if (state.aiGlobalPolicy.enabled) {
                                    "Standard items participate in multimodal & semantic indexing."
                                } else {
                                    "Paused by workspace policy (ai.global_enabled = false)."
                                },
                                style = MaterialTheme.typography.labelSmall,
                                color = colors.fgSecondary,
                            )
                        }
                        Switch(
                            checked = state.aiGlobalPolicy.enabled,
                            onCheckedChange = { enabled ->
                                workspaceState.setAiGlobalEnabled(enabled)
                            },
                            enabled = !state.isAppLocked &&
                                !state.isLoadingAiGlobalPolicy &&
                                !state.isUpdatingAiGlobalPolicy,
                        )
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Text(
                            text = state.aiGlobalPolicy.revision?.let { "rev $it" } ?: "unconfigured",
                            style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                            color = colors.fgMuted,
                        )
                        if (state.aiGlobalPolicyIsCachedFallback) {
                            PolicyBadge(
                                label = "Cached (Offline)",
                                bg = colors.warning.copy(alpha = 0.16f),
                                fg = colors.warning,
                            )
                        } else if (state.syncConfigured) {
                            PolicyBadge(
                                label = "Synced",
                                bg = colors.success.copy(alpha = 0.16f),
                                fg = colors.success,
                            )
                        } else {
                            PolicyBadge(
                                label = "Local",
                                bg = colors.bgSecondary,
                                fg = colors.fgMuted,
                            )
                        }
                        Row(
                            modifier = Modifier.weight(1f),
                            horizontalArrangement = Arrangement.End,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            if (state.isLoadingAiGlobalPolicy || state.isUpdatingAiGlobalPolicy) {
                                CircularProgressIndicator(
                                    modifier = Modifier.size(18.dp),
                                    strokeWidth = 2.dp,
                                )
                            } else {
                                IconButton(
                                    onClick = { workspaceState.refreshAiGlobalPolicy() },
                                    enabled = !state.isAppLocked,
                                ) {
                                    Icon(
                                        imageVector = Icons.Default.Refresh,
                                        contentDescription = "Refresh Global AI Policy",
                                        tint = colors.accent,
                                    )
                                }
                            }
                        }
                    }

                    state.aiGlobalPolicyConflict?.let { conflict ->
                        Surface(
                            color = colors.error.copy(alpha = 0.12f),
                            shape = RoundedCornerShape(8.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Column(
                                modifier = Modifier.padding(10.dp),
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    Icon(
                                        imageVector = Icons.Default.Warning,
                                        contentDescription = null,
                                        tint = colors.error,
                                        modifier = Modifier.size(16.dp),
                                    )
                                    Text(
                                        text = "Revision Conflict (409): $conflict",
                                        style = MaterialTheme.typography.bodySmall,
                                        color = colors.error,
                                    )
                                }
                                OutlinedButton(
                                    onClick = { workspaceState.refreshAiGlobalPolicy() },
                                    enabled = !state.isAppLocked && !state.isLoadingAiGlobalPolicy,
                                ) {
                                    Text("Reload Latest Policy")
                                }
                            }
                        }
                    } ?: state.aiGlobalPolicyError?.let { error ->
                        Surface(
                            color = colors.error.copy(alpha = 0.12f),
                            shape = RoundedCornerShape(8.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Row(
                                modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                            ) {
                                Text(
                                    text = error,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = colors.error,
                                    modifier = Modifier.weight(1f),
                                )
                                TextButton(onClick = workspaceState::clearAiGlobalPolicyError) {
                                    Text("Dismiss")
                                }
                            }
                        }
                    } ?: state.aiGlobalPolicyMessage?.let { message ->
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            if (state.aiGlobalPolicyIsCachedFallback) {
                                Icon(
                                    imageVector = Icons.Default.CloudOff,
                                    contentDescription = null,
                                    tint = colors.warning,
                                    modifier = Modifier.size(14.dp),
                                )
                            }
                            Text(
                                text = message,
                                style = MaterialTheme.typography.labelSmall,
                                color = colors.fgSecondary,
                            )
                        }
                    }

                    Text(
                        text = "Privacy Vault (e2ee_v1) items are always strictly excluded from AI indexing regardless of this toggle.",
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.fgMuted,
                    )
                }

                ConfigGroupCard(title = "Keymap Mode & Overrides (keymap.mode / keymap.overrides)", colors = colors) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        listOf(
                            FfiKeymapMode.DEFAULT to "Default",
                            FfiKeymapMode.VIM to "Vim",
                            FfiKeymapMode.EMACS to "Emacs",
                        ).forEach { (mode, label) ->
                            FilterChip(
                                selected = state.keymapMode == mode,
                                onClick = { workspaceState.saveKeymapMode(mode) },
                                enabled = !state.isAppLocked && !state.isSavingKeymapConfig,
                                label = { Text(label) },
                            )
                        }
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Text(
                            text = state.keymapModeEntry?.let { "rev ${it.revision}" } ?: "local",
                            style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                            color = colors.fgMuted,
                        )
                        if (state.keymapConfigIsCachedFallback) {
                            PolicyBadge(
                                label = "Cached (Offline)",
                                bg = colors.warning.copy(alpha = 0.16f),
                                fg = colors.warning,
                            )
                        } else if (state.syncConfigured) {
                            PolicyBadge(
                                label = "Synced",
                                bg = colors.success.copy(alpha = 0.16f),
                                fg = colors.success,
                            )
                        } else {
                            PolicyBadge(
                                label = "Local",
                                bg = colors.bgSecondary,
                                fg = colors.fgMuted,
                            )
                        }
                        Row(
                            modifier = Modifier.weight(1f),
                            horizontalArrangement = Arrangement.End,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            if (state.isLoadingKeymapConfig || state.isSavingKeymapConfig) {
                                CircularProgressIndicator(
                                    modifier = Modifier.size(18.dp),
                                    strokeWidth = 2.dp,
                                )
                            } else {
                                IconButton(
                                    onClick = { workspaceState.refreshRemoteKeymapConfig() },
                                    enabled = !state.isAppLocked,
                                ) {
                                    Icon(
                                        imageVector = Icons.Default.Refresh,
                                        contentDescription = "Refresh Keymap Config",
                                        tint = colors.accent,
                                    )
                                }
                            }
                        }
                    }

                    state.pendingRemoteKeymapOverrides?.let { pending ->
                        Surface(
                            color = colors.warning.copy(alpha = 0.14f),
                            shape = RoundedCornerShape(8.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Column(
                                modifier = Modifier.padding(10.dp),
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    Icon(
                                        imageVector = Icons.Default.Warning,
                                        contentDescription = null,
                                        tint = colors.warning,
                                        modifier = Modifier.size(16.dp),
                                    )
                                    Text(
                                        text = "Pending Remote Keymap Overrides (rev ${pending.revision})",
                                        style = MaterialTheme.typography.labelMedium,
                                        fontWeight = FontWeight.SemiBold,
                                        color = colors.warning,
                                    )
                                }
                                Text(
                                    text = "This synced keymap update binds sensitive commands and is held until you approve it. Current active overrides remain in effect.",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = colors.fgPrimary,
                                )
                                if (pending.sensitiveCommands.isNotEmpty()) {
                                    Text(
                                        text = "Sensitive commands: ${pending.sensitiveCommands.joinToString(", ")}",
                                        style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                                        color = colors.fgSecondary,
                                    )
                                }
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    OutlinedButton(
                                        onClick = { workspaceState.dismissPendingRemoteKeymapOverrides() },
                                        enabled = !state.isAppLocked,
                                        modifier = Modifier.weight(1f),
                                    ) {
                                        Text("Dismiss")
                                    }
                                    Button(
                                        onClick = { workspaceState.approvePendingRemoteKeymapOverrides() },
                                        enabled = !state.isAppLocked,
                                        modifier = Modifier.weight(1f),
                                    ) {
                                        Text("Approve & Activate")
                                    }
                                }
                            }
                        }
                    }

                    OutlinedTextField(
                        value = keymapOverridesDraft,
                        onValueChange = { keymapOverridesDraft = it },
                        label = { Text("Keymap Overrides JSON (keymap.overrides)") },
                        isError = keymapOverridesValidationError != null,
                        supportingText = keymapOverridesValidationError?.let { err ->
                            { Text(text = err, color = colors.error) }
                        },
                        textStyle = TextStyle(fontFamily = FontFamily.Monospace, fontSize = 12.sp),
                        minLines = 5,
                        maxLines = 12,
                        modifier = Modifier.fillMaxWidth(),
                    )

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        OutlinedButton(
                            onClick = {
                                keymapOverridesDraft = ThemeStudioController.DEFAULT_KEYMAP_OVERRIDES_TEMPLATE
                            },
                            enabled = !state.isAppLocked && !state.isSavingKeymapConfig,
                            modifier = Modifier.weight(1f),
                        ) {
                            Text("Reset Template")
                        }
                        Button(
                            onClick = { workspaceState.saveKeymapOverrides(keymapOverridesDraft) },
                            enabled = !state.isAppLocked &&
                                !state.isSavingKeymapConfig &&
                                keymapOverridesValidationError == null,
                            modifier = Modifier.weight(1f),
                        ) {
                            Text(if (state.isSavingKeymapConfig) "Saving..." else "Save Overrides")
                        }
                    }

                    state.keymapConfigConflict?.let { conflict ->
                        Surface(
                            color = colors.error.copy(alpha = 0.12f),
                            shape = RoundedCornerShape(8.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Column(
                                modifier = Modifier.padding(10.dp),
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Text(
                                    text = "Revision Conflict (409): $conflict",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = colors.error,
                                )
                                OutlinedButton(
                                    onClick = { workspaceState.refreshRemoteKeymapConfig() },
                                    enabled = !state.isAppLocked && !state.isLoadingKeymapConfig,
                                ) {
                                    Text("Reload Latest Keymap")
                                }
                            }
                        }
                    } ?: state.keymapConfigError?.let { error ->
                        Surface(
                            color = colors.error.copy(alpha = 0.12f),
                            shape = RoundedCornerShape(8.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Row(
                                modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                            ) {
                                Text(
                                    text = error,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = colors.error,
                                    modifier = Modifier.weight(1f),
                                )
                                TextButton(onClick = workspaceState::clearKeymapConfigError) {
                                    Text("Dismiss")
                                }
                            }
                        }
                    } ?: state.keymapConfigStatusMessage?.let { status ->
                        Text(
                            text = status,
                            style = MaterialTheme.typography.labelSmall,
                            color = colors.fgSecondary,
                        )
                    }
                }

                ConfigGroupCard(title = "Remote Config Entry (/v1/config/:key)", colors = colors) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        listOf(
                            TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY,
                            TypicaRepository.ACTIVE_THEME_CONFIG_KEY,
                            TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY,
                            TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY,
                        ).forEach { presetKey ->
                            FilterChip(
                                selected = configKeyInput.trim() == presetKey,
                                onClick = {
                                    configKeyInput = presetKey
                                    workspaceState.refreshRemoteConfig(presetKey)
                                },
                                label = { Text(presetKey, maxLines = 1) },
                            )
                        }
                    }

                    OutlinedTextField(
                        value = configKeyInput,
                        onValueChange = { configKeyInput = it },
                        label = { Text("Config Key") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )

                    OutlinedTextField(
                        value = configValueJsonInput,
                        onValueChange = { configValueJsonInput = it },
                        label = { Text("JSON Value") },
                        textStyle = TextStyle(fontFamily = FontFamily.Monospace, fontSize = 13.sp),
                        modifier = Modifier.fillMaxWidth(),
                    )

                    OutlinedTextField(
                        value = configBaseRevisionInput,
                        onValueChange = { configBaseRevisionInput = it },
                        label = { Text("Base Revision (optional, >= 1)") },
                        singleLine = true,
                        isError = !baseRevisionValidation.isValid,
                        supportingText = if (!baseRevisionValidation.isValid) {
                            {
                                Text(
                                    text = baseRevisionValidation.errorOrNull.orEmpty(),
                                    color = colors.error,
                                )
                            }
                        } else {
                            null
                        },
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                        modifier = Modifier.fillMaxWidth(),
                    )

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        OutlinedButton(
                            onClick = { workspaceState.refreshRemoteConfig(configKeyInput) },
                            enabled = !state.isAppLocked &&
                                !state.isLoadingConfig &&
                                configKeyInput.trim().isNotEmpty(),
                            modifier = Modifier.weight(1f),
                        ) {
                            Text(if (state.isLoadingConfig) "Loading..." else "Fetch")
                        }
                        Button(
                            onClick = {
                                workspaceState.saveRemoteConfig(
                                    key = configKeyInput,
                                    valueJson = configValueJsonInput,
                                    baseRevision = baseRevisionValidation.parsedRevision,
                                )
                            },
                            enabled = canSaveRemoteConfig(
                                isAppLocked = state.isAppLocked,
                                syncConfigured = state.syncConfigured,
                                isLoadingConfig = state.isLoadingConfig,
                                isSavingConfig = state.isSavingConfig,
                                keyInput = configKeyInput,
                                baseRevisionInput = configBaseRevisionInput,
                            ),
                            modifier = Modifier.weight(1f),
                        ) {
                            Text(if (state.isSavingConfig) "Saving..." else "Save")
                        }
                    }

                    state.inspectedConfigEntry?.let { entry ->
                        Surface(
                            color = colors.bgSecondary,
                            shape = RoundedCornerShape(8.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Column(
                                modifier = Modifier.padding(10.dp),
                                verticalArrangement = Arrangement.spacedBy(4.dp),
                            ) {
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.SpaceBetween,
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Text(
                                        text = "${entry.key} · rev ${entry.revision}",
                                        style = MaterialTheme.typography.labelMedium,
                                        fontWeight = FontWeight.SemiBold,
                                        color = colors.fgPrimary,
                                    )
                                    PolicyBadge(
                                        label = if (state.inspectedConfigIsCachedFallback) "Cached" else "Remote",
                                        bg = if (state.inspectedConfigIsCachedFallback) {
                                            colors.warning.copy(alpha = 0.16f)
                                        } else {
                                            colors.success.copy(alpha = 0.16f)
                                        },
                                        fg = if (state.inspectedConfigIsCachedFallback) {
                                            colors.warning
                                        } else {
                                            colors.success
                                        },
                                    )
                                }
                                Text(
                                    text = entry.valueJson,
                                    style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                                    color = colors.fgSecondary,
                                )
                            }
                        }
                    }

                    state.configConflict?.let { conflict ->
                        Surface(
                            color = colors.error.copy(alpha = 0.12f),
                            shape = RoundedCornerShape(8.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Column(
                                modifier = Modifier.padding(10.dp),
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Text(
                                    text = "Revision Conflict (409): $conflict",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = colors.error,
                                )
                                OutlinedButton(
                                    onClick = { workspaceState.refreshRemoteConfig(configKeyInput) },
                                    enabled = !state.isAppLocked && !state.isLoadingConfig,
                                ) {
                                    Text("Reload Latest Config")
                                }
                            }
                        }
                    } ?: state.configError?.let { error ->
                        Surface(
                            color = colors.error.copy(alpha = 0.12f),
                            shape = RoundedCornerShape(8.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Row(
                                modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                            ) {
                                Text(
                                    text = error,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = colors.error,
                                    modifier = Modifier.weight(1f),
                                )
                                TextButton(onClick = workspaceState::clearConfigError) {
                                    Text("Dismiss")
                                }
                            }
                        }
                    } ?: state.configStatusMessage?.let { status ->
                        Text(
                            text = status,
                            style = MaterialTheme.typography.labelSmall,
                            color = colors.fgSecondary,
                        )
                    }
                }

                if (state.cachedConfigs.isNotEmpty()) {
                    ConfigGroupCard(title = "Cached Workspace Configs", colors = colors) {
                        state.cachedConfigs.forEachIndexed { idx, entry ->
                            if (idx > 0) {
                                HorizontalDivider(color = colors.border)
                            }
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clickable {
                                        configKeyInput = entry.key
                                        configValueJsonInput = entry.valueJson
                                        configBaseRevisionInput = entry.revision.toString()
                                    }
                                    .padding(vertical = 4.dp),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Column(modifier = Modifier.weight(1f)) {
                                    Text(
                                        text = entry.key,
                                        style = MaterialTheme.typography.bodySmall,
                                        fontWeight = FontWeight.Medium,
                                        color = colors.fgPrimary,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                    Text(
                                        text = entry.valueJson,
                                        style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                                        color = colors.fgMuted,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                                Text(
                                    text = "rev ${entry.revision}",
                                    style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                                    color = colors.fgMuted,
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun PolicyBadge(
    label: String,
    bg: Color,
    fg: Color,
) {
    Surface(
        color = bg,
        shape = RoundedCornerShape(999.dp),
    ) {
        Text(
            text = label,
            color = fg,
            style = MaterialTheme.typography.labelSmall,
            fontWeight = FontWeight.SemiBold,
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp),
        )
    }
}

@Composable
private fun ConfigGroupCard(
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

internal fun formatKeymapOverridesForEditor(raw: String?): String? {
    val trimmed = raw?.trim()?.takeIf { it.isNotEmpty() && it != "null" } ?: return null
    val parsed = runCatching { TypicaJsonCodec.parse(trimmed) }.getOrNull() ?: return trimmed
    return TypicaJsonCodec.encode(parsed, pretty = true)
}

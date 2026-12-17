package io.damao.typica.ui.share

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Link
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.LockOpen
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Share
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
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
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.damao.typica.auth.TypicaAuthStore
import io.damao.typica.share.PublicShareController
import io.damao.typica.share.PublicShareRecord
import io.damao.typica.share.ShareExpiryPreset
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.ui.theme.TypicaColors
import kotlinx.coroutines.launch
import uniffi.typica_ffi.FfiEncryptionMode
import uniffi.typica_ffi.FfiItem
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun PublicShareDialog(
    item: FfiItem,
    authStore: TypicaAuthStore,
    shareController: PublicShareController,
    onOpenAuth: () -> Unit,
    onDismiss: () -> Unit,
) {
    val colors = LocalTypicaColors.current
    val authState by authStore.uiState.collectAsStateWithLifecycle()
    val shareState by shareController.state.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()
    val isVaultItem = item.encryptionMode == FfiEncryptionMode.E2EE_V1

    LaunchedEffect(item.id, authState.isSignedIn, isVaultItem) {
        shareController.loadShares(item, authStore)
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
                                text = "Public Share Links",
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Text(
                                text = item.title.ifBlank { "Untitled" },
                                style = MaterialTheme.typography.labelSmall,
                                color = colors.fgMuted,
                            )
                        }
                    },
                    navigationIcon = {
                        IconButton(onClick = onDismiss) {
                            Icon(Icons.Default.Close, contentDescription = "Close Share Dialog")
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
                ShareGroupCard(title = "Item", colors = colors) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Icon(Icons.Default.Share, contentDescription = null, tint = colors.accent)
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = item.title.ifBlank { "Untitled" },
                                style = MaterialTheme.typography.bodyMedium,
                                fontWeight = FontWeight.SemiBold,
                                color = colors.fgPrimary,
                            )
                            Text(
                                text = "${item.kind.name.lowercase()} · ${if (isVaultItem) "e2ee_v1" else "standard"}",
                                style = MaterialTheme.typography.labelSmall,
                                color = colors.fgMuted,
                            )
                        }
                    }
                }

                shareState.errorMessage?.let { error ->
                    ShareBanner(
                        text = error,
                        tint = colors.error,
                        actionLabel = if (!isVaultItem && authState.isSignedIn) "Retry" else null,
                        onAction = {
                            scope.launch { shareController.loadShares(item, authStore) }
                        },
                    )
                }

                shareState.statusMessage?.let { status ->
                    ShareBanner(
                        text = status,
                        tint = colors.success,
                    )
                }

                when {
                    isVaultItem -> {
                        ShareGroupCard(title = "Sharing Unavailable for Privacy Vault Items", colors = colors) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Icon(Icons.Default.Warning, contentDescription = null, tint = colors.warning)
                                Text(
                                    text = "Encrypted Privacy Vault items (e2ee_v1) cannot be publicly shared.",
                                    style = MaterialTheme.typography.bodyMedium,
                                    color = colors.warning,
                                )
                            }
                            Text(
                                text = "Duplicate or move content outside the Privacy Vault to create a public read-only link.",
                                style = MaterialTheme.typography.bodySmall,
                                color = colors.fgSecondary,
                            )
                        }
                    }
                    !authState.isSignedIn -> {
                        ShareGroupCard(title = "Sign-In Required", colors = colors) {
                            Text(
                                text = "Sign in or configure a bearer token and server endpoint before managing public share links.",
                                style = MaterialTheme.typography.bodySmall,
                                color = colors.fgSecondary,
                            )
                            Button(
                                onClick = {
                                    onDismiss()
                                    onOpenAuth()
                                },
                            ) {
                                Text("Open Auth & Sync Settings")
                            }
                        }
                    }
                    else -> {
                        ShareGroupCard(title = "Create Share Link", colors = colors) {
                            OutlinedTextField(
                                value = shareState.customSlug,
                                onValueChange = shareController::updateCustomSlug,
                                label = { Text("Optional custom slug (4-64 chars: A-Z, 0-9, -, _)") },
                                singleLine = true,
                                modifier = Modifier.fillMaxWidth(),
                            )
                            OutlinedTextField(
                                value = shareState.password,
                                onValueChange = shareController::updatePassword,
                                label = { Text("Optional share password") },
                                singleLine = true,
                                visualTransformation = PasswordVisualTransformation(),
                                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                                modifier = Modifier.fillMaxWidth(),
                            )
                            Text(
                                text = "Expiration",
                                style = MaterialTheme.typography.labelMedium,
                                color = colors.fgSecondary,
                            )
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .horizontalScroll(rememberScrollState()),
                                horizontalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                ShareExpiryPreset.entries.forEach { preset ->
                                    FilterChip(
                                        selected = shareState.expiryPreset == preset,
                                        onClick = { shareController.updateExpiryPreset(preset) },
                                        label = { Text(preset.displayTitle) },
                                    )
                                }
                            }
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Text("Allow Download", style = MaterialTheme.typography.bodyMedium)
                                Switch(
                                    checked = shareState.allowDownload,
                                    onCheckedChange = shareController::updateAllowDownload,
                                )
                            }
                            Button(
                                onClick = {
                                    scope.launch {
                                        shareController.createShare(item, authStore)
                                    }
                                },
                                enabled = !shareState.isSubmitting,
                            ) {
                                if (shareState.isSubmitting) {
                                    CircularProgressIndicator(
                                        modifier = Modifier.size(16.dp),
                                        strokeWidth = 2.dp,
                                    )
                                    Spacer(modifier = Modifier.width(8.dp))
                                    Text("Creating...")
                                } else {
                                    Icon(Icons.Default.Link, contentDescription = null, modifier = Modifier.size(16.dp))
                                    Spacer(modifier = Modifier.width(8.dp))
                                    Text("Create Share Link")
                                }
                            }
                        }

                        ShareGroupCard(
                            title = "Active Share Links (${shareState.activeShares.size})",
                            colors = colors,
                        ) {
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.End,
                            ) {
                                TextButton(
                                    onClick = {
                                        scope.launch { shareController.loadShares(item, authStore) }
                                    },
                                    enabled = !shareState.isLoading,
                                ) {
                                    Icon(Icons.Default.Refresh, contentDescription = null, modifier = Modifier.size(16.dp))
                                    Spacer(modifier = Modifier.width(4.dp))
                                    Text("Refresh")
                                }
                            }

                            when {
                                shareState.isLoading && shareState.activeShares.isEmpty() -> {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                                    ) {
                                        CircularProgressIndicator(
                                            modifier = Modifier.size(16.dp),
                                            strokeWidth = 2.dp,
                                        )
                                        Text(
                                            text = "Loading share links...",
                                            style = MaterialTheme.typography.bodySmall,
                                            color = colors.fgMuted,
                                        )
                                    }
                                }
                                shareState.activeShares.isEmpty() -> {
                                    Text(
                                        text = "No active share links for this item.",
                                        style = MaterialTheme.typography.bodySmall,
                                        color = colors.fgMuted,
                                    )
                                }
                                else -> {
                                    shareState.activeShares.forEach { share ->
                                        ActiveShareRow(
                                            share = share,
                                            resolvedUrl = shareController.resolvedUrlString(share, authStore),
                                            isRevoking = share.slug in shareState.revokingSlugs,
                                            colors = colors,
                                            onCopy = { shareController.copyShareLink(share, authStore) },
                                            onRevoke = {
                                                scope.launch { shareController.revokeShare(share.slug, authStore) }
                                            },
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ActiveShareRow(
    share: PublicShareRecord,
    resolvedUrl: String,
    isRevoking: Boolean,
    colors: TypicaColors,
    onCopy: () -> Unit,
    onRevoke: () -> Unit,
) {
    Surface(
        color = colors.bgSecondary,
        shape = RoundedCornerShape(10.dp),
        modifier = Modifier
            .fillMaxWidth()
            .border(1.dp, colors.border, RoundedCornerShape(10.dp)),
    ) {
        Column(
            modifier = Modifier.padding(12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            SelectionContainer {
                Text(
                    text = resolvedUrl,
                    fontFamily = FontFamily.Monospace,
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.fgPrimary,
                )
            }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(
                    imageVector = if (share.hasPassword) Icons.Default.Lock else Icons.Default.LockOpen,
                    contentDescription = null,
                    modifier = Modifier.size(14.dp),
                    tint = colors.fgMuted,
                )
                val expirySuffix = share.expiresAt?.let { expires ->
                    val formatted = SimpleDateFormat("yyyy-MM-dd HH:mm", Locale.getDefault()).format(Date(expires))
                    " · Expires $formatted"
                }.orEmpty()
                Text(
                    text = "${if (share.hasPassword) "Password" else "No Password"} · ${if (share.allowDownload) "Download On" else "View Only"}$expirySuffix",
                    style = MaterialTheme.typography.labelSmall,
                    color = colors.fgMuted,
                )
            }
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedButton(onClick = onCopy) {
                    Icon(Icons.Default.ContentCopy, contentDescription = null, modifier = Modifier.size(16.dp))
                    Spacer(modifier = Modifier.width(6.dp))
                    Text("Copy Link")
                }
                OutlinedButton(
                    onClick = onRevoke,
                    enabled = !isRevoking,
                ) {
                    if (isRevoking) {
                        CircularProgressIndicator(
                            modifier = Modifier.size(16.dp),
                            strokeWidth = 2.dp,
                        )
                        Spacer(modifier = Modifier.width(6.dp))
                        Text("Revoking...")
                    } else {
                        Icon(
                            Icons.Default.Delete,
                            contentDescription = null,
                            modifier = Modifier.size(16.dp),
                            tint = colors.error,
                        )
                        Spacer(modifier = Modifier.width(6.dp))
                        Text("Revoke", color = colors.error)
                    }
                }
            }
        }
    }
}

@Composable
private fun ShareBanner(
    text: String,
    tint: Color,
    actionLabel: String? = null,
    onAction: (() -> Unit)? = null,
) {
    Surface(
        color = tint.copy(alpha = 0.14f),
        shape = RoundedCornerShape(8.dp),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier.padding(10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                text = text,
                color = tint,
                style = MaterialTheme.typography.bodySmall,
                modifier = Modifier.weight(1f),
            )
            if (actionLabel != null && onAction != null) {
                TextButton(onClick = onAction) {
                    Text(actionLabel, color = tint)
                }
            }
        }
    }
}

@Composable
private fun ShareGroupCard(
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

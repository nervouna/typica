package io.damao.typica.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.LockOpen
import androidx.compose.material.icons.filled.Palette
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Security
import androidx.compose.material.icons.filled.Share
import androidx.compose.material.icons.filled.Star
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.damao.typica.data.BlobThumbnailLoadResult
import io.damao.typica.state.WorkspaceUiState
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.ui.viewers.TypicaViewerRouter
import kotlinx.coroutines.flow.distinctUntilChanged
import uniffi.typica_ffi.FfiCommandDescriptor
import uniffi.typica_ffi.FfiEncryptionMode
import uniffi.typica_ffi.FfiItemKind
import uniffi.typica_ffi.FfiKeymapMode

@Composable
fun SidebarPane(
    state: WorkspaceUiState,
    onSelectAll: () -> Unit,
    onSelectPinned: () -> Unit,
    onSelectFolder: (String) -> Unit,
    onSelectTag: (String) -> Unit,
    onCreateFolder: (String, Boolean) -> Unit,
    onSelectTheme: (String) -> Unit,
    onOpenThemeStudio: () -> Unit = {},
    onOpenAuthSheet: () -> Unit = {},
    modifier: Modifier = Modifier,
) {
    val colors = LocalTypicaColors.current
    var showNewFolderDialog by remember { mutableStateOf(false) }
    var newFolderName by remember { mutableStateOf("") }
    var newFolderIsVault by remember { mutableStateOf(false) }

    Column(
        modifier = modifier
            .fillMaxHeight()
            .background(colors.bgSecondary)
            .verticalScroll(rememberScrollState())
            .padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = "Typica",
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
                color = colors.fgPrimary,
            )
            IconButton(onClick = { showNewFolderDialog = true }) {
                Icon(Icons.Default.Add, contentDescription = "New Folder", tint = colors.fgPrimary)
            }
        }

        SidebarRow(
            label = "All Items",
            selected = state.selectedFolderId == null && state.selectedTagName == null && !state.pinnedOnly,
            onClick = onSelectAll,
        )
        SidebarRow(
            label = "Pinned",
            selected = state.pinnedOnly,
            onClick = onSelectPinned,
        )

        HorizontalDivider(color = colors.border, modifier = Modifier.padding(vertical = 4.dp))
        Text(
            text = "Folders",
            style = MaterialTheme.typography.labelSmall,
            color = colors.fgMuted,
        )
        state.folders.forEach { folder ->
            val prefix = if (folder.isVault) "[Vault] " else ""
            SidebarRow(
                label = "$prefix${folder.name}",
                selected = state.selectedFolderId == folder.id,
                onClick = { onSelectFolder(folder.id) },
            )
        }

        if (state.tags.isNotEmpty()) {
            HorizontalDivider(color = colors.border, modifier = Modifier.padding(vertical = 4.dp))
            Text(
                text = "Tags",
                style = MaterialTheme.typography.labelSmall,
                color = colors.fgMuted,
            )
            state.tags.forEach { tag ->
                SidebarRow(
                    label = "#${tag.name}",
                    selected = state.selectedTagName == tag.name,
                    onClick = { onSelectTag(tag.name) },
                )
            }
        }

        if (state.themePresets.isNotEmpty() || state.customThemes.isNotEmpty()) {
            HorizontalDivider(color = colors.border, modifier = Modifier.padding(vertical = 4.dp))
            Text(
                text = "Theme",
                style = MaterialTheme.typography.labelSmall,
                color = colors.fgMuted,
            )
            state.themePresets.forEach { preset ->
                SidebarRow(
                    label = preset.name,
                    selected = state.activeTheme?.id == preset.id,
                    onClick = { onSelectTheme(preset.id) },
                )
            }
            state.customThemes.forEach { custom ->
                SidebarRow(
                    label = custom.name,
                    selected = state.activeTheme?.id == custom.id,
                    onClick = { onSelectTheme(custom.id) },
                )
            }
        }

        HorizontalDivider(color = colors.border, modifier = Modifier.padding(vertical = 4.dp))
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(8.dp))
                .background(colors.bgSecondary)
                .clickable(onClick = onOpenThemeStudio)
                .padding(horizontal = 10.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Icon(Icons.Default.Palette, contentDescription = null, tint = colors.accent)
            Text(
                text = "Theme Studio",
                style = MaterialTheme.typography.bodyMedium,
                color = colors.fgPrimary,
            )
        }
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(8.dp))
                .background(colors.bgSecondary)
                .clickable(onClick = onOpenAuthSheet)
                .padding(horizontal = 10.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Icon(Icons.Default.Security, contentDescription = null, tint = colors.accent)
            Text(
                text = "Auth & Privacy Vault",
                style = MaterialTheme.typography.bodyMedium,
                color = colors.fgPrimary,
            )
        }
    }

    if (showNewFolderDialog) {
        AlertDialog(
            onDismissRequest = {
                showNewFolderDialog = false
                newFolderIsVault = false
            },
            title = { Text("Create Folder") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    OutlinedTextField(
                        value = newFolderName,
                        onValueChange = { newFolderName = it },
                        label = { Text("Folder name") },
                        singleLine = true,
                    )
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text("E2EE Privacy Vault Folder", style = MaterialTheme.typography.bodySmall)
                        Switch(
                            checked = newFolderIsVault,
                            onCheckedChange = { newFolderIsVault = it },
                        )
                    }
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        onCreateFolder(newFolderName, newFolderIsVault)
                        newFolderName = ""
                        newFolderIsVault = false
                        showNewFolderDialog = false
                    }
                ) {
                    Text("Create")
                }
            },
            dismissButton = {
                TextButton(
                    onClick = {
                        showNewFolderDialog = false
                        newFolderIsVault = false
                    }
                ) {
                    Text("Cancel")
                }
            },
        )
    }
}

@Composable
private fun SidebarRow(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val colors = LocalTypicaColors.current
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(8.dp))
            .background(if (selected) colors.bgSelection else colors.bgSecondary)
            .clickable(onClick = onClick)
            .padding(horizontal = 10.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.bodyMedium,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
            color = if (selected) colors.accent else colors.fgPrimary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
fun ItemListPane(
    state: WorkspaceUiState,
    onSearchQueryChange: (String) -> Unit,
    onSelectKindFilter: (FfiItemKind?) -> Unit,
    onSelectItem: (String) -> Unit,
    onCreateNote: () -> Unit,
    onListScrollChanged: (Int, Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalTypicaColors.current
    val listState = remember(
        state.selectedFolderId,
        state.selectedTagName,
        state.pinnedOnly,
        state.selectedKindFilter,
    ) {
        LazyListState(
            firstVisibleItemIndex = state.listScrollIndex,
            firstVisibleItemScrollOffset = state.listScrollOffsetPx,
        )
    }

    LaunchedEffect(listState) {
        snapshotFlow { listState.firstVisibleItemIndex to listState.firstVisibleItemScrollOffset }
            .distinctUntilChanged()
            .collect { (index, offset) ->
                onListScrollChanged(index, offset)
            }
    }

    Column(
        modifier = modifier
            .fillMaxHeight()
            .background(colors.bgPrimary)
            .padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            OutlinedTextField(
                value = state.searchQuery,
                onValueChange = onSearchQueryChange,
                leadingIcon = { Icon(Icons.Default.Search, contentDescription = "Search") },
                trailingIcon = {
                    if (state.searchQuery.isNotEmpty()) {
                        IconButton(onClick = { onSearchQueryChange("") }) {
                            Icon(Icons.Default.Close, contentDescription = "Clear search")
                        }
                    }
                },
                placeholder = { Text("Search notes & media") },
                singleLine = true,
                modifier = Modifier.weight(1f),
            )
            IconButton(onClick = onCreateNote) {
                Icon(Icons.Default.Add, contentDescription = "New Note", tint = colors.accent)
            }
        }

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            FilterChip(
                selected = state.selectedKindFilter == null,
                onClick = { onSelectKindFilter(null) },
                label = { Text("All") },
            )
            FfiItemKind.entries.forEach { kind ->
                FilterChip(
                    selected = state.selectedKindFilter == kind,
                    onClick = {
                        onSelectKindFilter(if (state.selectedKindFilter == kind) null else kind)
                    },
                    label = { Text(kind.name.lowercase()) },
                )
            }
        }

        LazyColumn(
            state = listState,
            modifier = Modifier.fillMaxSize(),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            if (state.searchQuery.isNotBlank()) {
                items(state.searchHits, key = { it.itemId }) { hit ->
                    val selected = state.selectedItemId == hit.itemId
                    ItemRowCard(
                        title = hit.title.ifBlank { "Untitled" },
                        subtitle = hit.snippet,
                        kindLabel = hit.kind.name.lowercase(),
                        isPinned = false,
                        isLocked = hit.fromVault && !state.vaultUnlocked,
                        selected = selected,
                        onClick = { onSelectItem(hit.itemId) },
                    )
                }
            } else {
                items(state.items, key = { it.id }) { item ->
                    val selected = state.selectedItemId == item.id
                    ItemRowCard(
                        title = item.title.ifBlank { "Untitled" },
                        subtitle = item.contentInline?.lineSequence()?.firstOrNull().orEmpty(),
                        kindLabel = item.kind.name.lowercase(),
                        isPinned = item.pinned,
                        isLocked = item.decryptionLocked,
                        selected = selected,
                        onClick = { onSelectItem(item.id) },
                    )
                }
            }
        }
    }
}

@Composable
private fun ItemRowCard(
    title: String,
    subtitle: String,
    kindLabel: String,
    isPinned: Boolean,
    isLocked: Boolean,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val colors = LocalTypicaColors.current
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(10.dp))
            .background(if (selected) colors.bgSelection else colors.bgSecondary)
            .border(
                width = 1.dp,
                color = if (selected) colors.accent else colors.border,
                shape = RoundedCornerShape(10.dp),
            )
            .clickable(onClick = onClick)
            .padding(10.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = title,
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.SemiBold,
                color = colors.fgPrimary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            if (isPinned) {
                Icon(
                    imageVector = Icons.Default.Star,
                    contentDescription = "Pinned",
                    tint = colors.accent,
                )
            }
            if (isLocked) {
                Icon(
                    imageVector = Icons.Default.Lock,
                    contentDescription = "Locked",
                    tint = colors.fgMuted,
                )
            }
        }
        if (subtitle.isNotBlank()) {
            Text(
                text = subtitle,
                style = MaterialTheme.typography.bodySmall,
                color = colors.fgSecondary,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
        Text(
            text = kindLabel,
            style = MaterialTheme.typography.labelSmall,
            color = colors.fgMuted,
        )
    }
}

@Composable
fun EditorPane(
    state: WorkspaceUiState,
    cachedBlobLoader: (String) -> ByteArray?,
    onKeymapModeChange: (FfiKeymapMode) -> Unit,
    onTitleChange: (String) -> Unit,
    onContentChange: (String, Int, Int, Int?, Int?) -> Unit,
    onSelectionChange: (Int, Int) -> Unit,
    onScrollChanged: (Int) -> Unit,
    onFocusChanged: (Boolean) -> Unit,
    onExecuteCommand: (String) -> Unit,
    onUpdateTags: (List<String>) -> Unit,
    onSelectLinkedItem: (String) -> Unit,
    onSave: () -> Unit,
    onTogglePin: () -> Unit,
    onShare: () -> Unit = {},
    onDelete: () -> Unit,
    onToggleInspector: () -> Unit,
    onOpenVaultUnlock: () -> Unit = {},
    modifier: Modifier = Modifier,
    thumbnailLoader: suspend (String) -> BlobThumbnailLoadResult? = { null },
    remoteBlobFetcher: (suspend (String, Boolean) -> ByteArray)? = null,
) {
    val colors = LocalTypicaColors.current
    val draft = state.editorDraft

    Column(
        modifier = modifier
            .fillMaxHeight()
            .background(colors.bgPrimary)
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        if (draft.itemId == null) {
            Box(
                modifier = Modifier.fillMaxSize(),
                contentAlignment = Alignment.Center,
            ) {
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Text(
                        text = "Select or create an item",
                        style = MaterialTheme.typography.titleMedium,
                        color = colors.fgSecondary,
                    )
                    state.coldStartLatencyMs?.let { latency ->
                        Spacer(modifier = Modifier.height(6.dp))
                        Text(
                            text = "Cold start: ${"%.1f".format(latency)} ms · Outbox: ${state.outboxPending}",
                            style = MaterialTheme.typography.bodySmall,
                            color = colors.fgMuted,
                        )
                    }
                }
            }
            return
        }

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = buildString {
                    append(state.selectedItemDetail?.item?.kind?.name?.lowercase() ?: "note")
                    draft.baseRevision?.let { append(" · r$it") }
                    if (draft.isDirty) append(" · unsaved")
                },
                style = MaterialTheme.typography.labelMedium,
                color = colors.fgMuted,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(2.dp)) {
                IconButton(onClick = onSave, enabled = draft.isDirty) {
                    Icon(Icons.Default.Check, contentDescription = "Save")
                }
                IconButton(onClick = onTogglePin) {
                    Icon(
                        Icons.Default.Star,
                        contentDescription = "Pin",
                        tint = if (state.selectedItemDetail?.item?.pinned == true) colors.accent else colors.fgMuted,
                    )
                }
                IconButton(onClick = onShare) {
                    Icon(Icons.Default.Share, contentDescription = "Share")
                }
                IconButton(onClick = onToggleInspector) {
                    Icon(Icons.Default.Info, contentDescription = "Inspector")
                }
                IconButton(onClick = onDelete) {
                    Icon(Icons.Default.Delete, contentDescription = "Delete", tint = colors.error)
                }
            }
        }

        if (draft.isLocked) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(colors.bgSecondary, RoundedCornerShape(12.dp))
                    .padding(24.dp),
                contentAlignment = Alignment.Center,
            ) {
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Icon(Icons.Default.Lock, contentDescription = null, tint = colors.accent)
                    Text(
                        text = "This item is stored in the E2EE Privacy Vault and is currently locked.",
                        style = MaterialTheme.typography.bodyMedium,
                        color = colors.fgSecondary,
                    )
                    OutlinedButton(onClick = onOpenVaultUnlock) {
                        Icon(Icons.Default.LockOpen, contentDescription = null)
                        Text(" Unlock Privacy Vault")
                    }
                }
            }
            return
        }

        OutlinedTextField(
            value = draft.title,
            onValueChange = onTitleChange,
            label = { Text("Title") },
            singleLine = true,
            modifier = Modifier.fillMaxWidth(),
        )

        TypicaViewerRouter(
            state = state,
            cachedBlobLoader = cachedBlobLoader,
            onKeymapModeChange = onKeymapModeChange,
            onContentChange = onContentChange,
            onSelectionChange = onSelectionChange,
            onScrollChanged = onScrollChanged,
            onFocusChanged = onFocusChanged,
            onExecuteCommand = onExecuteCommand,
            onUpdateTags = onUpdateTags,
            onOpenLinkedItem = onSelectLinkedItem,
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
            thumbnailLoader = thumbnailLoader,
            remoteBlobFetcher = remoteBlobFetcher,
        )
    }
}

@Composable
fun InspectorPane(
    state: WorkspaceUiState,
    onSelectLinkedItem: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalTypicaColors.current
    val detail = state.selectedItemDetail
    Column(
        modifier = modifier
            .fillMaxHeight()
            .background(colors.bgSecondary)
            .verticalScroll(rememberScrollState())
            .padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(
            text = "Inspector",
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            color = colors.fgPrimary,
        )
        if (detail == null) {
            Text("No item selected", style = MaterialTheme.typography.bodySmall, color = colors.fgMuted)
            return
        }
        Text("ID: ${detail.item.id}", style = MaterialTheme.typography.bodySmall, color = colors.fgSecondary)
        Text("MIME: ${detail.item.mimeType}", style = MaterialTheme.typography.bodySmall, color = colors.fgSecondary)
        Text(
            text = if (detail.item.encryptionMode == FfiEncryptionMode.E2EE_V1) "Vault E2EE" else "Standard",
            style = MaterialTheme.typography.bodySmall,
            color = colors.fgSecondary,
        )
        Text("Revision: ${detail.item.revision}", style = MaterialTheme.typography.bodySmall, color = colors.fgSecondary)

        if (detail.tags.isNotEmpty()) {
            HorizontalDivider(color = colors.border)
            Text("Tags", style = MaterialTheme.typography.labelSmall, color = colors.fgMuted)
            detail.tags.forEach { tag ->
                Text("#${tag.name}", style = MaterialTheme.typography.bodySmall, color = colors.accent)
            }
        }

        if (detail.backlinks.isNotEmpty()) {
            HorizontalDivider(color = colors.border)
            Text("Backlinks", style = MaterialTheme.typography.labelSmall, color = colors.fgMuted)
            detail.backlinks.forEach { link ->
                Text(
                    text = link.item.title.ifBlank { link.item.id },
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.accent,
                    modifier = Modifier.clickable { onSelectLinkedItem(link.item.id) },
                )
            }
        }

        if (detail.outgoingLinks.isNotEmpty()) {
            HorizontalDivider(color = colors.border)
            Text("Outgoing Links", style = MaterialTheme.typography.labelSmall, color = colors.fgMuted)
            detail.outgoingLinks.forEach { link ->
                Text(
                    text = link.item.title.ifBlank { link.item.id },
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.accent,
                    modifier = Modifier.clickable { onSelectLinkedItem(link.item.id) },
                )
            }
        }
    }
}

@Composable
fun CommandPaletteDialog(
    query: String,
    commands: List<FfiCommandDescriptor>,
    onQueryChange: (String) -> Unit,
    onExecuteCommand: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    val colors = LocalTypicaColors.current
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Command Palette") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(
                    value = query,
                    onValueChange = onQueryChange,
                    label = { Text("Type a command...") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                LazyColumn(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(260.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    items(commands, key = { it.id }) { cmd ->
                        Surface(
                            color = colors.bgSecondary,
                            shape = RoundedCornerShape(8.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .clickable { onExecuteCommand(cmd.id) },
                        ) {
                            Column(modifier = Modifier.padding(10.dp)) {
                                Text(
                                    text = cmd.title,
                                    style = MaterialTheme.typography.bodyMedium,
                                    fontWeight = FontWeight.Medium,
                                    color = colors.fgPrimary,
                                )
                                Text(
                                    text = "${cmd.id} · ${cmd.category}",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = colors.fgMuted,
                                )
                            }
                        }
                    }
                }
            }
        },
        confirmButton = {
            TextButton(onClick = onDismiss) {
                Text("Close")
            }
        },
    )
}

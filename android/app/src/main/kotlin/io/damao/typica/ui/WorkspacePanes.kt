package io.damao.typica.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.AutoAwesome
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.CloudOff
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.Hub
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.KeyboardArrowUp
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.LockOpen
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Palette
import androidx.compose.material.icons.filled.PauseCircle
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Security
import androidx.compose.material.icons.filled.Share
import androidx.compose.material.icons.filled.Star
import androidx.compose.material.icons.filled.Tune
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.AssistChip
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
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
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEvent
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isAltPressed
import androidx.compose.ui.input.key.isCtrlPressed
import androidx.compose.ui.input.key.isMetaPressed
import androidx.compose.ui.input.key.isShiftPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import io.damao.typica.data.BlobThumbnailLoadResult
import io.damao.typica.data.ExportFormat
import io.damao.typica.data.ExportedItem
import io.damao.typica.data.SearchMode
import io.damao.typica.state.EditorPresentationMode
import io.damao.typica.state.WorkspaceUiState
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.ui.theme.parseHexColor
import io.damao.typica.ui.viewers.TypicaViewerRouter
import kotlinx.coroutines.flow.distinctUntilChanged
import uniffi.typica_ffi.FfiAiIndexStatus
import uniffi.typica_ffi.FfiCommandDescriptor
import uniffi.typica_ffi.FfiEncryptionMode
import uniffi.typica_ffi.FfiFolder
import uniffi.typica_ffi.FfiFolderAiPolicy
import uniffi.typica_ffi.FfiFolderPatch
import uniffi.typica_ffi.FfiItem
import uniffi.typica_ffi.FfiItemKind
import uniffi.typica_ffi.FfiKeymapMode
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

private data class OrderedFolderRow(
    val folder: FfiFolder,
    val depth: Int,
)

private fun orderedFolders(folders: List<FfiFolder>): List<OrderedFolderRow> {
    val result = mutableListOf<OrderedFolderRow>()
    val visited = linkedSetOf<String>()
    val folderIds = folders.mapTo(mutableSetOf()) { it.id }

    fun appendChildren(parentId: String?, depth: Int) {
        val children = folders
            .filter { it.parentId == parentId }
            .sortedWith(compareBy<FfiFolder> { it.sortOrder }.thenBy { it.name.lowercase() })
        for (child in children) {
            if (visited.add(child.id)) {
                result.add(OrderedFolderRow(child, depth))
                appendChildren(child.id, depth + 1)
            }
        }
    }

    appendChildren(null, 0)
    for (orphan in folders) {
        val pid = orphan.parentId
        if (pid != null && pid !in folderIds && visited.add(orphan.id)) {
            result.add(OrderedFolderRow(orphan, 0))
            appendChildren(orphan.id, 1)
        }
    }
    return result
}

private fun validParentFoldersFor(folders: List<FfiFolder>, folderId: String): List<FfiFolder> {
    val excluded = linkedSetOf(folderId)
    val queue = ArrayDeque<String>()
    queue.addLast(folderId)
    while (queue.isNotEmpty()) {
        val cur = queue.removeFirst()
        for (f in folders) {
            if (f.parentId == cur && excluded.add(f.id)) {
                queue.addLast(f.id)
            }
        }
    }
    return folders.filterNot { it.id in excluded }
}

private fun folderAiPolicyLabel(policy: FfiFolderAiPolicy): String {
    return when (policy) {
        FfiFolderAiPolicy.INHERIT -> "Inherit"
        FfiFolderAiPolicy.ENABLED -> "AI On"
        FfiFolderAiPolicy.DISABLED -> "AI Off"
    }
}

@Composable
fun SidebarPane(
    state: WorkspaceUiState,
    onSelectAll: () -> Unit,
    onSelectPinned: () -> Unit,
    onSelectFolder: (String) -> Unit,
    onSelectTag: (String) -> Unit,
    onCreateFolder: (String, Boolean) -> Unit,
    onSelectTheme: (String) -> Unit,
    onOpenGraph: () -> Unit = {},
    onOpenThemeStudio: () -> Unit = {},
    onOpenConfigSheet: () -> Unit = {},
    onOpenAuthSheet: () -> Unit = {},
    modifier: Modifier = Modifier,
    onSelectTrash: () -> Unit = {},
    onCreateFolderWithParent: ((String, String?, Boolean) -> Unit)? = null,
    onUpdateFolder: (String, FfiFolderPatch) -> Unit = { _, _ -> },
    onDeleteFolder: (String, Boolean) -> Unit = { _, _ -> },
    onCreateTag: (String, String?) -> Unit = { _, _ -> },
    onDeleteTag: (String, Boolean) -> Unit = { _, _ -> },
) {
    val colors = LocalTypicaColors.current
    var showNewFolderDialog by remember { mutableStateOf(false) }
    var newFolderName by remember { mutableStateOf("") }
    var newFolderParentId by remember { mutableStateOf<String?>(null) }
    var newFolderIsVault by remember { mutableStateOf(false) }
    var editingFolder by remember { mutableStateOf<FfiFolder?>(null) }
    var folderEditName by remember { mutableStateOf("") }
    var folderEditParentId by remember { mutableStateOf<String?>(null) }
    var folderEditIcon by remember { mutableStateOf("") }
    var folderEditAiPolicy by remember { mutableStateOf(FfiFolderAiPolicy.INHERIT) }
    var confirmPermanentDeleteFolder by remember { mutableStateOf<FfiFolder?>(null) }
    var showNewTagDialog by remember { mutableStateOf(false) }
    var newTagName by remember { mutableStateOf("") }
    var newTagColor by remember { mutableStateOf("") }
    var confirmPermanentDeleteTagId by remember { mutableStateOf<Pair<String, String>?>(null) }

    val orderedFolderRows = remember(state.folders) { orderedFolders(state.folders) }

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
            IconButton(onClick = {
                newFolderParentId = null
                newFolderName = ""
                newFolderIsVault = false
                showNewFolderDialog = true
            }) {
                Icon(Icons.Default.Add, contentDescription = "New Folder", tint = colors.fgPrimary)
            }
        }

        SidebarRow(
            label = "All Items",
            selected = !state.isGraphVisible &&
                !state.trashOnly &&
                state.selectedFolderId == null &&
                state.selectedTagName == null &&
                !state.pinnedOnly,
            onClick = onSelectAll,
        )
        SidebarRow(
            label = "Pinned",
            selected = !state.isGraphVisible && !state.trashOnly && state.pinnedOnly,
            onClick = onSelectPinned,
        )
        SidebarRow(
            label = "Trash",
            selected = !state.isGraphVisible && state.trashOnly,
            onClick = onSelectTrash,
        )
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(8.dp))
                .background(if (state.isGraphVisible) colors.bgSelection else colors.bgSecondary)
                .clickable(onClick = onOpenGraph)
                .padding(horizontal = 10.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Icon(
                imageVector = Icons.Default.Hub,
                contentDescription = null,
                tint = if (state.isGraphVisible) colors.accent else colors.fgPrimary,
                modifier = Modifier.size(16.dp),
            )
            Text(
                text = "Knowledge Graph",
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = if (state.isGraphVisible) FontWeight.SemiBold else FontWeight.Normal,
                color = if (state.isGraphVisible) colors.accent else colors.fgPrimary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }

        HorizontalDivider(color = colors.border, modifier = Modifier.padding(vertical = 4.dp))
        Text(
            text = "Folders",
            style = MaterialTheme.typography.labelSmall,
            color = colors.fgMuted,
        )
        orderedFolderRows.forEach { row ->
            val folder = row.folder
            var menuExpanded by remember(folder.id) { mutableStateOf(false) }
            val selected = !state.isGraphVisible && !state.trashOnly && state.selectedFolderId == folder.id
            val label = buildString {
                if (folder.isVault) append("[Vault] ")
                append(folder.name)
                if (folder.aiIndexPolicy != FfiFolderAiPolicy.INHERIT) {
                    append(" (${folderAiPolicyLabel(folder.aiIndexPolicy)})")
                }
            }
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(start = (row.depth * 12).dp)
                    .clip(RoundedCornerShape(8.dp))
                    .background(if (selected) colors.bgSelection else colors.bgSecondary)
                    .clickable { onSelectFolder(folder.id) }
                    .padding(start = 10.dp, end = 2.dp, top = 4.dp, bottom = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = label,
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                    color = if (selected) colors.accent else colors.fgPrimary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                Box {
                    IconButton(
                        onClick = { menuExpanded = true },
                        modifier = Modifier.size(28.dp),
                    ) {
                        Icon(
                            imageVector = Icons.Default.MoreVert,
                            contentDescription = "Folder Actions",
                            tint = colors.fgMuted,
                            modifier = Modifier.size(16.dp),
                        )
                    }
                    DropdownMenu(
                        expanded = menuExpanded,
                        onDismissRequest = { menuExpanded = false },
                    ) {
                        DropdownMenuItem(
                            text = { Text("New Subfolder...") },
                            onClick = {
                                menuExpanded = false
                                newFolderParentId = folder.id
                                newFolderName = ""
                                newFolderIsVault = folder.isVault
                                showNewFolderDialog = true
                            },
                        )
                        DropdownMenuItem(
                            text = { Text("Edit Folder / AI Policy...") },
                            onClick = {
                                menuExpanded = false
                                editingFolder = folder
                                folderEditName = folder.name
                                folderEditParentId = folder.parentId
                                folderEditIcon = folder.icon.orEmpty()
                                folderEditAiPolicy = folder.aiIndexPolicy
                            },
                        )
                        DropdownMenuItem(
                            text = { Text("Move to Trash") },
                            onClick = {
                                menuExpanded = false
                                onDeleteFolder(folder.id, false)
                            },
                        )
                        DropdownMenuItem(
                            text = { Text("Delete Permanently", color = colors.error) },
                            onClick = {
                                menuExpanded = false
                                confirmPermanentDeleteFolder = folder
                            },
                        )
                    }
                }
            }
        }

        HorizontalDivider(color = colors.border, modifier = Modifier.padding(vertical = 4.dp))
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = "Tags",
                style = MaterialTheme.typography.labelSmall,
                color = colors.fgMuted,
            )
            IconButton(
                onClick = {
                    newTagName = ""
                    newTagColor = ""
                    showNewTagDialog = true
                },
                modifier = Modifier.size(24.dp),
            ) {
                Icon(
                    imageVector = Icons.Default.Add,
                    contentDescription = "New Tag",
                    tint = colors.fgMuted,
                    modifier = Modifier.size(16.dp),
                )
            }
        }
        state.tags.forEach { tag ->
            var tagMenuExpanded by remember(tag.id) { mutableStateOf(false) }
            val selected = !state.isGraphVisible && !state.trashOnly && state.selectedTagName == tag.name
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(8.dp))
                    .background(if (selected) colors.bgSelection else colors.bgSecondary)
                    .clickable { onSelectTag(tag.name) }
                    .padding(start = 10.dp, end = 2.dp, top = 4.dp, bottom = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                tag.color?.takeIf { it.isNotBlank() }?.let { hex ->
                    Box(
                        modifier = Modifier
                            .size(8.dp)
                            .clip(CircleShape)
                            .background(parseHexColor(hex, colors.accent)),
                    )
                }
                Text(
                    text = "#${tag.name}",
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                    color = if (selected) colors.accent else colors.fgPrimary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                Box {
                    IconButton(
                        onClick = { tagMenuExpanded = true },
                        modifier = Modifier.size(28.dp),
                    ) {
                        Icon(
                            imageVector = Icons.Default.MoreVert,
                            contentDescription = "Tag Actions",
                            tint = colors.fgMuted,
                            modifier = Modifier.size(16.dp),
                        )
                    }
                    DropdownMenu(
                        expanded = tagMenuExpanded,
                        onDismissRequest = { tagMenuExpanded = false },
                    ) {
                        DropdownMenuItem(
                            text = { Text("Filter by Tag") },
                            onClick = {
                                tagMenuExpanded = false
                                onSelectTag(tag.name)
                            },
                        )
                        DropdownMenuItem(
                            text = { Text("Move to Trash") },
                            onClick = {
                                tagMenuExpanded = false
                                onDeleteTag(tag.id, false)
                            },
                        )
                        DropdownMenuItem(
                            text = { Text("Delete Permanently", color = colors.error) },
                            onClick = {
                                tagMenuExpanded = false
                                confirmPermanentDeleteTagId = tag.id to tag.name
                            },
                        )
                    }
                }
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
                .clickable(onClick = onOpenConfigSheet)
                .padding(horizontal = 10.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(Icons.Default.Tune, contentDescription = null, tint = colors.accent)
                Text(
                    text = "Workspace Config & AI",
                    style = MaterialTheme.typography.bodyMedium,
                    color = colors.fgPrimary,
                )
            }
            Text(
                text = if (state.aiGlobalPolicy.enabled) "AI On" else "AI Off",
                style = MaterialTheme.typography.labelSmall,
                fontWeight = FontWeight.SemiBold,
                color = if (state.aiGlobalPolicy.enabled) colors.success else colors.warning,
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
                newFolderParentId = null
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
                    if (state.folders.isNotEmpty()) {
                        Text("Parent Folder", style = MaterialTheme.typography.labelSmall, color = colors.fgMuted)
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            FilterChip(
                                selected = newFolderParentId == null,
                                onClick = { newFolderParentId = null },
                                label = { Text("Root") },
                            )
                            state.folders.forEach { candidate ->
                                FilterChip(
                                    selected = newFolderParentId == candidate.id,
                                    onClick = { newFolderParentId = candidate.id },
                                    label = { Text(candidate.name, maxLines = 1) },
                                )
                            }
                        }
                    }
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
                    enabled = newFolderName.trim().isNotEmpty(),
                    onClick = {
                        if (onCreateFolderWithParent != null) {
                            onCreateFolderWithParent(newFolderName, newFolderParentId, newFolderIsVault)
                        } else {
                            onCreateFolder(newFolderName, newFolderIsVault)
                        }
                        newFolderName = ""
                        newFolderParentId = null
                        newFolderIsVault = false
                        showNewFolderDialog = false
                    },
                ) {
                    Text("Create")
                }
            },
            dismissButton = {
                TextButton(
                    onClick = {
                        showNewFolderDialog = false
                        newFolderParentId = null
                        newFolderIsVault = false
                    },
                ) {
                    Text("Cancel")
                }
            },
        )
    }

    editingFolder?.let { folder ->
        val validParents = remember(state.folders, folder.id) {
            validParentFoldersFor(state.folders, folder.id)
        }
        AlertDialog(
            onDismissRequest = { editingFolder = null },
            title = { Text("Edit Folder") },
            text = {
                Column(
                    modifier = Modifier.verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    OutlinedTextField(
                        value = folderEditName,
                        onValueChange = { folderEditName = it },
                        label = { Text("Folder name") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    OutlinedTextField(
                        value = folderEditIcon,
                        onValueChange = { folderEditIcon = it },
                        label = { Text("Icon (optional)") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    Text("Parent Folder", style = MaterialTheme.typography.labelSmall, color = colors.fgMuted)
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        FilterChip(
                            selected = folderEditParentId == null,
                            onClick = { folderEditParentId = null },
                            label = { Text("Root") },
                        )
                        validParents.forEach { parent ->
                            FilterChip(
                                selected = folderEditParentId == parent.id,
                                onClick = { folderEditParentId = parent.id },
                                label = { Text(parent.name, maxLines = 1) },
                            )
                        }
                    }
                    Text("AI Index Policy", style = MaterialTheme.typography.labelSmall, color = colors.fgMuted)
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        FfiFolderAiPolicy.entries.forEach { policy ->
                            FilterChip(
                                selected = folderEditAiPolicy == policy,
                                onClick = { folderEditAiPolicy = policy },
                                label = { Text(folderAiPolicyLabel(policy)) },
                            )
                        }
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        OutlinedButton(
                            onClick = {
                                onDeleteFolder(folder.id, false)
                                editingFolder = null
                            },
                            modifier = Modifier.weight(1f),
                        ) {
                            Text("Trash")
                        }
                        OutlinedButton(
                            onClick = {
                                editingFolder = null
                                confirmPermanentDeleteFolder = folder
                            },
                            modifier = Modifier.weight(1f),
                        ) {
                            Text("Delete", color = colors.error)
                        }
                    }
                }
            },
            confirmButton = {
                Button(
                    enabled = folderEditName.trim().isNotEmpty(),
                    onClick = {
                        val trimmedName = folderEditName.trim()
                        val trimmedIcon = folderEditIcon.trim()
                        onUpdateFolder(
                            folder.id,
                            FfiFolderPatch(
                                name = trimmedName,
                                parentId = folderEditParentId,
                                clearParent = folderEditParentId == null,
                                icon = trimmedIcon.ifEmpty { null },
                                clearIcon = trimmedIcon.isEmpty(),
                                sortOrder = null,
                                aiIndexPolicy = folderEditAiPolicy,
                            ),
                        )
                        editingFolder = null
                    },
                ) {
                    Text("Save")
                }
            },
            dismissButton = {
                TextButton(onClick = { editingFolder = null }) {
                    Text("Cancel")
                }
            },
        )
    }

    confirmPermanentDeleteFolder?.let { folder ->
        AlertDialog(
            onDismissRequest = { confirmPermanentDeleteFolder = null },
            title = { Text("Delete Folder Permanently?") },
            text = {
                Text("Permanently delete \"${folder.name}\"? This action cannot be undone.")
            },
            confirmButton = {
                Button(
                    onClick = {
                        onDeleteFolder(folder.id, true)
                        confirmPermanentDeleteFolder = null
                    },
                ) {
                    Text("Delete Permanently")
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmPermanentDeleteFolder = null }) {
                    Text("Cancel")
                }
            },
        )
    }

    if (showNewTagDialog) {
        AlertDialog(
            onDismissRequest = {
                showNewTagDialog = false
                newTagName = ""
                newTagColor = ""
            },
            title = { Text("Create Tag") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    OutlinedTextField(
                        value = newTagName,
                        onValueChange = { newTagName = it },
                        label = { Text("Tag name") },
                        singleLine = true,
                    )
                    OutlinedTextField(
                        value = newTagColor,
                        onValueChange = { newTagColor = it },
                        label = { Text("Hex color (optional, e.g. #2563EB)") },
                        singleLine = true,
                    )
                }
            },
            confirmButton = {
                Button(
                    enabled = newTagName.trim().isNotEmpty(),
                    onClick = {
                        val trimmedName = newTagName.trim()
                        val trimmedColor = newTagColor.trim().ifEmpty { null }
                        if (trimmedName.isNotEmpty()) {
                            onCreateTag(trimmedName, trimmedColor)
                        }
                        newTagName = ""
                        newTagColor = ""
                        showNewTagDialog = false
                    },
                ) {
                    Text("Create")
                }
            },
            dismissButton = {
                TextButton(
                    onClick = {
                        showNewTagDialog = false
                        newTagName = ""
                        newTagColor = ""
                    },
                ) {
                    Text("Cancel")
                }
            },
        )
    }

    confirmPermanentDeleteTagId?.let { (tagId, tagName) ->
        AlertDialog(
            onDismissRequest = { confirmPermanentDeleteTagId = null },
            title = { Text("Delete Tag Permanently?") },
            text = {
                Text("Permanently delete tag \"#$tagName\"? This action cannot be undone.")
            },
            confirmButton = {
                Button(
                    onClick = {
                        onDeleteTag(tagId, true)
                        confirmPermanentDeleteTagId = null
                    },
                ) {
                    Text("Delete Permanently")
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmPermanentDeleteTagId = null }) {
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
    onSelectSearchMode: (SearchMode) -> Unit = {},
    onSelectKindFilter: (FfiItemKind?) -> Unit,
    onSelectItem: (String) -> Unit,
    onCreateNote: () -> Unit,
    onListScrollChanged: (Int, Int) -> Unit,
    modifier: Modifier = Modifier,
    onRestoreTrashedItem: (String) -> Unit = {},
    onDeleteItemPermanently: (String) -> Unit = {},
    onDeleteFolderPermanently: (String) -> Unit = {},
    onDeleteTagPermanently: (String) -> Unit = {},
    onPurgeTrash: () -> Unit = {},
    searchFocusRequester: FocusRequester? = null,
) {
    val colors = LocalTypicaColors.current
    var confirmEmptyTrash by remember { mutableStateOf(false) }
    var confirmPermanentItemId by remember { mutableStateOf<Pair<String, String>?>(null) }
    var confirmPermanentFolderId by remember { mutableStateOf<Pair<String, String>?>(null) }
    var confirmPermanentTagId by remember { mutableStateOf<Pair<String, String>?>(null) }
    val listState = remember(
        state.selectedFolderId,
        state.selectedTagName,
        state.pinnedOnly,
        state.trashOnly,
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
                placeholder = { Text(if (state.trashOnly) "Search Trash" else "Search notes & media") },
                singleLine = true,
                modifier = if (searchFocusRequester != null) {
                    Modifier.weight(1f).focusRequester(searchFocusRequester)
                } else {
                    Modifier.weight(1f)
                },
            )
            if (!state.trashOnly) {
                IconButton(onClick = onCreateNote) {
                    Icon(Icons.Default.Add, contentDescription = "New Note", tint = colors.accent)
                }
            }
        }

        if (state.trashOnly) {
            Surface(
                color = colors.bgSecondary,
                shape = RoundedCornerShape(10.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .border(1.dp, colors.border, RoundedCornerShape(10.dp)),
            ) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 10.dp, vertical = 8.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column {
                        Text(
                            text = "Trash",
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.SemiBold,
                            color = colors.fgPrimary,
                        )
                        Text(
                            text = "${state.items.size} items · ${state.deletedFolders.size} folders · ${state.deletedTags.size} tags",
                            style = MaterialTheme.typography.labelSmall,
                            color = colors.fgMuted,
                        )
                    }
                    OutlinedButton(
                        onClick = { confirmEmptyTrash = true },
                        enabled = state.items.isNotEmpty() || state.deletedFolders.isNotEmpty() || state.deletedTags.isNotEmpty(),
                    ) {
                        Text("Empty Trash", color = colors.error)
                    }
                }
            }
        }

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            SearchMode.entries.forEach { mode ->
                FilterChip(
                    selected = state.searchMode == mode,
                    onClick = { onSelectSearchMode(mode) },
                    label = { Text(mode.label) },
                )
            }
            if (state.isSearchingRemote || state.isOpeningRemoteItem) {
                CircularProgressIndicator(
                    modifier = Modifier.size(16.dp),
                    strokeWidth = 2.dp,
                )
            }
        }

        if (state.searchQuery.isNotBlank() &&
            (state.searchFellBackToLocal || state.searchDegraded || state.searchModeUsed != null)
        ) {
            Surface(
                color = colors.bgSecondary,
                shape = RoundedCornerShape(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 8.dp, vertical = 5.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    if (state.searchFellBackToLocal) {
                        Icon(
                            imageVector = Icons.Default.CloudOff,
                            contentDescription = null,
                            tint = colors.warning,
                            modifier = Modifier.size(14.dp),
                        )
                    }
                    val statusText = when {
                        state.searchFellBackToLocal -> state.searchStatusMessage
                            ?: "Offline fallback: local FTS5 (${state.searchTotal} hits)"
                        state.searchDegraded -> "Degraded (${state.searchModeUsed ?: "fts5"}) · ${state.searchTotal} hits"
                        else -> "${state.searchMode.label} (${state.searchModeUsed ?: ""}) · ${state.searchTotal} hits"
                    }
                    Text(
                        text = statusText,
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.fgSecondary,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }

        state.lastError?.takeIf { it.isNotBlank() }?.let { error ->
            Text(
                text = error,
                style = MaterialTheme.typography.bodySmall,
                color = colors.error,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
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
                    val remoteMeta = state.remoteSearchHits[hit.itemId]
                    val rankSummary = buildString {
                        append(hit.kind.name.lowercase())
                        remoteMeta?.ftsRank?.let { append(" · fts #$it") }
                        remoteMeta?.vectorRank?.let { append(" · vec #$it") }
                        remoteMeta?.tags?.takeIf { it.isNotEmpty() }?.let { tags ->
                            append(" · ")
                            append(tags.take(3).joinToString(" ") { "#$it" })
                        }
                    }
                    ItemRowCard(
                        title = hit.title.ifBlank { "Untitled" },
                        subtitle = hit.snippet,
                        kindLabel = rankSummary,
                        isPinned = false,
                        isLocked = hit.fromVault && !state.vaultUnlocked,
                        selected = selected,
                        onClick = { onSelectItem(hit.itemId) },
                    )
                }
            } else {
                items(state.items, key = { it.id }) { item ->
                    val selected = state.selectedItemId == item.id
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        ItemRowCard(
                            title = item.title.ifBlank { "Untitled" },
                            subtitle = item.contentInline?.lineSequence()?.firstOrNull().orEmpty(),
                            kindLabel = item.kind.name.lowercase(),
                            isPinned = item.pinned,
                            isLocked = item.decryptionLocked,
                            selected = selected,
                            onClick = { onSelectItem(item.id) },
                        )
                        if (state.trashOnly && item.deletedAt != null) {
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.End,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                TextButton(onClick = { onRestoreTrashedItem(item.id) }) {
                                    Text("Restore")
                                }
                                TextButton(
                                    onClick = {
                                        confirmPermanentItemId = item.id to item.title.ifBlank { "Untitled" }
                                    },
                                ) {
                                    Text("Delete Permanently", color = colors.error)
                                }
                            }
                        }
                    }
                }
                if (state.trashOnly && state.deletedFolders.isNotEmpty()) {
                    item(key = "trash-deleted-folders-header") {
                        Text(
                            text = "Deleted Folders",
                            style = MaterialTheme.typography.labelSmall,
                            color = colors.fgMuted,
                            modifier = Modifier.padding(top = 6.dp),
                        )
                    }
                    items(state.deletedFolders, key = { "deleted-folder-${it.id}" }) { folder ->
                        Surface(
                            color = colors.bgSecondary,
                            shape = RoundedCornerShape(8.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Row(
                                modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Text(
                                    text = folder.name,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = colors.fgPrimary,
                                    modifier = Modifier.weight(1f),
                                )
                                TextButton(
                                    onClick = { confirmPermanentFolderId = folder.id to folder.name },
                                ) {
                                    Text("Purge", color = colors.error)
                                }
                            }
                        }
                    }
                }
                if (state.trashOnly && state.deletedTags.isNotEmpty()) {
                    item(key = "trash-deleted-tags-header") {
                        Text(
                            text = "Deleted Tags",
                            style = MaterialTheme.typography.labelSmall,
                            color = colors.fgMuted,
                            modifier = Modifier.padding(top = 6.dp),
                        )
                    }
                    items(state.deletedTags, key = { "deleted-tag-${it.id}" }) { tag ->
                        Surface(
                            color = colors.bgSecondary,
                            shape = RoundedCornerShape(8.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Row(
                                modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Text(
                                    text = "#${tag.name}",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = colors.fgPrimary,
                                    modifier = Modifier.weight(1f),
                                )
                                TextButton(
                                    onClick = { confirmPermanentTagId = tag.id to tag.name },
                                ) {
                                    Text("Purge", color = colors.error)
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if (confirmEmptyTrash) {
        AlertDialog(
            onDismissRequest = { confirmEmptyTrash = false },
            title = { Text("Empty Trash?") },
            text = {
                Text("Permanently delete all trashed items, folders, and tags? This action cannot be undone.")
            },
            confirmButton = {
                Button(
                    onClick = {
                        onPurgeTrash()
                        confirmEmptyTrash = false
                    },
                ) {
                    Text("Empty Trash")
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmEmptyTrash = false }) {
                    Text("Cancel")
                }
            },
        )
    }

    confirmPermanentItemId?.let { (itemId, itemTitle) ->
        AlertDialog(
            onDismissRequest = { confirmPermanentItemId = null },
            title = { Text("Delete Permanently?") },
            text = { Text("Permanently delete \"$itemTitle\"? This action cannot be undone.") },
            confirmButton = {
                Button(
                    onClick = {
                        onDeleteItemPermanently(itemId)
                        confirmPermanentItemId = null
                    },
                ) {
                    Text("Delete Permanently")
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmPermanentItemId = null }) {
                    Text("Cancel")
                }
            },
        )
    }

    confirmPermanentFolderId?.let { (folderId, folderName) ->
        AlertDialog(
            onDismissRequest = { confirmPermanentFolderId = null },
            title = { Text("Delete Folder Permanently?") },
            text = { Text("Permanently delete folder \"$folderName\"? This action cannot be undone.") },
            confirmButton = {
                Button(
                    onClick = {
                        onDeleteFolderPermanently(folderId)
                        confirmPermanentFolderId = null
                    },
                ) {
                    Text("Delete Permanently")
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmPermanentFolderId = null }) {
                    Text("Cancel")
                }
            },
        )
    }

    confirmPermanentTagId?.let { (tagId, tagName) ->
        AlertDialog(
            onDismissRequest = { confirmPermanentTagId = null },
            title = { Text("Delete Tag Permanently?") },
            text = { Text("Permanently delete tag \"#$tagName\"? This action cannot be undone.") },
            confirmButton = {
                Button(
                    onClick = {
                        onDeleteTagPermanently(tagId)
                        confirmPermanentTagId = null
                    },
                ) {
                    Text("Delete Permanently")
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmPermanentTagId = null }) {
                    Text("Cancel")
                }
            },
        )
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
    onExport: () -> Unit = {},
    onShare: () -> Unit = {},
    onDelete: () -> Unit,
    onToggleInspector: () -> Unit,
    onOpenVaultUnlock: () -> Unit = {},
    modifier: Modifier = Modifier,
    thumbnailLoader: suspend (String) -> BlobThumbnailLoadResult? = { null },
    remoteBlobFetcher: (suspend (String, Boolean) -> ByteArray)? = null,
    onMoveToFolder: (String?) -> Unit = {},
    onAddTag: (String) -> Unit = {},
    onRemoveTag: (String) -> Unit = {},
    onRestoreTrashedItem: (String) -> Unit = {},
    onDeleteItemPermanently: (String) -> Unit = {},
    onPresentationModeChange: (EditorPresentationMode) -> Unit = {},
    onOpenEditorFind: () -> Unit = {},
    onCloseEditorFind: () -> Unit = {},
    onEditorFindQueryChange: (String) -> Unit = {},
    onEditorReplaceQueryChange: (String) -> Unit = {},
    onToggleEditorFindCaseSensitive: (Boolean) -> Unit = {},
    onFindNextMatch: () -> Unit = {},
    onFindPreviousMatch: () -> Unit = {},
    onSubmitEditorFind: () -> Unit = {},
    onToggleEditorReplaceVisible: () -> Unit = {},
    onReplaceCurrentMatch: () -> Unit = {},
    onReplaceAllMatches: () -> Unit = {},
    editorFocusRequestToken: Long = 0L,
) {
    val colors = LocalTypicaColors.current
    val draft = state.editorDraft
    val detail = state.selectedItemDetail
    var folderMenuExpanded by remember { mutableStateOf(false) }
    var showAddTagDialog by remember(draft.itemId) { mutableStateOf(false) }
    var newTagInput by remember(draft.itemId) { mutableStateOf("") }
    var confirmPermanentDelete by remember(draft.itemId) { mutableStateOf(false) }

    LaunchedEffect(state.tags) {
        if (newTagInput.isBlank()) {
            newTagInput = ""
        }
    }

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

        BoxWithConstraints(modifier = Modifier.fillMaxWidth()) {
            val compactToolbar = maxWidth < 400.dp
            val canMutateActiveItem = detail?.item?.deletedAt == null
            var actionsMenuExpanded by remember(draft.itemId, compactToolbar) { mutableStateOf(false) }
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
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
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                Row(horizontalArrangement = Arrangement.spacedBy(2.dp)) {
                    IconButton(onClick = onSave, enabled = draft.isDirty && canMutateActiveItem) {
                        Icon(Icons.Default.Check, contentDescription = "Save")
                    }
                    IconButton(onClick = onTogglePin, enabled = canMutateActiveItem) {
                        Icon(
                            Icons.Default.Star,
                            contentDescription = "Pin",
                            tint = if (state.selectedItemDetail?.item?.pinned == true) colors.accent else colors.fgMuted,
                        )
                    }
                    if (compactToolbar) {
                        IconButton(onClick = onToggleInspector) {
                            Icon(Icons.Default.Info, contentDescription = "Inspector")
                        }
                        Box {
                            IconButton(onClick = { actionsMenuExpanded = true }) {
                                Icon(Icons.Default.MoreVert, contentDescription = "More actions")
                            }
                            DropdownMenu(
                                expanded = actionsMenuExpanded,
                                onDismissRequest = { actionsMenuExpanded = false },
                            ) {
                                DropdownMenuItem(
                                    text = { Text("Find") },
                                    leadingIcon = { Icon(Icons.Default.Search, contentDescription = null) },
                                    enabled = !draft.isLocked,
                                    onClick = {
                                        actionsMenuExpanded = false
                                        onOpenEditorFind()
                                    },
                                )
                                DropdownMenuItem(
                                    text = { Text("Export") },
                                    leadingIcon = { Icon(Icons.Default.Download, contentDescription = null) },
                                    enabled = canMutateActiveItem,
                                    onClick = {
                                        actionsMenuExpanded = false
                                        onExport()
                                    },
                                )
                                DropdownMenuItem(
                                    text = { Text("Share") },
                                    leadingIcon = { Icon(Icons.Default.Share, contentDescription = null) },
                                    enabled = canMutateActiveItem,
                                    onClick = {
                                        actionsMenuExpanded = false
                                        onShare()
                                    },
                                )
                                DropdownMenuItem(
                                    text = { Text("Delete", color = colors.error) },
                                    leadingIcon = {
                                        Icon(
                                            Icons.Default.Delete,
                                            contentDescription = null,
                                            tint = colors.error,
                                        )
                                    },
                                    onClick = {
                                        actionsMenuExpanded = false
                                        onDelete()
                                    },
                                )
                            }
                        }
                    } else {
                        IconButton(onClick = onOpenEditorFind, enabled = !draft.isLocked) {
                            Icon(Icons.Default.Search, contentDescription = "Find in Editor")
                        }
                        IconButton(onClick = onExport, enabled = canMutateActiveItem) {
                            Icon(Icons.Default.Download, contentDescription = "Export")
                        }
                        IconButton(onClick = onShare, enabled = canMutateActiveItem) {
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
            }
        }

        if (detail?.item?.deletedAt != null) {
            Surface(
                color = colors.warning.copy(alpha = 0.14f),
                shape = RoundedCornerShape(10.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 12.dp, vertical = 8.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = "This item is in Trash.",
                        style = MaterialTheme.typography.bodySmall,
                        fontWeight = FontWeight.Medium,
                        color = colors.fgPrimary,
                        modifier = Modifier.weight(1f),
                    )
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        OutlinedButton(onClick = { onRestoreTrashedItem(detail.item.id) }) {
                            Text("Restore")
                        }
                        Button(onClick = { confirmPermanentDelete = true }) {
                            Text("Delete Permanently")
                        }
                    }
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
            enabled = detail?.item?.deletedAt == null && !draft.isReadOnly,
            modifier = Modifier.fillMaxWidth(),
        )

        if (detail != null && detail.item.deletedAt == null) {
            val currentFolderName = detail.item.folderId?.let { fid ->
                state.folders.firstOrNull { it.id == fid }?.name
            } ?: "Root"
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .horizontalScroll(rememberScrollState()),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box {
                    AssistChip(
                        onClick = { folderMenuExpanded = true },
                        leadingIcon = {
                            Icon(
                                imageVector = Icons.Default.Folder,
                                contentDescription = null,
                                modifier = Modifier.size(16.dp),
                            )
                        },
                        label = { Text(currentFolderName, maxLines = 1) },
                    )
                    DropdownMenu(
                        expanded = folderMenuExpanded,
                        onDismissRequest = { folderMenuExpanded = false },
                    ) {
                        DropdownMenuItem(
                            text = { Text("Root (No Folder)") },
                            onClick = {
                                folderMenuExpanded = false
                                onMoveToFolder(null)
                            },
                        )
                        state.folders.forEach { folder ->
                            DropdownMenuItem(
                                text = {
                                    Text(if (folder.isVault) "[Vault] ${folder.name}" else folder.name)
                                },
                                onClick = {
                                    folderMenuExpanded = false
                                    onMoveToFolder(folder.id)
                                },
                            )
                        }
                    }
                }
                detail.tags.forEach { tag ->
                    AssistChip(
                        onClick = { onRemoveTag(tag.name) },
                        label = { Text("#${tag.name} ×", maxLines = 1) },
                    )
                }
                AssistChip(
                    onClick = {
                        newTagInput = ""
                        showAddTagDialog = true
                    },
                    leadingIcon = {
                        Icon(
                            imageVector = Icons.Default.Add,
                            contentDescription = null,
                            modifier = Modifier.size(16.dp),
                        )
                    },
                    label = { Text("Tag") },
                )
            }
        }

        if (state.isEditorFindVisible) {
            EditorFindReplaceBar(
                state = state,
                canReplace = detail?.item?.deletedAt == null && !draft.isReadOnly && !draft.isLocked,
                hasModalOpen = showAddTagDialog || confirmPermanentDelete,
                onQueryChange = onEditorFindQueryChange,
                onReplaceQueryChange = onEditorReplaceQueryChange,
                onToggleCaseSensitive = { onToggleEditorFindCaseSensitive(!state.isEditorFindCaseSensitive) },
                onFindPrevious = onFindPreviousMatch,
                onFindNext = onFindNextMatch,
                onSubmitFind = onSubmitEditorFind,
                onToggleReplaceVisible = onToggleEditorReplaceVisible,
                onReplaceCurrent = onReplaceCurrentMatch,
                onReplaceAll = onReplaceAllMatches,
                onClose = onCloseEditorFind,
                onExecuteCommand = onExecuteCommand,
            )
        }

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
            onPresentationModeChange = onPresentationModeChange,
            editorFocusRequestToken = editorFocusRequestToken,
        )
    }

    if (showAddTagDialog) {
        val currentTagNames = detail?.tags?.map { it.name.lowercase() }?.toSet().orEmpty()
        val quickTags = state.tags.filterNot { it.name.lowercase() in currentTagNames }
        AlertDialog(
            onDismissRequest = {
                showAddTagDialog = false
                newTagInput = ""
            },
            title = { Text("Add Tag") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedTextField(
                        value = newTagInput,
                        onValueChange = { newTagInput = it },
                        label = { Text("Tag name") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    if (quickTags.isNotEmpty()) {
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            quickTags.forEach { tag ->
                                AssistChip(
                                    onClick = {
                                        onAddTag(tag.name)
                                        showAddTagDialog = false
                                        newTagInput = ""
                                    },
                                    label = { Text("#${tag.name}") },
                                )
                            }
                        }
                    }
                }
            },
            confirmButton = {
                Button(
                    enabled = newTagInput.trim().isNotEmpty(),
                    onClick = {
                        val trimmed = newTagInput.trim()
                        if (trimmed.isNotEmpty()) {
                            onAddTag(trimmed)
                        }
                        newTagInput = ""
                        showAddTagDialog = false
                    },
                ) {
                    Text("Add")
                }
            },
            dismissButton = {
                TextButton(
                    onClick = {
                        showAddTagDialog = false
                        newTagInput = ""
                    },
                ) {
                    Text("Cancel")
                }
            },
        )
    }

    if (confirmPermanentDelete && detail != null) {
        AlertDialog(
            onDismissRequest = { confirmPermanentDelete = false },
            title = { Text("Delete Permanently?") },
            text = {
                Text("Permanently delete \"${detail.item.title.ifBlank { "Untitled" }}\"? This action cannot be undone.")
            },
            confirmButton = {
                Button(
                    onClick = {
                        onDeleteItemPermanently(detail.item.id)
                        confirmPermanentDelete = false
                    },
                ) {
                    Text("Delete Permanently")
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmPermanentDelete = false }) {
                    Text("Cancel")
                }
            },
        )
    }
}

internal fun handleEditorFindBarEmacsIsearchKey(
    key: Key,
    isKeyDown: Boolean,
    isCtrlPressed: Boolean,
    isAltPressed: Boolean,
    isShiftPressed: Boolean,
    isMetaPressed: Boolean,
    state: WorkspaceUiState,
    hasLocalModalOpen: Boolean = false,
    onExecuteCommand: (String) -> Unit,
): Boolean {
    if (hasLocalModalOpen || !state.isEditorFindVisible) {
        return false
    }
    if (!hasPresentedWorkspaceModal(state) &&
        isEmacsKeyboardQuitShortcut(
            key = key,
            isKeyDown = isKeyDown,
            isCtrlPressed = isCtrlPressed,
            isAltPressed = isAltPressed,
            isShiftPressed = isShiftPressed,
            isMetaPressed = isMetaPressed,
            keymapMode = state.keymapMode,
            isAppLocked = state.isAppLocked,
        )
    ) {
        onExecuteCommand("emacs.keyboard_quit")
        return true
    }
    val commandId = resolveEmacsIsearchShortcutCommand(
        key = key,
        isKeyDown = isKeyDown,
        isCtrlPressed = isCtrlPressed,
        isAltPressed = isAltPressed,
        isShiftPressed = isShiftPressed,
        isMetaPressed = isMetaPressed,
        state = state,
    ) ?: return false
    onExecuteCommand(commandId)
    return true
}

internal fun handleCommandPaletteEmacsQuitKey(
    key: Key,
    isKeyDown: Boolean,
    isCtrlPressed: Boolean,
    isAltPressed: Boolean,
    isShiftPressed: Boolean,
    isMetaPressed: Boolean,
    keymapMode: FfiKeymapMode,
    isAppLocked: Boolean,
    onExecuteCommand: (String) -> Unit,
): Boolean {
    if (!isEmacsKeyboardQuitShortcut(
            key = key,
            isKeyDown = isKeyDown,
            isCtrlPressed = isCtrlPressed,
            isAltPressed = isAltPressed,
            isShiftPressed = isShiftPressed,
            isMetaPressed = isMetaPressed,
            keymapMode = keymapMode,
            isAppLocked = isAppLocked,
        )
    ) {
        return false
    }
    onExecuteCommand("emacs.keyboard_quit")
    return true
}

internal fun handleEditorFindBarEmacsIsearchKeyEvent(
    keyEvent: KeyEvent,
    state: WorkspaceUiState,
    hasLocalModalOpen: Boolean = false,
    onExecuteCommand: (String) -> Unit,
): Boolean = handleEditorFindBarEmacsIsearchKey(
    key = keyEvent.key,
    isKeyDown = keyEvent.type == KeyEventType.KeyDown,
    isCtrlPressed = keyEvent.isCtrlPressed,
    isAltPressed = keyEvent.isAltPressed,
    isShiftPressed = keyEvent.isShiftPressed,
    isMetaPressed = keyEvent.isMetaPressed,
    state = state,
    hasLocalModalOpen = hasLocalModalOpen,
    onExecuteCommand = onExecuteCommand,
)

internal fun handleEditorFindInputSubmitKey(
    key: Key,
    isKeyDown: Boolean,
    isCtrlPressed: Boolean,
    isAltPressed: Boolean,
    isShiftPressed: Boolean,
    isMetaPressed: Boolean,
    state: WorkspaceUiState,
    hasLocalModalOpen: Boolean = false,
    onSubmitFind: () -> Unit,
): Boolean {
    if (!isKeyDown ||
        hasLocalModalOpen ||
        state.isAppLocked ||
        !state.isEditorFindVisible ||
        hasPresentedWorkspaceModal(state)
    ) {
        return false
    }
    if (isCtrlPressed || isAltPressed || isShiftPressed || isMetaPressed) {
        return false
    }
    if (key != Key.Enter && key != Key.NumPadEnter) {
        return false
    }
    onSubmitFind()
    return true
}

internal fun handleEditorFindInputSubmitKeyEvent(
    keyEvent: KeyEvent,
    state: WorkspaceUiState,
    hasLocalModalOpen: Boolean = false,
    onSubmitFind: () -> Unit,
): Boolean = handleEditorFindInputSubmitKey(
    key = keyEvent.key,
    isKeyDown = keyEvent.type == KeyEventType.KeyDown,
    isCtrlPressed = keyEvent.isCtrlPressed,
    isAltPressed = keyEvent.isAltPressed,
    isShiftPressed = keyEvent.isShiftPressed,
    isMetaPressed = keyEvent.isMetaPressed,
    state = state,
    hasLocalModalOpen = hasLocalModalOpen,
    onSubmitFind = onSubmitFind,
)

@Composable
private fun EditorFindReplaceBar(
    state: WorkspaceUiState,
    canReplace: Boolean,
    hasModalOpen: Boolean = false,
    onQueryChange: (String) -> Unit,
    onReplaceQueryChange: (String) -> Unit,
    onToggleCaseSensitive: () -> Unit,
    onFindPrevious: () -> Unit,
    onFindNext: () -> Unit,
    onSubmitFind: () -> Unit = {},
    onToggleReplaceVisible: () -> Unit,
    onReplaceCurrent: () -> Unit,
    onReplaceAll: () -> Unit,
    onClose: () -> Unit,
    onExecuteCommand: (String) -> Unit = {},
) {
    val colors = LocalTypicaColors.current
    val findFocusRequester = remember { FocusRequester() }
    LaunchedEffect(state.editorFindFocusNonce) {
        if (state.isEditorFindVisible && state.editorFindFocusNonce > 0L) {
            findFocusRequester.requestFocus()
        }
    }
    val matchSummary = when {
        state.editorFindQuery.isEmpty() -> ""
        state.editorFindMatchCount == 0 -> "0/0"
        else -> "${(state.editorFindActiveMatchIndex ?: 0) + 1}/${state.editorFindMatchCount}"
    }
    Surface(
        color = colors.bgSecondary,
        shape = RoundedCornerShape(10.dp),
        modifier = Modifier
            .fillMaxWidth()
            .border(1.dp, colors.border, RoundedCornerShape(10.dp))
            .onPreviewKeyEvent { keyEvent ->
                handleEditorFindBarEmacsIsearchKeyEvent(
                    keyEvent = keyEvent,
                    state = state,
                    hasLocalModalOpen = hasModalOpen,
                    onExecuteCommand = onExecuteCommand,
                )
            },
    ) {
        Column(
            modifier = Modifier.padding(horizontal = 10.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                OutlinedTextField(
                    value = state.editorFindQuery,
                    onValueChange = onQueryChange,
                    label = { Text("Find") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                    keyboardActions = KeyboardActions(
                        onSearch = { onSubmitFind() },
                    ),
                    modifier = Modifier
                        .weight(1f)
                        .focusRequester(findFocusRequester)
                        .onPreviewKeyEvent { keyEvent ->
                            handleEditorFindInputSubmitKeyEvent(
                                keyEvent = keyEvent,
                                state = state,
                                hasLocalModalOpen = hasModalOpen,
                                onSubmitFind = onSubmitFind,
                            )
                        },
                )
                if (matchSummary.isNotEmpty()) {
                    Text(
                        text = matchSummary,
                        style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                        color = if (state.editorFindMatchCount > 0) colors.fgSecondary else colors.error,
                    )
                }
                FilterChip(
                    selected = state.isEditorFindCaseSensitive,
                    onClick = onToggleCaseSensitive,
                    label = { Text("Aa") },
                )
                IconButton(
                    onClick = onFindPrevious,
                    enabled = state.editorFindMatchCount > 0,
                    modifier = Modifier.size(32.dp),
                ) {
                    Icon(
                        imageVector = Icons.Default.KeyboardArrowUp,
                        contentDescription = "Find Previous",
                    )
                }
                IconButton(
                    onClick = onFindNext,
                    enabled = state.editorFindMatchCount > 0,
                    modifier = Modifier.size(32.dp),
                ) {
                    Icon(
                        imageVector = Icons.Default.KeyboardArrowDown,
                        contentDescription = "Find Next",
                    )
                }
                if (canReplace) {
                    FilterChip(
                        selected = state.isEditorReplaceVisible,
                        onClick = onToggleReplaceVisible,
                        label = { Text("Replace") },
                    )
                }
                IconButton(
                    onClick = onClose,
                    modifier = Modifier.size(32.dp),
                ) {
                    Icon(
                        imageVector = Icons.Default.Close,
                        contentDescription = "Close Find",
                    )
                }
            }
            if (state.isEditorReplaceVisible && canReplace) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    OutlinedTextField(
                        value = state.editorReplaceQuery,
                        onValueChange = onReplaceQueryChange,
                        label = { Text("Replace") },
                        singleLine = true,
                        modifier = Modifier.weight(1f),
                    )
                    OutlinedButton(
                        onClick = onReplaceCurrent,
                        enabled = state.editorFindMatchCount > 0 && state.editorFindQuery.isNotEmpty(),
                    ) {
                        Text("Replace")
                    }
                    OutlinedButton(
                        onClick = onReplaceAll,
                        enabled = state.editorFindMatchCount > 0 && state.editorFindQuery.isNotEmpty(),
                    ) {
                        Text("All")
                    }
                }
            }
        }
    }
}

@Composable
fun InspectorPane(
    state: WorkspaceUiState,
    onSelectLinkedItem: (String) -> Unit,
    onRefreshAiStatus: () -> Unit = {},
    onTriggerAiReindex: () -> Unit = {},
    onToggleGlobalAi: (Boolean) -> Unit = {},
    onOpenConfigSheet: () -> Unit = {},
    onRestoreRevision: (ULong) -> Unit = {},
    onRefreshRevisions: () -> Unit = {},
    onOpenVaultUnlock: () -> Unit = {},
    modifier: Modifier = Modifier,
    onMoveToFolder: (String?) -> Unit = {},
    onAddTag: (String) -> Unit = {},
    onRemoveTag: (String) -> Unit = {},
    onClose: (() -> Unit)? = null,
) {
    val colors = LocalTypicaColors.current
    val detail = state.selectedItemDetail
    var inspectorFolderMenuExpanded by remember { mutableStateOf(false) }
    var inspectorTagInput by remember(detail?.item?.id) { mutableStateOf("") }
    Column(
        modifier = modifier
            .fillMaxHeight()
            .background(colors.bgSecondary)
            .verticalScroll(rememberScrollState())
            .padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = "Inspector",
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                color = colors.fgPrimary,
            )
            if (onClose != null) {
                IconButton(onClick = onClose) {
                    Icon(Icons.Default.Close, contentDescription = "Close Inspector")
                }
            }
        }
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
        val inspectorFolderName = detail.item.folderId?.let { fid ->
            state.folders.firstOrNull { it.id == fid }?.name
        } ?: "Root"
        Box {
            OutlinedButton(
                onClick = { inspectorFolderMenuExpanded = true },
                enabled = !state.isAppLocked && !detail.item.decryptionLocked && detail.item.deletedAt == null,
            ) {
                Text("Folder: $inspectorFolderName", maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            DropdownMenu(
                expanded = inspectorFolderMenuExpanded,
                onDismissRequest = { inspectorFolderMenuExpanded = false },
            ) {
                DropdownMenuItem(
                    text = { Text("Root (No Folder)") },
                    onClick = {
                        inspectorFolderMenuExpanded = false
                        onMoveToFolder(null)
                    },
                )
                state.folders.forEach { folder ->
                    DropdownMenuItem(
                        text = { Text(if (folder.isVault) "[Vault] ${folder.name}" else folder.name) },
                        onClick = {
                            inspectorFolderMenuExpanded = false
                            onMoveToFolder(folder.id)
                        },
                    )
                }
            }
        }

        HorizontalDivider(color = colors.border)
        Text("AI Indexing", style = MaterialTheme.typography.labelSmall, color = colors.fgMuted)
        if (detail.item.encryptionMode == FfiEncryptionMode.E2EE_V1 || state.aiExcludedByVault) {
            Surface(
                color = colors.bgPrimary,
                shape = RoundedCornerShape(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Row(
                    modifier = Modifier.padding(10.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(
                        imageVector = Icons.Default.Lock,
                        contentDescription = null,
                        tint = colors.warning,
                        modifier = Modifier.size(16.dp),
                    )
                    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(
                            text = "Excluded (Privacy Vault e2ee_v1)",
                            style = MaterialTheme.typography.bodySmall,
                            fontWeight = FontWeight.SemiBold,
                            color = colors.fgPrimary,
                        )
                        Text(
                            text = state.aiStatusMessage
                                ?: "Client-side E2EE vault items are never sent to cloud AI or Vectorize.",
                            style = MaterialTheme.typography.labelSmall,
                            color = colors.fgMuted,
                        )
                    }
                }
            }
        } else {
            if (!state.aiGlobalPolicy.enabled) {
                Surface(
                    color = colors.bgPrimary,
                    shape = RoundedCornerShape(8.dp),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Row(
                        modifier = Modifier.padding(10.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Icon(
                            imageVector = Icons.Default.PauseCircle,
                            contentDescription = null,
                            tint = colors.warning,
                            modifier = Modifier.size(16.dp),
                        )
                        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                            Text(
                                text = "AI indexing is disabled by workspace policy (ai.global_enabled = false).",
                                style = MaterialTheme.typography.bodySmall,
                                fontWeight = FontWeight.SemiBold,
                                color = colors.warning,
                            )
                            if (state.aiGlobalPolicyIsCachedFallback) {
                                Text(
                                    text = "Using cached offline workspace policy.",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = colors.fgMuted,
                                )
                            }
                        }
                    }
                }
            }
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = "Global AI Indexing",
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.fgSecondary,
                )
                Switch(
                    checked = state.aiGlobalPolicy.enabled,
                    onCheckedChange = onToggleGlobalAi,
                    enabled = !state.isAppLocked &&
                        !state.isLoadingAiGlobalPolicy &&
                        !state.isUpdatingAiGlobalPolicy,
                )
            }
            (state.aiGlobalPolicyConflict ?: state.aiGlobalPolicyError)?.let { err ->
                Text(
                    text = err,
                    style = MaterialTheme.typography.labelSmall,
                    color = colors.error,
                )
            } ?: state.aiGlobalPolicyMessage?.let { msg ->
                Text(
                    text = msg,
                    style = MaterialTheme.typography.labelSmall,
                    color = colors.fgMuted,
                )
            }
            val statusLabel = when {
                state.isAiStatusLoading -> "Checking status..."
                state.aiStatusOfflineFallback -> "Offline / Unavailable"
                state.aiIndexStatus != null -> when (state.aiIndexStatus.aiIndexStatus) {
                    FfiAiIndexStatus.INDEXED -> "Indexed"
                    FfiAiIndexStatus.PENDING -> "Pending"
                    FfiAiIndexStatus.DISABLED -> "Disabled"
                    FfiAiIndexStatus.FAILED -> "Failed"
                }
                else -> "Not loaded"
            }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Icon(
                    imageVector = if (state.aiStatusOfflineFallback) Icons.Default.CloudOff else Icons.Default.AutoAwesome,
                    contentDescription = null,
                    tint = if (state.aiStatusOfflineFallback) colors.warning else colors.accent,
                    modifier = Modifier.size(16.dp),
                )
                Text(
                    text = "Status: $statusLabel",
                    style = MaterialTheme.typography.bodySmall,
                    fontWeight = FontWeight.Medium,
                    color = colors.fgPrimary,
                )
            }
            state.aiIndexStatus?.let { status ->
                Text(
                    text = if (status.aiEnabled) "Policy: AI enabled" else "Policy: AI disabled",
                    style = MaterialTheme.typography.labelSmall,
                    color = colors.fgSecondary,
                )
                status.policyReason?.takeIf { it.isNotBlank() }?.let { reason ->
                    Text(
                        text = reason,
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.fgMuted,
                    )
                }
            }
            state.aiStatusMessage?.takeIf { it.isNotBlank() }?.let { msg ->
                Text(
                    text = msg,
                    style = MaterialTheme.typography.labelSmall,
                    color = if (state.aiStatusOfflineFallback) colors.warning else colors.fgMuted,
                )
            }
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                OutlinedButton(
                    onClick = onRefreshAiStatus,
                    enabled = !state.isAiStatusLoading && !state.isAiReindexing,
                    modifier = Modifier.weight(1f),
                ) {
                    Icon(
                        imageVector = Icons.Default.Refresh,
                        contentDescription = null,
                        modifier = Modifier.size(14.dp),
                    )
                    Text(" Status")
                }
                Button(
                    onClick = onTriggerAiReindex,
                    enabled = state.syncConfigured &&
                        state.aiGlobalPolicy.enabled &&
                        !state.isAiReindexing &&
                        !state.isAiStatusLoading &&
                        !detail.item.decryptionLocked,
                    modifier = Modifier.weight(1f),
                ) {
                    Text(if (state.isAiReindexing) "Queuing..." else "Reindex")
                }
            }
            TextButton(onClick = onOpenConfigSheet) {
                Text("Workspace Config & AI")
            }
        }

        HorizontalDivider(color = colors.border)
        Text("Tags", style = MaterialTheme.typography.labelSmall, color = colors.fgMuted)
        if (detail.tags.isEmpty()) {
            Text("No tags", style = MaterialTheme.typography.bodySmall, color = colors.fgMuted)
        } else {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .horizontalScroll(rememberScrollState()),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                detail.tags.forEach { tag ->
                    AssistChip(
                        onClick = {
                            if (!state.isAppLocked && !detail.item.decryptionLocked && detail.item.deletedAt == null) {
                                onRemoveTag(tag.name)
                            }
                        },
                        label = { Text("#${tag.name} ×", maxLines = 1) },
                    )
                }
            }
        }
        if (!detail.item.decryptionLocked && detail.item.deletedAt == null) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                OutlinedTextField(
                    value = inspectorTagInput,
                    onValueChange = { inspectorTagInput = it },
                    label = { Text("Add tag") },
                    singleLine = true,
                    modifier = Modifier.weight(1f),
                )
                Button(
                    enabled = inspectorTagInput.trim().isNotEmpty(),
                    onClick = {
                        val trimmed = inspectorTagInput.trim()
                        if (trimmed.isNotEmpty()) {
                            onAddTag(trimmed)
                            inspectorTagInput = ""
                        }
                    },
                ) {
                    Text("Add")
                }
            }
            val currentNames = detail.tags.map { it.name.lowercase() }.toSet()
            val availableTags = state.tags.filterNot { it.name.lowercase() in currentNames }
            if (availableTags.isNotEmpty()) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    availableTags.forEach { tag ->
                        AssistChip(
                            onClick = { onAddTag(tag.name) },
                            label = { Text("+ #${tag.name}", maxLines = 1) },
                        )
                    }
                }
            }
        }

        HorizontalDivider(color = colors.border)
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text("Revisions", style = MaterialTheme.typography.labelSmall, color = colors.fgMuted)
            IconButton(
                onClick = onRefreshRevisions,
                enabled = !state.isLoadingRevisions && !state.isRestoringRevision,
                modifier = Modifier.size(24.dp),
            ) {
                Icon(
                    imageVector = Icons.Default.Refresh,
                    contentDescription = "Refresh Revisions",
                    tint = colors.fgMuted,
                    modifier = Modifier.size(14.dp),
                )
            }
        }
        val inVaultFolder = detail.item.folderId != null &&
            state.folders.any { it.id == detail.item.folderId && it.isVault }
        val vaultLockedForItem = detail.item.decryptionLocked ||
            ((detail.item.encryptionMode == FfiEncryptionMode.E2EE_V1 || inVaultFolder) && !state.vaultUnlocked)
        if (vaultLockedForItem) {
            Surface(
                color = colors.bgPrimary,
                shape = RoundedCornerShape(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(
                    modifier = Modifier.padding(10.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Icon(
                            imageVector = Icons.Default.Lock,
                            contentDescription = null,
                            tint = colors.warning,
                            modifier = Modifier.size(16.dp),
                        )
                        Text(
                            text = "Privacy Vault Locked",
                            style = MaterialTheme.typography.bodySmall,
                            fontWeight = FontWeight.SemiBold,
                            color = colors.fgPrimary,
                        )
                    }
                    Text(
                        text = "Unlock Privacy Vault to restore encrypted item revisions.",
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.fgMuted,
                    )
                    OutlinedButton(onClick = onOpenVaultUnlock) {
                        Icon(
                            imageVector = Icons.Default.LockOpen,
                            contentDescription = null,
                            modifier = Modifier.size(14.dp),
                        )
                        Text(" Unlock Vault")
                    }
                }
            }
        }
        state.revisionError?.takeIf { it.isNotBlank() }?.let { err ->
            Text(
                text = err,
                style = MaterialTheme.typography.labelSmall,
                color = colors.error,
            )
        }
        when {
            state.isLoadingRevisions -> {
                Text(
                    text = "Loading revisions...",
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.fgMuted,
                )
            }
            state.selectedRevisions.isEmpty() -> {
                Text(
                    text = "No saved revisions yet.",
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.fgMuted,
                )
            }
            else -> {
                state.selectedRevisions.forEach { rev ->
                    val isCurrentRevision = rev.revision == detail.item.revision
                    Surface(
                        color = colors.bgPrimary,
                        shape = RoundedCornerShape(8.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Column(
                            modifier = Modifier.padding(10.dp),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            Text(
                                text = rev.title.ifBlank { "Untitled" },
                                style = MaterialTheme.typography.bodySmall,
                                fontWeight = FontWeight.Medium,
                                color = colors.fgPrimary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = "r${rev.revision} · ${rev.actor} · ${formatRevisionTimestamp(rev.createdAt)}",
                                style = MaterialTheme.typography.labelSmall,
                                color = colors.fgMuted,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                            if (isCurrentRevision) {
                                Text(
                                    text = "Current",
                                    style = MaterialTheme.typography.labelSmall,
                                    fontWeight = FontWeight.SemiBold,
                                    color = colors.accent,
                                )
                            } else {
                                OutlinedButton(
                                    onClick = { onRestoreRevision(rev.revision) },
                                    enabled = !vaultLockedForItem && !state.isRestoringRevision,
                                ) {
                                    Text(if (state.isRestoringRevision) "Restoring..." else "Restore")
                                }
                            }
                        }
                    }
                }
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
    keymapMode: FfiKeymapMode = FfiKeymapMode.DEFAULT,
) {
    val colors = LocalTypicaColors.current
    AlertDialog(
        onDismissRequest = onDismiss,
        modifier = Modifier.onPreviewKeyEvent { keyEvent ->
            handleCommandPaletteEmacsQuitKey(
                key = keyEvent.key,
                isKeyDown = keyEvent.type == KeyEventType.KeyDown,
                isCtrlPressed = keyEvent.isCtrlPressed,
                isAltPressed = keyEvent.isAltPressed,
                isShiftPressed = keyEvent.isShiftPressed,
                isMetaPressed = keyEvent.isMetaPressed,
                keymapMode = keymapMode,
                isAppLocked = false,
                onExecuteCommand = onExecuteCommand,
            )
        },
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

private fun formatRevisionTimestamp(epochMs: Long): String {
    if (epochMs <= 0L) {
        return "Unknown time"
    }
    return SimpleDateFormat("yyyy-MM-dd HH:mm", Locale.getDefault()).format(Date(epochMs))
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ExportItemDialog(
    item: FfiItem,
    state: WorkspaceUiState,
    onSelectFormat: (ExportFormat) -> Unit,
    onRetry: () -> Unit,
    onOpenVaultUnlock: () -> Unit,
    onLaunchSaveDocument: (ExportedItem) -> Unit,
    onDismiss: () -> Unit,
) {
    val colors = LocalTypicaColors.current
    val isVaultItem = item.encryptionMode == FfiEncryptionMode.E2EE_V1
    val prepared = state.preparedExport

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
                                text = "Export Item",
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Text(
                                text = item.title.ifBlank { "Untitled" },
                                style = MaterialTheme.typography.labelSmall,
                                color = colors.fgMuted,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    },
                    navigationIcon = {
                        IconButton(onClick = onDismiss) {
                            Icon(Icons.Default.Close, contentDescription = "Close Export Dialog")
                        }
                    },
                    actions = {
                        Button(
                            onClick = {
                                if (prepared != null) {
                                    onLaunchSaveDocument(prepared)
                                }
                            },
                            enabled = !state.isAppLocked &&
                                !state.isPreparingExport &&
                                !state.isWritingExport &&
                                !state.exportVaultLockedError &&
                                prepared != null,
                        ) {
                            Icon(
                                Icons.Default.Download,
                                contentDescription = null,
                                modifier = Modifier.size(16.dp),
                            )
                            Spacer(modifier = Modifier.width(6.dp))
                            Text(if (state.isWritingExport) "Saving..." else "Export...")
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
                Surface(
                    color = colors.bgSecondary,
                    shape = RoundedCornerShape(12.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .border(1.dp, colors.border, RoundedCornerShape(12.dp)),
                ) {
                    Row(
                        modifier = Modifier.padding(12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Icon(Icons.Default.Download, contentDescription = null, tint = colors.accent)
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

                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(
                        text = "Format",
                        style = MaterialTheme.typography.labelMedium,
                        color = colors.fgSecondary,
                    )
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        ExportFormat.entries.forEach { format ->
                            FilterChip(
                                selected = state.exportFormat == format,
                                enabled = !state.isWritingExport,
                                onClick = { onSelectFormat(format) },
                                label = { Text(format.displayTitle) },
                            )
                        }
                    }
                }

                if (state.isPreparingExport || state.isWritingExport) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        CircularProgressIndicator(
                            modifier = Modifier.size(16.dp),
                            strokeWidth = 2.dp,
                        )
                        Text(
                            text = if (state.isWritingExport) "Writing exported file..." else "Preparing export...",
                            style = MaterialTheme.typography.bodySmall,
                            color = colors.fgMuted,
                        )
                    }
                }

                state.exportError?.let { error ->
                    Surface(
                        color = colors.error.copy(alpha = 0.12f),
                        shape = RoundedCornerShape(10.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Column(
                            modifier = Modifier.padding(12.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Icon(
                                    imageVector = if (state.exportVaultLockedError) Icons.Default.Lock else Icons.Default.Warning,
                                    contentDescription = null,
                                    tint = colors.error,
                                )
                                Text(
                                    text = error,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = colors.error,
                                    modifier = Modifier.weight(1f),
                                )
                            }
                            if (state.exportVaultLockedError) {
                                OutlinedButton(onClick = onOpenVaultUnlock) {
                                    Icon(
                                        Icons.Default.LockOpen,
                                        contentDescription = null,
                                        modifier = Modifier.size(16.dp),
                                    )
                                    Spacer(modifier = Modifier.width(6.dp))
                                    Text("Unlock Privacy Vault...")
                                }
                            } else {
                                TextButton(onClick = onRetry) {
                                    Icon(
                                        Icons.Default.Refresh,
                                        contentDescription = null,
                                        modifier = Modifier.size(16.dp),
                                    )
                                    Spacer(modifier = Modifier.width(4.dp))
                                    Text("Retry")
                                }
                            }
                        }
                    }
                }

                state.exportStatusMessage?.let { status ->
                    Surface(
                        color = colors.success.copy(alpha = 0.12f),
                        shape = RoundedCornerShape(10.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            text = status,
                            style = MaterialTheme.typography.bodySmall,
                            color = colors.success,
                            modifier = Modifier.padding(12.dp),
                        )
                    }
                }

                if (prepared != null) {
                    Surface(
                        color = colors.bgSecondary,
                        shape = RoundedCornerShape(12.dp),
                        modifier = Modifier
                            .fillMaxWidth()
                            .border(1.dp, colors.border, RoundedCornerShape(12.dp)),
                    ) {
                        Column(
                            modifier = Modifier.padding(12.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Text(
                                text = "Export Details",
                                style = MaterialTheme.typography.labelLarge,
                                fontWeight = FontWeight.SemiBold,
                                color = colors.fgPrimary,
                            )
                            ExportMetadataRow("Filename", prepared.filename, colors.fgMuted, colors.fgPrimary)
                            ExportMetadataRow("MIME Type", prepared.mimeType, colors.fgMuted, colors.fgPrimary)
                            ExportMetadataRow(
                                "Size",
                                formatExportByteCount(prepared.bytes.size),
                                colors.fgMuted,
                                colors.fgPrimary,
                            )
                            val preview = prepared.textPreview
                            if (preview != null) {
                                HorizontalDivider(color = colors.border)
                                Box(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .height(220.dp)
                                        .background(colors.bgPrimary, RoundedCornerShape(8.dp))
                                        .border(1.dp, colors.border, RoundedCornerShape(8.dp))
                                        .verticalScroll(rememberScrollState())
                                        .padding(10.dp),
                                ) {
                                    SelectionContainer {
                                        Text(
                                            text = preview,
                                            style = MaterialTheme.typography.bodySmall.copy(
                                                fontFamily = FontFamily.Monospace,
                                            ),
                                            color = colors.fgPrimary,
                                        )
                                    }
                                }
                            } else {
                                HorizontalDivider(color = colors.border)
                                Text(
                                    text = "Binary payload (${formatExportByteCount(prepared.bytes.size)}) ready to save.",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = colors.fgSecondary,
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
private fun ExportMetadataRow(
    label: String,
    value: String,
    labelColor: androidx.compose.ui.graphics.Color,
    valueColor: androidx.compose.ui.graphics.Color,
) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelMedium,
            color = labelColor,
        )
        Spacer(modifier = Modifier.width(12.dp))
        Text(
            text = value,
            style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
            color = valueColor,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

private fun formatExportByteCount(byteCount: Int): String {
    if (byteCount < 1024) {
        return "$byteCount B"
    }
    val kb = byteCount / 1024.0
    if (kb < 1024.0) {
        return String.format(Locale.US, "%.1f KB", kb)
    }
    val mb = kb / 1024.0
    return String.format(Locale.US, "%.2f MB", mb)
}

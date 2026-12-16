package io.damao.typica.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Menu
import androidx.compose.material.icons.filled.Search
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.movableContentOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isCtrlPressed
import androidx.compose.ui.input.key.isMetaPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.damao.typica.state.AdaptiveLayoutMode
import io.damao.typica.state.CompactRoute
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.ui.theme.TypicaAppTheme

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TypicaWorkspaceScreen(
    workspaceState: TypicaWorkspaceState,
) {
    val state by workspaceState.uiState.collectAsStateWithLifecycle()

    TypicaAppTheme(resolvedTheme = state.activeTheme) {
        val colors = LocalTypicaColors.current
        val editorContent = remember(workspaceState) {
            movableContentOf { currentState: io.damao.typica.state.WorkspaceUiState, modifier: Modifier ->
                EditorPane(
                    state = currentState,
                    cachedBlobLoader = workspaceState::getCachedBlob,
                    onKeymapModeChange = workspaceState::setKeymapMode,
                    onTitleChange = workspaceState::updateEditorTitle,
                    onContentChange = workspaceState::updateEditorContent,
                    onSelectionChange = workspaceState::updateEditorSelection,
                    onScrollChanged = workspaceState::updateEditorScroll,
                    onFocusChanged = workspaceState::updateEditorFocus,
                    onExecuteCommand = workspaceState::dispatchCommand,
                    onUpdateTags = workspaceState::updateSelectedItemTags,
                    onSelectLinkedItem = workspaceState::selectItem,
                    onSave = { workspaceState.saveCurrentDraft() },
                    onTogglePin = workspaceState::togglePinSelectedItem,
                    onDelete = workspaceState::deleteSelectedItem,
                    onToggleInspector = workspaceState::toggleInspector,
                    modifier = modifier,
                )
            }
        }

        Scaffold(
            modifier = Modifier
                .fillMaxSize()
                .background(colors.bgPrimary)
                .onPreviewKeyEvent { keyEvent ->
                    if (keyEvent.type == KeyEventType.KeyDown &&
                        (keyEvent.isCtrlPressed || keyEvent.isMetaPressed) &&
                        keyEvent.key == Key.K
                    ) {
                        workspaceState.openCommandPalette()
                        true
                    } else {
                        false
                    }
                },
            topBar = {
                TopAppBar(
                    title = {
                        val titleText = when {
                            state.layoutMode == AdaptiveLayoutMode.COMPACT &&
                                state.compactRoute == CompactRoute.EDITOR ->
                                state.editorDraft.title.ifBlank { "Typica" }
                            state.selectedFolderId != null ->
                                state.folders.firstOrNull { it.id == state.selectedFolderId }?.name ?: "Typica"
                            state.selectedTagName != null -> "#${state.selectedTagName}"
                            state.pinnedOnly -> "Pinned"
                            else -> "Typica"
                        }
                        Text(titleText)
                    },
                    navigationIcon = {
                        if (state.layoutMode == AdaptiveLayoutMode.COMPACT) {
                            when (state.compactRoute) {
                                CompactRoute.FOLDERS -> {}
                                CompactRoute.ITEM_LIST -> {
                                    IconButton(onClick = { workspaceState.navigateCompact(CompactRoute.FOLDERS) }) {
                                        Icon(Icons.Default.Menu, contentDescription = "Folders")
                                    }
                                }
                                CompactRoute.EDITOR -> {
                                    IconButton(onClick = { workspaceState.navigateCompact(CompactRoute.ITEM_LIST) }) {
                                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                                    }
                                }
                            }
                        } else {
                            IconButton(onClick = workspaceState::toggleSidebar) {
                                Icon(Icons.Default.Menu, contentDescription = "Toggle Sidebar")
                            }
                        }
                    },
                    actions = {
                        IconButton(onClick = workspaceState::openCommandPalette) {
                            Icon(Icons.Default.Search, contentDescription = "Command Palette")
                        }
                    },
                )
            },
            floatingActionButton = {
                if (state.layoutMode == AdaptiveLayoutMode.COMPACT &&
                    state.compactRoute != CompactRoute.EDITOR
                ) {
                    FloatingActionButton(onClick = { workspaceState.createNote() }) {
                        Icon(Icons.Default.Add, contentDescription = "Quick Capture")
                    }
                }
            },
        ) { paddingValues ->
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(paddingValues),
            ) {
                when (state.layoutMode) {
                    AdaptiveLayoutMode.COMPACT -> {
                        when (state.compactRoute) {
                            CompactRoute.FOLDERS -> SidebarPane(
                                state = state,
                                onSelectAll = { workspaceState.selectFolder(null) },
                                onSelectPinned = workspaceState::selectPinnedOnly,
                                onSelectFolder = { workspaceState.selectFolder(it) },
                                onSelectTag = { workspaceState.selectTag(it) },
                                onCreateFolder = { workspaceState.createFolder(it) },
                                onSelectTheme = workspaceState::selectTheme,
                                modifier = Modifier.fillMaxSize(),
                            )
                            CompactRoute.ITEM_LIST -> ItemListPane(
                                state = state,
                                onSearchQueryChange = workspaceState::updateSearchQuery,
                                onSelectKindFilter = workspaceState::selectKindFilter,
                                onSelectItem = workspaceState::selectItem,
                                onCreateNote = { workspaceState.createNote() },
                                onListScrollChanged = workspaceState::updateListScroll,
                                modifier = Modifier.fillMaxSize(),
                            )
                            CompactRoute.EDITOR -> editorContent(state, Modifier.fillMaxSize())
                        }
                    }

                    AdaptiveLayoutMode.MEDIUM -> {
                        val leftWeight = state.windowGeometry.posture.paneSplitRatio.coerceIn(0.3f, 0.7f)
                        val rightWeight = (1f - leftWeight).coerceAtLeast(0.3f)
                        val hingeGap = if (state.windowGeometry.posture.isSeparating) {
                            state.windowGeometry.posture.hingeBoundsDp.dp
                        } else {
                            0.dp
                        }
                        Row(modifier = Modifier.fillMaxSize()) {
                            if (state.isSidebarVisible) {
                                SidebarPane(
                                    state = state,
                                    onSelectAll = { workspaceState.selectFolder(null) },
                                    onSelectPinned = workspaceState::selectPinnedOnly,
                                    onSelectFolder = { workspaceState.selectFolder(it) },
                                    onSelectTag = { workspaceState.selectTag(it) },
                                    onCreateFolder = { workspaceState.createFolder(it) },
                                    onSelectTheme = workspaceState::selectTheme,
                                    modifier = Modifier.weight(0.35f),
                                )
                                VerticalDivider(color = colors.border)
                            }
                            ItemListPane(
                                state = state,
                                onSearchQueryChange = workspaceState::updateSearchQuery,
                                onSelectKindFilter = workspaceState::selectKindFilter,
                                onSelectItem = workspaceState::selectItem,
                                onCreateNote = { workspaceState.createNote() },
                                onListScrollChanged = workspaceState::updateListScroll,
                                modifier = Modifier.weight(leftWeight),
                            )
                            if (hingeGap > 0.dp) {
                                Spacer(modifier = Modifier.width(hingeGap))
                            } else {
                                VerticalDivider(color = colors.border)
                            }
                            editorContent(state, Modifier.weight(rightWeight))
                        }
                    }

                    AdaptiveLayoutMode.EXPANDED -> {
                        Row(modifier = Modifier.fillMaxSize()) {
                            if (state.isSidebarVisible) {
                                SidebarPane(
                                    state = state,
                                    onSelectAll = { workspaceState.selectFolder(null) },
                                    onSelectPinned = workspaceState::selectPinnedOnly,
                                    onSelectFolder = { workspaceState.selectFolder(it) },
                                    onSelectTag = { workspaceState.selectTag(it) },
                                    onCreateFolder = { workspaceState.createFolder(it) },
                                    onSelectTheme = workspaceState::selectTheme,
                                    modifier = Modifier.width(240.dp),
                                )
                                VerticalDivider(color = colors.border)
                            }
                            ItemListPane(
                                state = state,
                                onSearchQueryChange = workspaceState::updateSearchQuery,
                                onSelectKindFilter = workspaceState::selectKindFilter,
                                onSelectItem = workspaceState::selectItem,
                                onCreateNote = { workspaceState.createNote() },
                                onListScrollChanged = workspaceState::updateListScroll,
                                modifier = Modifier.width(300.dp),
                            )
                            VerticalDivider(color = colors.border)
                            editorContent(state, Modifier.weight(1f))
                            if (state.isInspectorVisible) {
                                VerticalDivider(color = colors.border)
                                InspectorPane(
                                    state = state,
                                    onSelectLinkedItem = workspaceState::selectItem,
                                    modifier = Modifier.width(260.dp),
                                )
                            }
                        }
                    }
                }
            }
        }

        if (state.isCommandPaletteVisible) {
            CommandPaletteDialog(
                query = state.commandPaletteQuery,
                commands = workspaceState.filteredCommands(),
                onQueryChange = workspaceState::updateCommandPaletteQuery,
                onExecuteCommand = workspaceState::dispatchCommand,
                onDismiss = workspaceState::closeCommandPalette,
            )
        }
    }
}

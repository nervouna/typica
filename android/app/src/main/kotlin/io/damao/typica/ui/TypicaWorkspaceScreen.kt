package io.damao.typica.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContract
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Hub
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.Menu
import androidx.compose.material.icons.filled.Palette
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Security
import androidx.compose.material.icons.filled.Sync
import androidx.compose.material.icons.filled.Tune
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.VerticalDivider
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.movableContentOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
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
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.fragment.app.FragmentActivity
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.damao.typica.auth.AndroidBiometricAuthenticator
import io.damao.typica.auth.AndroidCredentialManagerPasskeyAuthorizer
import io.damao.typica.auth.AndroidKeystoreSecretStore
import io.damao.typica.auth.AndroidKeystoreVaultProtector
import io.damao.typica.auth.SharedPreferencesAuthMetadataStore
import io.damao.typica.auth.TypicaAuthStore
import io.damao.typica.data.ExportFormat
import io.damao.typica.share.PublicShareController
import io.damao.typica.share.ShareClipboardWriter
import io.damao.typica.share.ShareFlowException
import io.damao.typica.state.AdaptiveLayoutMode
import io.damao.typica.state.AuthSectionTab
import io.damao.typica.state.CompactRoute
import io.damao.typica.state.PendingExportRequest
import io.damao.typica.state.PendingRemoteKeymapOverrides
import io.damao.typica.state.SplitPaneOrientation
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.state.WorkspacePaneFocus
import io.damao.typica.state.WorkspaceUiState
import io.damao.typica.ui.auth.DeviceLockGateScreen
import io.damao.typica.ui.auth.TypicaAuthDialog
import io.damao.typica.ui.settings.ThemeStudioDialog
import io.damao.typica.ui.settings.WorkspaceConfigDialog
import io.damao.typica.ui.share.PublicShareDialog
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.ui.theme.TypicaAppTheme
import io.damao.typica.ui.theme.TypicaColors
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.typica_ffi.FfiEncryptionMode
import uniffi.typica_ffi.FfiItemKind
import uniffi.typica_ffi.FfiKeymapMode

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TypicaWorkspaceScreen(
    workspaceState: TypicaWorkspaceState,
    authStore: TypicaAuthStore? = null,
) {
    val state by workspaceState.uiState.collectAsStateWithLifecycle()
    val context = LocalContext.current
    val resolvedAuthStore = authStore ?: remember(workspaceState, context) {
        val biometricAuth = AndroidBiometricAuthenticator(
            context = context,
            activityProvider = { context as? FragmentActivity },
        )
        TypicaAuthStore(
            workspaceState = workspaceState,
            secretStore = AndroidKeystoreSecretStore(context),
            metadataStore = SharedPreferencesAuthMetadataStore(context),
            biometrics = biometricAuth,
            vaultProtector = AndroidKeystoreVaultProtector(context, biometricAuth),
            passkeyAuthorizer = AndroidCredentialManagerPasskeyAuthorizer(
                activityProvider = { context as? android.app.Activity },
            ),
        )
    }
    val scope = rememberCoroutineScope()
    var pendingSafExportItemId by rememberSaveable { mutableStateOf<String?>(null) }
    var pendingSafExportFormatName by rememberSaveable { mutableStateOf<String?>(null) }
    var pendingSafExportUri by rememberSaveable { mutableStateOf<String?>(null) }
    var pendingSafExportLabel by rememberSaveable { mutableStateOf<String?>(null) }
    var activeSafExportWrite by remember { mutableStateOf<Pair<PendingExportRequest, Any>?>(null) }
    val exportDocumentLauncher = rememberLauncherForActivityResult(
        contract = remember { ExportCreateDocumentContract() },
    ) { uri ->
        if (uri == null) {
            pendingSafExportItemId = null
            pendingSafExportFormatName = null
            pendingSafExportUri = null
            pendingSafExportLabel = null
            activeSafExportWrite = null
            workspaceState.clearPendingExportRequest()
            return@rememberLauncherForActivityResult
        }
        val uriString = uri.toString()
        val label = resolveSafDisplayName(context, uri)
        val currentUiState = workspaceState.uiState.value
        val retained = workspaceState.currentPendingExportRequest()
        val resolvedItemId = pendingSafExportItemId
            ?: retained?.itemId
            ?: currentUiState.selectedItemDetail?.item?.id
            ?: currentUiState.selectedItemId
        val resolvedFormat = pendingSafExportFormatName?.let(::parseExportFormatOrNull)
            ?: retained?.format
            ?: currentUiState.exportFormat
        if (resolvedItemId == null) {
            pendingSafExportItemId = null
            pendingSafExportFormatName = null
            pendingSafExportUri = null
            pendingSafExportLabel = null
            workspaceState.clearPendingExportRequest()
            return@rememberLauncherForActivityResult
        }
        pendingSafExportItemId = resolvedItemId
        pendingSafExportFormatName = resolvedFormat.name
        pendingSafExportUri = uriString
        pendingSafExportLabel = label
        workspaceState.setPendingExportRequest(
            PendingExportRequest(
                itemId = resolvedItemId,
                format = resolvedFormat,
                destinationUri = uriString,
                destinationLabel = label,
            ),
        )
    }
    val shareController = remember(workspaceState, context) {
        PublicShareController(
            clipboardWriter = ShareClipboardWriter { url ->
                val clipboard = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                clipboard?.setPrimaryClip(ClipData.newPlainText("Typica Share Link", url))
            },
            preShareSync = { item ->
                val current = workspaceState.uiState.value
                if (current.isAppLocked) {
                    throw ShareFlowException.SyncFailed("Workspace is locked.")
                }
                if (current.editorDraft.isDirty && current.editorDraft.itemId == item.id) {
                    if (!workspaceState.saveCurrentDraft()) {
                        throw ShareFlowException.SyncFailed(
                            workspaceState.uiState.value.lastError ?: "Failed to save draft."
                        )
                    }
                }
                val latestState = workspaceState.uiState.value
                val latestItem = latestState.selectedItemDetail?.item
                if (latestItem?.id == item.id && latestItem.encryptionMode == FfiEncryptionMode.E2EE_V1) {
                    throw ShareFlowException.VaultItemNotShareable()
                }
                if (latestState.syncConfigured && latestState.outboxPending > 0uL) {
                    if (latestState.isSyncing) {
                        throw ShareFlowException.SyncFailed("A sync is already in progress. Please try again.")
                    }
                    val report = withContext(Dispatchers.IO) {
                        workspaceState.triggerSyncBlocking()
                    }
                    val afterSync = workspaceState.uiState.value
                    val syncErr = afterSync.syncError
                    if (report == null) {
                        throw ShareFlowException.SyncFailed(syncErr ?: "Sync failed.")
                    }
                    if (report.pushedRejected > 0uL) {
                        throw ShareFlowException.SyncFailed("Local changes were rejected during sync.")
                    }
                    if (afterSync.outboxPending > 0uL) {
                        throw ShareFlowException.SyncFailed("Local changes are still pending sync.")
                    }
                }
            },
        )
    }

    LaunchedEffect(state.selectedItemId) {
        shareController.resetForItemChange()
    }

    LaunchedEffect(state.isShareSheetVisible) {
        if (!state.isShareSheetVisible) {
            shareController.resetForItemChange()
        }
    }

    LaunchedEffect(workspaceState, state.syncConfigured, state.isAppLocked) {
        if (state.syncConfigured && !state.isAppLocked) {
            workspaceState.startBackgroundWatchLoop()
        } else {
            workspaceState.stopBackgroundWatchLoop()
        }
    }

    val localSafExportRequest = pendingSafExportItemId?.let { itemId ->
        PendingExportRequest(
            itemId = itemId,
            format = pendingSafExportFormatName?.let(::parseExportFormatOrNull) ?: ExportFormat.MARKDOWN,
            destinationUri = pendingSafExportUri,
            destinationLabel = pendingSafExportLabel,
        )
    }

    LaunchedEffect(
        workspaceState,
        state.isAppLocked,
        localSafExportRequest,
        state.pendingExportRequest,
    ) {
        if (state.isAppLocked) {
            activeSafExportWrite = null
            if (localSafExportRequest != null &&
                workspaceState.currentPendingExportRequest() != localSafExportRequest
            ) {
                workspaceState.setPendingExportRequest(localSafExportRequest)
            }
            return@LaunchedEffect
        }
        val effectiveRequest = localSafExportRequest
            ?: state.pendingExportRequest?.takeIf { it.destinationUri != null }
            ?: return@LaunchedEffect
        val destinationUriString = effectiveRequest.destinationUri
        if (destinationUriString == null) {
            if (localSafExportRequest != null && state.pendingExportRequest != localSafExportRequest) {
                workspaceState.setPendingExportRequest(localSafExportRequest)
            }
            return@LaunchedEffect
        }
        if (activeSafExportWrite?.first == effectiveRequest) {
            return@LaunchedEffect
        }
        val shouldResumeExisting = workspaceState.currentPendingExportRequest() == effectiveRequest
        if (!shouldResumeExisting && workspaceState.consumeCompletedExportRequestIfMatches(effectiveRequest)) {
            if (pendingSafExportItemId == effectiveRequest.itemId &&
                (pendingSafExportFormatName == null || pendingSafExportFormatName == effectiveRequest.format.name) &&
                pendingSafExportUri == effectiveRequest.destinationUri &&
                pendingSafExportLabel == effectiveRequest.destinationLabel
            ) {
                pendingSafExportItemId = null
                pendingSafExportFormatName = null
                pendingSafExportUri = null
                pendingSafExportLabel = null
            }
            return@LaunchedEffect
        }
        val writeToken = Any()
        activeSafExportWrite = effectiveRequest to writeToken
        val destinationUri = Uri.parse(destinationUriString)
        scope.launch {
            try {
                val wrote = if (shouldResumeExisting) {
                    workspaceState.resumePendingExport(
                        writeBytes = { bytes ->
                            writeSafExportBytes(context.applicationContext, destinationUri, bytes)
                        },
                    )
                } else {
                    workspaceState.writePendingExport(
                        request = effectiveRequest,
                        writeBytes = { bytes ->
                            writeSafExportBytes(context.applicationContext, destinationUri, bytes)
                        },
                    )
                }
                val stillLockedOrRetained = workspaceState.uiState.value.isAppLocked ||
                    workspaceState.currentPendingExportRequest() == effectiveRequest
                if ((wrote || !stillLockedOrRetained) && activeSafExportWrite?.second === writeToken) {
                    if (pendingSafExportItemId == effectiveRequest.itemId &&
                        (pendingSafExportFormatName == null || pendingSafExportFormatName == effectiveRequest.format.name) &&
                        pendingSafExportUri == effectiveRequest.destinationUri &&
                        pendingSafExportLabel == effectiveRequest.destinationLabel
                    ) {
                        pendingSafExportItemId = null
                        pendingSafExportFormatName = null
                        pendingSafExportUri = null
                        pendingSafExportLabel = null
                    }
                }
            } finally {
                if (activeSafExportWrite?.second === writeToken) {
                    activeSafExportWrite = null
                }
            }
        }
    }

    DisposableEffect(workspaceState) {
        onDispose {
            workspaceState.stopBackgroundWatchLoop()
        }
    }

    TypicaAppTheme(resolvedTheme = state.activeTheme) {
        if (state.isAppLocked) {
            DeviceLockGateScreen(
                workspaceState = workspaceState,
                authStore = resolvedAuthStore,
            )
            return@TypicaAppTheme
        }

        val colors = LocalTypicaColors.current
        val sidebarFocusRequester = remember { FocusRequester() }
        val listFocusRequester = remember { FocusRequester() }
        val editorFocusRequester = remember { FocusRequester() }
        val inspectorFocusRequester = remember { FocusRequester() }
        val searchFocusRequester = remember { FocusRequester() }

        LaunchedEffect(state.focusedPane, state.focusRequestToken, state.isCommandPaletteVisible) {
            if (!state.isAppLocked && !state.isCommandPaletteVisible && state.focusRequestToken > 0L) {
                when (state.focusedPane) {
                    WorkspacePaneFocus.SIDEBAR -> runCatching { sidebarFocusRequester.requestFocus() }
                    WorkspacePaneFocus.LIST -> runCatching { listFocusRequester.requestFocus() }
                    WorkspacePaneFocus.EDITOR -> runCatching { editorFocusRequester.requestFocus() }
                    WorkspacePaneFocus.INSPECTOR -> runCatching { inspectorFocusRequester.requestFocus() }
                    null -> {}
                }
            }
        }

        LaunchedEffect(
            state.isSearchFocused,
            state.searchFocusRequestToken,
            state.isCommandPaletteVisible,
            state.compactRoute,
            state.layoutMode,
        ) {
            if (!state.isAppLocked &&
                !state.isCommandPaletteVisible &&
                state.isSearchFocused &&
                (state.layoutMode != AdaptiveLayoutMode.COMPACT || state.compactRoute == CompactRoute.ITEM_LIST)
            ) {
                runCatching { searchFocusRequester.requestFocus() }
            }
        }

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
                    onExport = { workspaceState.dispatchCommand("item.export") },
                    onShare = workspaceState::openShareSheet,
                    onDelete = workspaceState::deleteSelectedItem,
                    onToggleInspector = workspaceState::toggleInspector,
                    onOpenVaultUnlock = { workspaceState.openAuthSheet(AuthSectionTab.VAULT) },
                    modifier = modifier,
                    thumbnailLoader = workspaceState::loadBlobThumbnail,
                    remoteBlobFetcher = workspaceState::fetchBlobOrThrow,
                    onMoveToFolder = workspaceState::moveSelectedItemToFolder,
                    onAddTag = workspaceState::addTagToSelectedItem,
                    onRemoveTag = workspaceState::removeTagFromSelectedItem,
                    onRestoreTrashedItem = workspaceState::restoreTrashedItem,
                    onDeleteItemPermanently = { itemId -> workspaceState.deleteItem(itemId, permanent = true) },
                    onPresentationModeChange = workspaceState::setEditorPresentationMode,
                    onOpenEditorFind = { workspaceState.openEditorFind(includeReplace = false) },
                    onCloseEditorFind = workspaceState::closeEditorFind,
                    onEditorFindQueryChange = workspaceState::updateEditorFindQuery,
                    onEditorReplaceQueryChange = workspaceState::updateEditorReplaceQuery,
                    onToggleEditorFindCaseSensitive = workspaceState::setEditorFindCaseSensitive,
                    onFindNextMatch = { workspaceState.findNextEditorMatch() },
                    onFindPreviousMatch = { workspaceState.findPreviousEditorMatch() },
                    onSubmitEditorFind = { workspaceState.submitEditorFind() },
                    onToggleEditorReplaceVisible = workspaceState::toggleEditorReplaceVisible,
                    onReplaceCurrentMatch = { workspaceState.replaceCurrentEditorMatch() },
                    onReplaceAllMatches = { workspaceState.replaceAllEditorMatches() },
                    editorFocusRequestToken = if (currentState.focusedPane == WorkspacePaneFocus.EDITOR && !currentState.isCommandPaletteVisible) {
                        currentState.focusRequestToken
                    } else {
                        0L
                    },
                )
            }
        }

        val graphContent = remember(workspaceState) {
            movableContentOf { currentState: io.damao.typica.state.WorkspaceUiState, modifier: Modifier ->
                KnowledgeGraphPane(
                    state = currentState,
                    onSelectSource = workspaceState::setGraphSource,
                    onSelectFolderFilter = workspaceState::setGraphFolderFilter,
                    onSelectKindFilter = workspaceState::setGraphKindFilter,
                    onQueryChange = workspaceState::updateGraphQuery,
                    onToggleIncludeVault = workspaceState::setGraphIncludeVault,
                    onSelectNode = workspaceState::selectGraphNode,
                    onOpenNodeInEditor = workspaceState::openGraphNodeInEditor,
                    onRefresh = {
                        scope.launch(Dispatchers.IO) {
                            workspaceState.refreshGraphNow()
                        }
                    },
                    onClose = workspaceState::closeGraphView,
                    modifier = modifier,
                )
            }
        }

        Scaffold(
            modifier = Modifier
                .fillMaxSize()
                .background(colors.bgPrimary)
                .onPreviewKeyEvent { keyEvent ->
                    handleWorkspaceShortcutKeyEvent(keyEvent, workspaceState)
                },
            topBar = {
                TopAppBar(
                    title = {
                        val titleText = when {
                            state.isGraphVisible || (state.layoutMode == AdaptiveLayoutMode.COMPACT &&
                                state.compactRoute == CompactRoute.GRAPH) ->
                                "Knowledge Graph"
                            state.layoutMode == AdaptiveLayoutMode.COMPACT &&
                                state.compactRoute == CompactRoute.EDITOR ->
                                state.editorDraft.title.ifBlank { "Typica" }
                            state.selectedFolderId != null ->
                                state.folders.firstOrNull { it.id == state.selectedFolderId }?.name ?: "Typica"
                            state.selectedTagName != null -> "#${state.selectedTagName}"
                            state.pinnedOnly -> "Pinned"
                            state.trashOnly -> "Trash"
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
                                CompactRoute.GRAPH -> {
                                    IconButton(onClick = workspaceState::closeGraphView) {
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
                        IconButton(onClick = workspaceState::toggleGraphView) {
                            Icon(
                                Icons.Default.Hub,
                                contentDescription = "Knowledge Graph",
                                tint = if (state.isGraphVisible) colors.accent else colors.fgPrimary,
                            )
                        }
                        if (state.syncConfigured) {
                            IconButton(
                                onClick = {
                                    scope.launch(Dispatchers.IO) {
                                        workspaceState.triggerSyncBlocking()
                                    }
                                },
                                enabled = !state.isSyncing,
                            ) {
                                Icon(Icons.Default.Sync, contentDescription = "Sync Now")
                            }
                        }
                        IconButton(onClick = workspaceState::openThemeStudio) {
                            Icon(Icons.Default.Palette, contentDescription = "Theme Studio")
                        }
                        IconButton(onClick = workspaceState::openConfigSheet) {
                            Icon(Icons.Default.Tune, contentDescription = "Workspace Config & AI")
                        }
                        IconButton(onClick = { workspaceState.openAuthSheet(AuthSectionTab.ACCOUNT) }) {
                            Icon(Icons.Default.Security, contentDescription = "Auth & Privacy Vault")
                        }
                        if (state.pinConfigured) {
                            IconButton(onClick = { runCatching { resolvedAuthStore.lockApp() } }) {
                                Icon(Icons.Default.Lock, contentDescription = "Lock Workspace")
                            }
                        }
                        IconButton(onClick = workspaceState::openCommandPalette) {
                            Icon(Icons.Default.Search, contentDescription = "Command Palette")
                        }
                    },
                )
            },
            floatingActionButton = {
                if (state.layoutMode == AdaptiveLayoutMode.COMPACT &&
                    state.compactRoute != CompactRoute.EDITOR &&
                    state.compactRoute != CompactRoute.GRAPH &&
                    !state.trashOnly
                ) {
                    FloatingActionButton(onClick = { workspaceState.createNote() }) {
                        Icon(Icons.Default.Add, contentDescription = "Quick Capture")
                    }
                }
            },
        ) { paddingValues ->
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(paddingValues),
            ) {
                state.pendingRemoteKeymapOverrides?.takeIf { !state.isAppLocked }?.let { pending ->
                    RemoteKeymapApprovalBanner(
                        pending = pending,
                        colors = colors,
                        onApprove = { workspaceState.approvePendingRemoteKeymapOverrides() },
                        onDismiss = { workspaceState.dismissPendingRemoteKeymapOverrides() },
                    )
                }
                Box(
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxWidth(),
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
                                onCreateFolder = { name, isVault -> workspaceState.createFolder(name, isVault = isVault) },
                                onSelectTheme = workspaceState::selectTheme,
                                onOpenGraph = workspaceState::openGraphView,
                                onOpenThemeStudio = workspaceState::openThemeStudio,
                                onOpenConfigSheet = workspaceState::openConfigSheet,
                                onOpenAuthSheet = { workspaceState.openAuthSheet(AuthSectionTab.ACCOUNT) },
                                modifier = Modifier
                                    .fillMaxSize()
                                    .focusRequester(sidebarFocusRequester)
                                    .focusable(),
                                onSelectTrash = workspaceState::selectTrash,
                                onCreateFolderWithParent = { name, parentId, isVault ->
                                    workspaceState.createFolder(name, parentId = parentId, isVault = isVault)
                                },
                                onUpdateFolder = workspaceState::updateFolder,
                                onDeleteFolder = workspaceState::deleteFolder,
                                onCreateTag = workspaceState::createTag,
                                onDeleteTag = workspaceState::deleteTag,
                            )
                            CompactRoute.ITEM_LIST -> ItemListPane(
                                state = state,
                                onSearchQueryChange = workspaceState::updateSearchQuery,
                                onSelectSearchMode = workspaceState::selectSearchMode,
                                onSelectKindFilter = workspaceState::selectKindFilter,
                                onSelectItem = workspaceState::selectItem,
                                onCreateNote = { workspaceState.createNote() },
                                onListScrollChanged = workspaceState::updateListScroll,
                                modifier = Modifier
                                    .fillMaxSize()
                                    .focusRequester(listFocusRequester)
                                    .focusable(),
                                onRestoreTrashedItem = workspaceState::restoreTrashedItem,
                                onDeleteItemPermanently = { workspaceState.deleteItem(it, permanent = true) },
                                onDeleteFolderPermanently = { workspaceState.deleteFolder(it, permanent = true) },
                                onDeleteTagPermanently = { workspaceState.deleteTag(it, permanent = true) },
                                onPurgeTrash = workspaceState::purgeTrash,
                                searchFocusRequester = searchFocusRequester,
                            )
                            CompactRoute.EDITOR -> WorkspaceEditorArea(
                                state = state,
                                workspaceState = workspaceState,
                                editorContent = editorContent,
                                editorFocusRequester = editorFocusRequester,
                                modifier = Modifier.fillMaxSize(),
                            )
                            CompactRoute.GRAPH -> graphContent(state, Modifier.fillMaxSize())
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
                                    onCreateFolder = { name, isVault -> workspaceState.createFolder(name, isVault = isVault) },
                                    onSelectTheme = workspaceState::selectTheme,
                                    onOpenGraph = workspaceState::openGraphView,
                                    onOpenThemeStudio = workspaceState::openThemeStudio,
                                    onOpenConfigSheet = workspaceState::openConfigSheet,
                                    onOpenAuthSheet = { workspaceState.openAuthSheet(AuthSectionTab.ACCOUNT) },
                                    modifier = Modifier
                                        .weight(0.35f)
                                        .focusRequester(sidebarFocusRequester)
                                        .focusable(),
                                    onSelectTrash = workspaceState::selectTrash,
                                    onCreateFolderWithParent = { name, parentId, isVault ->
                                        workspaceState.createFolder(name, parentId = parentId, isVault = isVault)
                                    },
                                    onUpdateFolder = workspaceState::updateFolder,
                                    onDeleteFolder = workspaceState::deleteFolder,
                                    onCreateTag = workspaceState::createTag,
                                    onDeleteTag = workspaceState::deleteTag,
                                )
                                VerticalDivider(color = colors.border)
                            }
                            ItemListPane(
                                state = state,
                                onSearchQueryChange = workspaceState::updateSearchQuery,
                                onSelectSearchMode = workspaceState::selectSearchMode,
                                onSelectKindFilter = workspaceState::selectKindFilter,
                                onSelectItem = workspaceState::selectItem,
                                onCreateNote = { workspaceState.createNote() },
                                onListScrollChanged = workspaceState::updateListScroll,
                                modifier = Modifier
                                    .weight(leftWeight)
                                    .focusRequester(listFocusRequester)
                                    .focusable(),
                                onRestoreTrashedItem = workspaceState::restoreTrashedItem,
                                onDeleteItemPermanently = { workspaceState.deleteItem(it, permanent = true) },
                                onDeleteFolderPermanently = { workspaceState.deleteFolder(it, permanent = true) },
                                onDeleteTagPermanently = { workspaceState.deleteTag(it, permanent = true) },
                                onPurgeTrash = workspaceState::purgeTrash,
                                searchFocusRequester = searchFocusRequester,
                            )
                            if (hingeGap > 0.dp) {
                                Spacer(modifier = Modifier.width(hingeGap))
                            } else {
                                VerticalDivider(color = colors.border)
                            }
                            if (state.isGraphVisible) {
                                graphContent(state, Modifier.weight(rightWeight))
                            } else {
                                WorkspaceEditorArea(
                                    state = state,
                                    workspaceState = workspaceState,
                                    editorContent = editorContent,
                                    editorFocusRequester = editorFocusRequester,
                                    modifier = Modifier.weight(rightWeight).fillMaxHeight(),
                                )
                            }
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
                                    onCreateFolder = { name, isVault -> workspaceState.createFolder(name, isVault = isVault) },
                                    onSelectTheme = workspaceState::selectTheme,
                                    onOpenGraph = workspaceState::openGraphView,
                                    onOpenThemeStudio = workspaceState::openThemeStudio,
                                    onOpenConfigSheet = workspaceState::openConfigSheet,
                                    onOpenAuthSheet = { workspaceState.openAuthSheet(AuthSectionTab.ACCOUNT) },
                                    modifier = Modifier
                                        .width(240.dp)
                                        .focusRequester(sidebarFocusRequester)
                                        .focusable(),
                                    onSelectTrash = workspaceState::selectTrash,
                                    onCreateFolderWithParent = { name, parentId, isVault ->
                                        workspaceState.createFolder(name, parentId = parentId, isVault = isVault)
                                    },
                                    onUpdateFolder = workspaceState::updateFolder,
                                    onDeleteFolder = workspaceState::deleteFolder,
                                    onCreateTag = workspaceState::createTag,
                                    onDeleteTag = workspaceState::deleteTag,
                                )
                                VerticalDivider(color = colors.border)
                            }
                            ItemListPane(
                                state = state,
                                onSearchQueryChange = workspaceState::updateSearchQuery,
                                onSelectSearchMode = workspaceState::selectSearchMode,
                                onSelectKindFilter = workspaceState::selectKindFilter,
                                onSelectItem = workspaceState::selectItem,
                                onCreateNote = { workspaceState.createNote() },
                                onListScrollChanged = workspaceState::updateListScroll,
                                modifier = Modifier
                                    .width(300.dp)
                                    .focusRequester(listFocusRequester)
                                    .focusable(),
                                onRestoreTrashedItem = workspaceState::restoreTrashedItem,
                                onDeleteItemPermanently = { workspaceState.deleteItem(it, permanent = true) },
                                onDeleteFolderPermanently = { workspaceState.deleteFolder(it, permanent = true) },
                                onDeleteTagPermanently = { workspaceState.deleteTag(it, permanent = true) },
                                onPurgeTrash = workspaceState::purgeTrash,
                                searchFocusRequester = searchFocusRequester,
                            )
                            VerticalDivider(color = colors.border)
                            if (state.isGraphVisible) {
                                graphContent(state, Modifier.weight(1f))
                            } else {
                                WorkspaceEditorArea(
                                    state = state,
                                    workspaceState = workspaceState,
                                    editorContent = editorContent,
                                    editorFocusRequester = editorFocusRequester,
                                    modifier = Modifier.weight(1f).fillMaxHeight(),
                                )
                            }
                            if (resolveInspectorPresentation(state) == InspectorPresentationMode.DOCKED) {
                                VerticalDivider(color = colors.border)
                                WorkspaceInspectorPane(
                                    state = state,
                                    workspaceState = workspaceState,
                                    inspectorFocusRequester = inspectorFocusRequester,
                                    modifier = Modifier.width(260.dp),
                                )
                            }
                        }
                    }
                }
                }
            }
        }

        if (resolveInspectorPresentation(state) == InspectorPresentationMode.MODAL_SHEET) {
            val inspectorSheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
            ModalBottomSheet(
                onDismissRequest = workspaceState::closeInspector,
                sheetState = inspectorSheetState,
                containerColor = colors.bgSecondary,
            ) {
                LaunchedEffect(
                    state.focusedPane,
                    state.focusRequestToken,
                    state.isCommandPaletteVisible,
                ) {
                    if (!state.isAppLocked &&
                        !state.isCommandPaletteVisible &&
                        state.focusRequestToken > 0L &&
                        state.focusedPane == WorkspacePaneFocus.INSPECTOR
                    ) {
                        runCatching { inspectorFocusRequester.requestFocus() }
                    }
                }
                WorkspaceInspectorPane(
                    state = state,
                    workspaceState = workspaceState,
                    inspectorFocusRequester = inspectorFocusRequester,
                    modifier = Modifier
                        .fillMaxWidth()
                        .fillMaxHeight(0.85f)
                        .onPreviewKeyEvent { keyEvent ->
                            handleWorkspaceShortcutKeyEvent(keyEvent, workspaceState)
                        },
                    onClose = workspaceState::closeInspector,
                )
            }
        }

        if (state.isCommandPaletteVisible) {
            CommandPaletteDialog(
                query = state.commandPaletteQuery,
                commands = workspaceState.filteredCommands(),
                onQueryChange = workspaceState::updateCommandPaletteQuery,
                onExecuteCommand = workspaceState::dispatchCommand,
                onDismiss = workspaceState::closeCommandPalette,
                keymapMode = state.keymapMode,
            )
        }

        if (state.isThemeStudioVisible) {
            ThemeStudioDialog(
                workspaceState = workspaceState,
                onDismiss = workspaceState::closeThemeStudio,
            )
        }

        if (state.isConfigSheetVisible) {
            WorkspaceConfigDialog(
                workspaceState = workspaceState,
                onDismiss = workspaceState::closeConfigSheet,
            )
        }

        if (state.isAuthVisible) {
            TypicaAuthDialog(
                workspaceState = workspaceState,
                authStore = resolvedAuthStore,
                initialTab = state.authInitialTab,
                onDismiss = workspaceState::closeAuthSheet,
            )
        }

        val activeShareItem = state.selectedItemDetail?.item
        if (state.isShareSheetVisible && activeShareItem != null) {
            PublicShareDialog(
                item = activeShareItem,
                authStore = resolvedAuthStore,
                shareController = shareController,
                onOpenAuth = { workspaceState.openAuthSheet(AuthSectionTab.ACCOUNT) },
                onDismiss = workspaceState::closeShareSheet,
            )
        }

        val activeExportItem = state.selectedItemDetail?.item
        if (state.isExportSheetVisible && activeExportItem != null) {
            ExportItemDialog(
                item = activeExportItem,
                state = state,
                onSelectFormat = workspaceState::selectExportFormat,
                onRetry = workspaceState::retryExportPreparation,
                onOpenVaultUnlock = {
                    pendingSafExportItemId = null
                    pendingSafExportFormatName = null
                    pendingSafExportUri = null
                    pendingSafExportLabel = null
                    activeSafExportWrite = null
                    workspaceState.closeExportSheet()
                    workspaceState.openAuthSheet(AuthSectionTab.VAULT)
                },
                onLaunchSaveDocument = { exported ->
                    val request = PendingExportRequest(
                        itemId = activeExportItem.id,
                        format = state.exportFormat,
                    )
                    pendingSafExportItemId = request.itemId
                    pendingSafExportFormatName = request.format.name
                    pendingSafExportUri = null
                    pendingSafExportLabel = null
                    workspaceState.setPendingExportRequest(request)
                    val launchResult = runCatching {
                        exportDocumentLauncher.launch(
                            ExportDocumentRequest(
                                filename = exported.filename,
                                mimeType = exported.mimeType,
                            ),
                        )
                    }
                    if (launchResult.isFailure) {
                        pendingSafExportItemId = null
                        pendingSafExportFormatName = null
                        workspaceState.clearPendingExportRequest()
                    }
                },
                onDismiss = {
                    pendingSafExportItemId = null
                    pendingSafExportFormatName = null
                    pendingSafExportUri = null
                    pendingSafExportLabel = null
                    activeSafExportWrite = null
                    workspaceState.closeExportSheet()
                },
            )
        }
    }
}

internal fun resolveRenderedSplitOrientation(
    layoutMode: AdaptiveLayoutMode,
    orientation: SplitPaneOrientation,
): SplitPaneOrientation {
    if (orientation == SplitPaneOrientation.NONE) {
        return SplitPaneOrientation.NONE
    }
    if (layoutMode == AdaptiveLayoutMode.COMPACT && orientation == SplitPaneOrientation.RIGHT) {
        return SplitPaneOrientation.BELOW
    }
    return orientation
}

@Composable
private fun WorkspaceEditorArea(
    state: WorkspaceUiState,
    workspaceState: TypicaWorkspaceState,
    editorContent: @Composable (WorkspaceUiState, Modifier) -> Unit,
    editorFocusRequester: FocusRequester,
    modifier: Modifier = Modifier,
) {
    val colors = LocalTypicaColors.current
    val renderedSplit = resolveRenderedSplitOrientation(state.layoutMode, state.splitPaneOrientation)
    Column(modifier = modifier) {
        if (state.openTabItemIds.isNotEmpty()) {
            WorkspaceTabBar(
                state = state,
                workspaceState = workspaceState,
            )
        }
        when (renderedSplit) {
            SplitPaneOrientation.NONE -> {
                editorContent(
                    state,
                    Modifier
                        .weight(1f)
                        .fillMaxWidth()
                        .focusRequester(editorFocusRequester)
                        .focusable(),
                )
            }
            SplitPaneOrientation.BELOW -> {
                Column(
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxWidth(),
                ) {
                    if (state.activeSplitPaneIndex == 0) {
                        ActiveSplitPaneContainer(
                            paneNumber = 1,
                            colors = colors,
                            onCloseSplit = workspaceState::deleteOtherWindows,
                            modifier = Modifier
                                .weight(1f)
                                .fillMaxWidth(),
                        ) { paneModifier ->
                            editorContent(
                                state,
                                paneModifier
                                    .focusRequester(editorFocusRequester)
                                    .focusable(),
                            )
                        }
                        HorizontalDivider(color = colors.border)
                        SecondarySplitPanePreview(
                            paneNumber = 2,
                            state = state,
                            colors = colors,
                            onActivatePane = workspaceState::otherWindow,
                            modifier = Modifier
                                .weight(1f)
                                .fillMaxWidth(),
                        )
                    } else {
                        SecondarySplitPanePreview(
                            paneNumber = 1,
                            state = state,
                            colors = colors,
                            onActivatePane = workspaceState::otherWindow,
                            modifier = Modifier
                                .weight(1f)
                                .fillMaxWidth(),
                        )
                        HorizontalDivider(color = colors.border)
                        ActiveSplitPaneContainer(
                            paneNumber = 2,
                            colors = colors,
                            onCloseSplit = workspaceState::deleteOtherWindows,
                            modifier = Modifier
                                .weight(1f)
                                .fillMaxWidth(),
                        ) { paneModifier ->
                            editorContent(
                                state,
                                paneModifier
                                    .focusRequester(editorFocusRequester)
                                    .focusable(),
                            )
                        }
                    }
                }
            }
            SplitPaneOrientation.RIGHT -> {
                Row(
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxWidth(),
                ) {
                    if (state.activeSplitPaneIndex == 0) {
                        ActiveSplitPaneContainer(
                            paneNumber = 1,
                            colors = colors,
                            onCloseSplit = workspaceState::deleteOtherWindows,
                            modifier = Modifier
                                .weight(1f)
                                .fillMaxHeight(),
                        ) { paneModifier ->
                            editorContent(
                                state,
                                paneModifier
                                    .focusRequester(editorFocusRequester)
                                    .focusable(),
                            )
                        }
                        VerticalDivider(color = colors.border)
                        SecondarySplitPanePreview(
                            paneNumber = 2,
                            state = state,
                            colors = colors,
                            onActivatePane = workspaceState::otherWindow,
                            modifier = Modifier
                                .weight(1f)
                                .fillMaxHeight(),
                        )
                    } else {
                        SecondarySplitPanePreview(
                            paneNumber = 1,
                            state = state,
                            colors = colors,
                            onActivatePane = workspaceState::otherWindow,
                            modifier = Modifier
                                .weight(1f)
                                .fillMaxHeight(),
                        )
                        VerticalDivider(color = colors.border)
                        ActiveSplitPaneContainer(
                            paneNumber = 2,
                            colors = colors,
                            onCloseSplit = workspaceState::deleteOtherWindows,
                            modifier = Modifier
                                .weight(1f)
                                .fillMaxHeight(),
                        ) { paneModifier ->
                            editorContent(
                                state,
                                paneModifier
                                    .focusRequester(editorFocusRequester)
                                    .focusable(),
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun WorkspaceTabBar(
    state: WorkspaceUiState,
    workspaceState: TypicaWorkspaceState,
) {
    val colors = LocalTypicaColors.current
    Surface(
        color = colors.bgSecondary,
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(modifier = Modifier.fillMaxWidth()) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .horizontalScroll(rememberScrollState())
                    .padding(horizontal = 10.dp, vertical = 6.dp),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                state.openTabItemIds.forEach { tabId ->
                    val isActive = state.selectedItemId == tabId
                    Surface(
                        color = if (isActive) colors.bgElevated else colors.bgPrimary,
                        shape = RoundedCornerShape(8.dp),
                        modifier = Modifier
                            .border(
                                width = 1.dp,
                                color = if (isActive) colors.accent else colors.border,
                                shape = RoundedCornerShape(8.dp),
                            )
                            .clickable { workspaceState.selectTab(tabId) },
                    ) {
                        Row(
                            modifier = Modifier.padding(start = 10.dp, end = 4.dp, top = 4.dp, bottom = 4.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            Text(
                                text = state.tabTitle(tabId),
                                style = MaterialTheme.typography.labelMedium,
                                fontWeight = if (isActive) FontWeight.SemiBold else FontWeight.Normal,
                                color = if (isActive) colors.fgPrimary else colors.fgSecondary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.widthIn(max = 180.dp),
                            )
                            IconButton(
                                onClick = { workspaceState.closeTab(tabId) },
                                modifier = Modifier.size(22.dp),
                            ) {
                                Icon(
                                    imageVector = Icons.Default.Close,
                                    contentDescription = "Close Tab",
                                    tint = colors.fgMuted,
                                    modifier = Modifier.size(14.dp),
                                )
                            }
                        }
                    }
                }
            }
            HorizontalDivider(color = colors.border)
        }
    }
}

@Composable
private fun ActiveSplitPaneContainer(
    paneNumber: Int,
    colors: TypicaColors,
    onCloseSplit: () -> Unit,
    modifier: Modifier = Modifier,
    content: @Composable (Modifier) -> Unit,
) {
    Column(modifier = modifier) {
        Surface(
            color = colors.bgSecondary,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 12.dp, vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Text(
                    text = "Pane $paneNumber · Active",
                    style = MaterialTheme.typography.labelSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = colors.accent,
                )
                TextButton(onClick = onCloseSplit) {
                    Text("Single Pane")
                }
            }
        }
        HorizontalDivider(color = colors.accent)
        content(Modifier.weight(1f).fillMaxWidth())
    }
}

@Composable
private fun SecondarySplitPanePreview(
    paneNumber: Int,
    state: WorkspaceUiState,
    colors: TypicaColors,
    onActivatePane: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val detail = state.secondaryPaneDetail
    val isSameAsActive = detail != null && detail.item.id == state.selectedItemId
    val displayTitle = when {
        detail == null -> "Empty Pane"
        detail.item.decryptionLocked -> "Locked Item"
        isSameAsActive -> state.editorDraft.title.trim().ifEmpty { "Untitled" }
        else -> detail.item.title.trim().ifEmpty { "Untitled" }
    }
    val displayBody = when {
        detail == null -> ""
        detail.item.decryptionLocked -> ""
        isSameAsActive -> state.editorDraft.content
        else -> detail.item.contentInline.orEmpty()
    }
    val useMonospace = detail != null && (
        detail.item.kind == FfiItemKind.JSON ||
            detail.item.kind == FfiItemKind.JSONL ||
            detail.item.kind == FfiItemKind.XML ||
            detail.item.kind == FfiItemKind.HTML
        )
    Column(
        modifier = modifier
            .background(colors.bgSecondary)
            .clickable(onClick = onActivatePane),
    ) {
        Surface(
            color = colors.bgSecondary,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 12.dp, vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Text(
                    text = "Pane $paneNumber · $displayTitle",
                    style = MaterialTheme.typography.labelSmall,
                    color = colors.fgSecondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                TextButton(onClick = onActivatePane) {
                    Text("Switch")
                }
            }
        }
        HorizontalDivider(color = colors.border)
        when {
            detail == null -> {
                Box(
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxWidth()
                        .padding(16.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = "No item open in this pane. Tap to switch.",
                        style = MaterialTheme.typography.bodySmall,
                        color = colors.fgMuted,
                    )
                }
            }
            detail.item.decryptionLocked -> {
                Box(
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxWidth()
                        .padding(16.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Icon(
                            imageVector = Icons.Default.Lock,
                            contentDescription = null,
                            tint = colors.accent,
                        )
                        Text(
                            text = "Privacy Vault item is locked.",
                            style = MaterialTheme.typography.bodySmall,
                            color = colors.fgSecondary,
                        )
                    }
                }
            }
            else -> {
                Column(
                    modifier = Modifier
                        .weight(1f)
                        .fillMaxWidth()
                        .verticalScroll(rememberScrollState())
                        .padding(14.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        text = displayTitle,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = colors.fgPrimary,
                    )
                    Text(
                        text = "${detail.item.kind.name.lowercase()} · r${detail.item.revision}",
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.fgMuted,
                    )
                    if (displayBody.isNotEmpty()) {
                        SelectionContainer {
                            Text(
                                text = displayBody,
                                style = if (useMonospace) {
                                    MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace)
                                } else {
                                    MaterialTheme.typography.bodyMedium
                                },
                                color = colors.fgPrimary,
                            )
                        }
                    } else {
                        Text(
                            text = detail.item.mimeType ?: "Empty",
                            style = MaterialTheme.typography.bodySmall,
                            color = colors.fgMuted,
                        )
                    }
                }
            }
        }
    }
}

internal fun hasPresentedWorkspaceModal(state: WorkspaceUiState): Boolean =
    state.isCommandPaletteVisible ||
        state.isThemeStudioVisible ||
        state.isConfigSheetVisible ||
        state.isAuthVisible ||
        state.isShareSheetVisible ||
        state.isExportSheetVisible

internal fun resolveEmacsIsearchShortcutCommand(
    key: Key,
    isKeyDown: Boolean,
    isCtrlPressed: Boolean,
    isAltPressed: Boolean,
    isShiftPressed: Boolean,
    isMetaPressed: Boolean,
    state: WorkspaceUiState,
): String? {
    if (!isKeyDown ||
        state.keymapMode != FfiKeymapMode.EMACS ||
        state.isAppLocked ||
        hasPresentedWorkspaceModal(state)
    ) {
        return null
    }
    if (!isCtrlPressed || isAltPressed || isShiftPressed || isMetaPressed) {
        return null
    }
    return when (key) {
        Key.S -> "emacs.isearch_forward"
        Key.R -> "emacs.isearch_backward"
        else -> null
    }
}

internal fun isEmacsKeyboardQuitShortcut(
    key: Key,
    isKeyDown: Boolean,
    isCtrlPressed: Boolean,
    isAltPressed: Boolean,
    isShiftPressed: Boolean,
    isMetaPressed: Boolean,
    keymapMode: FfiKeymapMode,
    isAppLocked: Boolean,
): Boolean = isKeyDown &&
    keymapMode == FfiKeymapMode.EMACS &&
    !isAppLocked &&
    isCtrlPressed &&
    !isAltPressed &&
    !isShiftPressed &&
    !isMetaPressed &&
    key == Key.G

internal fun handleWorkspaceShortcutKey(
    key: Key,
    isKeyDown: Boolean,
    isShortcutModifierPressed: Boolean,
    workspaceState: TypicaWorkspaceState,
    isShiftPressed: Boolean = false,
    isMetaPressed: Boolean = false,
    isCtrlPressed: Boolean = false,
    isAltPressed: Boolean = false,
): Boolean {
    if (!isKeyDown || !isShortcutModifierPressed || workspaceState.uiState.value.isAppLocked) {
        return false
    }
    val state = workspaceState.uiState.value
    if (isEmacsKeyboardQuitShortcut(
            key = key,
            isKeyDown = isKeyDown,
            isCtrlPressed = isCtrlPressed,
            isAltPressed = isAltPressed,
            isShiftPressed = isShiftPressed,
            isMetaPressed = isMetaPressed,
            keymapMode = state.keymapMode,
            isAppLocked = state.isAppLocked,
        ) &&
        !state.editorDraft.isFocused &&
        (state.isCommandPaletteVisible || (!hasPresentedWorkspaceModal(state) && state.isEditorFindVisible))
    ) {
        workspaceState.dispatchCommand("emacs.keyboard_quit")
        return true
    }
    val emacsIsearchCommand = resolveEmacsIsearchShortcutCommand(
        key = key,
        isKeyDown = isKeyDown,
        isCtrlPressed = isCtrlPressed,
        isAltPressed = isAltPressed,
        isShiftPressed = isShiftPressed,
        isMetaPressed = isMetaPressed,
        state = state,
    )
    if (emacsIsearchCommand != null) {
        workspaceState.dispatchCommand(emacsIsearchCommand)
        return true
    }
    return when (key) {
        Key.K -> {
            workspaceState.openCommandPalette()
            true
        }
        Key.F -> {
            workspaceState.dispatchCommand("editor.find")
            true
        }
        Key.H -> {
            workspaceState.dispatchCommand("editor.replace")
            true
        }
        Key.Tab -> {
            workspaceState.dispatchCommand(if (isShiftPressed) "nav.prev_tab" else "nav.next_tab")
            true
        }
        Key.W -> {
            if (isMetaPressed || workspaceState.uiState.value.keymapMode == FfiKeymapMode.DEFAULT) {
                workspaceState.dispatchCommand("nav.close_tab")
                true
            } else {
                false
            }
        }
        else -> false
    }
}

internal fun handleWorkspaceShortcutKeyEvent(
    keyEvent: KeyEvent,
    workspaceState: TypicaWorkspaceState,
): Boolean = handleWorkspaceShortcutKey(
    key = keyEvent.key,
    isKeyDown = keyEvent.type == KeyEventType.KeyDown,
    isShortcutModifierPressed = keyEvent.isCtrlPressed || keyEvent.isMetaPressed,
    workspaceState = workspaceState,
    isShiftPressed = keyEvent.isShiftPressed,
    isMetaPressed = keyEvent.isMetaPressed,
    isCtrlPressed = keyEvent.isCtrlPressed,
    isAltPressed = keyEvent.isAltPressed,
)

enum class InspectorPresentationMode {
    NONE,
    DOCKED,
    MODAL_SHEET,
}

internal fun resolveInspectorPresentation(state: WorkspaceUiState): InspectorPresentationMode {
    if (state.isAppLocked || !state.isInspectorVisible) {
        return InspectorPresentationMode.NONE
    }
    return if (state.layoutMode == AdaptiveLayoutMode.EXPANDED) {
        InspectorPresentationMode.DOCKED
    } else {
        InspectorPresentationMode.MODAL_SHEET
    }
}

@Composable
private fun WorkspaceInspectorPane(
    state: WorkspaceUiState,
    workspaceState: TypicaWorkspaceState,
    inspectorFocusRequester: FocusRequester,
    modifier: Modifier = Modifier,
    onClose: (() -> Unit)? = null,
) {
    InspectorPane(
        state = state,
        onSelectLinkedItem = workspaceState::selectItem,
        onRefreshAiStatus = {
            workspaceState.refreshAiGlobalPolicy()
            workspaceState.refreshAiIndexStatus()
        },
        onTriggerAiReindex = workspaceState::triggerAiReindex,
        onToggleGlobalAi = { enabled ->
            workspaceState.setAiGlobalEnabled(enabled)
        },
        onOpenConfigSheet = workspaceState::openConfigSheet,
        onRestoreRevision = { revision -> workspaceState.restoreRevision(revision) },
        onRefreshRevisions = workspaceState::refreshRevisions,
        onOpenVaultUnlock = { workspaceState.openAuthSheet(AuthSectionTab.VAULT) },
        modifier = modifier
            .focusRequester(inspectorFocusRequester)
            .focusable(),
        onMoveToFolder = workspaceState::moveSelectedItemToFolder,
        onAddTag = workspaceState::addTagToSelectedItem,
        onRemoveTag = workspaceState::removeTagFromSelectedItem,
        onClose = onClose,
    )
}

private data class ExportDocumentRequest(
    val filename: String,
    val mimeType: String,
)

private class ExportCreateDocumentContract : ActivityResultContract<ExportDocumentRequest, Uri?>() {
    override fun createIntent(context: Context, input: ExportDocumentRequest): Intent {
        return ActivityResultContracts.CreateDocument(input.mimeType)
            .createIntent(context, input.filename)
    }

    override fun parseResult(resultCode: Int, intent: Intent?): Uri? {
        return ActivityResultContracts.CreateDocument("*/*")
            .parseResult(resultCode, intent)
    }
}

private fun resolveSafDisplayName(context: Context, uri: Uri): String? {
    val queried = runCatching {
        context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
            val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
            if (idx >= 0 && cursor.moveToFirst()) {
                cursor.getString(idx)
            } else {
                null
            }
        }
    }.getOrNull()
    return queried?.takeIf { it.isNotBlank() }
        ?: uri.lastPathSegment?.substringAfterLast('/')?.takeIf { it.isNotBlank() }
}

private fun parseExportFormatOrNull(name: String): ExportFormat? {
    return ExportFormat.entries.firstOrNull { it.name == name }
}

private fun writeSafExportBytes(
    context: Context,
    uri: Uri,
    bytes: ByteArray,
) {
    val stream = runCatching {
        context.contentResolver.openOutputStream(uri, "wt")
    }.getOrNull() ?: context.contentResolver.openOutputStream(uri)
        ?: throw IllegalStateException("Unable to open destination output stream.")
    stream.use { out ->
        out.write(bytes)
        out.flush()
    }
}

@Composable
private fun RemoteKeymapApprovalBanner(
    pending: PendingRemoteKeymapOverrides,
    colors: TypicaColors,
    onApprove: () -> Unit,
    onDismiss: () -> Unit,
) {
    Surface(
        color = colors.warning.copy(alpha = 0.14f),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Icon(
                imageVector = Icons.Default.Warning,
                contentDescription = null,
                tint = colors.warning,
                modifier = Modifier.size(18.dp),
            )
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    text = "Remote keymap overrides require approval (rev ${pending.revision})",
                    style = MaterialTheme.typography.labelMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = colors.fgPrimary,
                )
                if (pending.sensitiveCommands.isNotEmpty()) {
                    Text(
                        text = "Sensitive commands: ${pending.sensitiveCommands.joinToString(", ")}",
                        style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                        color = colors.fgSecondary,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            OutlinedButton(onClick = onDismiss) {
                Text("Dismiss")
            }
            Button(onClick = onApprove) {
                Text("Approve")
            }
        }
    }
}

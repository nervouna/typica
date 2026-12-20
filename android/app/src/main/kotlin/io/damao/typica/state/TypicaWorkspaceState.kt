package io.damao.typica.state

import io.damao.typica.auth.PinLockoutException
import io.damao.typica.auth.TypicaBiometricEvaluating
import io.damao.typica.data.AiIndexStatusLoadResult
import io.damao.typica.data.AiReindexActionResult
import io.damao.typica.data.BlobThumbnailLoadResult
import io.damao.typica.data.ExportFormat
import io.damao.typica.data.ExportedItem
import io.damao.typica.data.GraphLoadResult
import io.damao.typica.data.GraphSource
import io.damao.typica.data.KeymapApprovalRecord
import io.damao.typica.data.SearchMode
import io.damao.typica.data.TypicaRepository
import io.damao.typica.data.WorkspaceSearchResult
import io.damao.typica.data.defaultAiGlobalPolicy
import io.damao.typica.data.unwrapFfiErrorMessage
import io.damao.typica.editor.AndroidKeymapBridge
import io.damao.typica.editor.EditorFormattingCommands
import io.damao.typica.editor.EditorPendingEdit
import io.damao.typica.editor.EditorTextPatch
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import uniffi.typica_ffi.FfiAiGlobalPolicy
import uniffi.typica_ffi.FfiAiIndexStatusResult
import uniffi.typica_ffi.FfiAiReindexResult
import uniffi.typica_ffi.FfiColdStartSnapshot
import uniffi.typica_ffi.FfiCommandDescriptor
import uniffi.typica_ffi.FfiConfigEntry
import uniffi.typica_ffi.FfiEncryptionMode
import uniffi.typica_ffi.FfiException
import uniffi.typica_ffi.FfiFolder
import uniffi.typica_ffi.FfiFolderAiPolicy
import uniffi.typica_ffi.FfiFolderPatch
import uniffi.typica_ffi.FfiGraphSnapshot
import uniffi.typica_ffi.FfiItem
import uniffi.typica_ffi.FfiItemDetail
import uniffi.typica_ffi.FfiItemKind
import uniffi.typica_ffi.FfiItemRevision
import uniffi.typica_ffi.FfiKeymapMode
import uniffi.typica_ffi.FfiRemoteSearchHit
import uniffi.typica_ffi.FfiResolvedTheme
import uniffi.typica_ffi.FfiSearchHit
import uniffi.typica_ffi.FfiSyncReport
import uniffi.typica_ffi.FfiTag
import uniffi.typica_ffi.FfiVaultRotationResult
import uniffi.typica_ffi.FfiVaultSetupResult
import uniffi.typica_ffi.FfiWatchReport
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

enum class AuthSectionTab(val label: String) {
    ACCOUNT("Account & Passkey"),
    TOKENS("PAT / MCP"),
    DEVICE_LOCK("PIN & Biometrics"),
    VAULT("Privacy Vault"),
}

data class PendingRemoteKeymapOverrides(
    val valueJson: String,
    val revision: ULong,
    val updatedAt: Long,
    val payloadDigest: String,
    val sensitiveCommands: List<String>,
)

private data class EvaluatedKeymapOverrides(
    val activeOverridesJson: String?,
    val isLocallyApproved: Boolean,
    val pendingRemote: PendingRemoteKeymapOverrides?,
)

data class EditorDraftState(
    val itemId: String? = null,
    val title: String = "",
    val content: String = "",
    val cleanTitle: String = "",
    val cleanContent: String = "",
    val baseRevision: ULong? = null,
    val selectionStart: Int = 0,
    val selectionEnd: Int = 0,
    val compositionStart: Int? = null,
    val compositionEnd: Int? = null,
    val detailSyncToken: Long = 0L,
    val scrollOffsetPx: Int = 0,
    val isFocused: Boolean = false,
    val isLocked: Boolean = false,
    val isReadOnly: Boolean = false,
    val pendingEdits: List<EditorPendingEdit> = emptyList(),
) {
    val isDirty: Boolean
        get() = itemId != null && !isLocked && !isReadOnly && (title != cleanTitle || content != cleanContent)
}

data class PendingExportRequest(
    val itemId: String,
    val format: ExportFormat,
    val destinationUri: String? = null,
    val destinationLabel: String? = null,
)

enum class EditorPresentationMode(val label: String) {
    LIVE_PREVIEW("Live Preview"),
    SOURCE("Source"),
    SPLIT("Split"),
}

enum class SplitPaneOrientation {
    NONE,
    BELOW,
    RIGHT,
}

data class EditorFindMatch(
    val start: Int,
    val end: Int,
)

enum class EditorFindDirection {
    FORWARD,
    BACKWARD;

    fun opposite(): EditorFindDirection = when (this) {
        FORWARD -> BACKWARD
        BACKWARD -> FORWARD
    }
}

private data class ExportWriteKey(
    val itemId: String,
    val format: ExportFormat,
    val destinationUri: String?,
)

private class ActiveExportWrite(
    val key: ExportWriteKey,
    val lockEpoch: Long,
    val writeGeneration: Long,
    val deferred: Deferred<Boolean>,
)

data class WorkspaceUiState(
    val folders: List<FfiFolder> = emptyList(),
    val tags: List<FfiTag> = emptyList(),
    val items: List<FfiItem> = emptyList(),
    val deletedFolders: List<FfiFolder> = emptyList(),
    val deletedTags: List<FfiTag> = emptyList(),
    val selectedFolderId: String? = null,
    val selectedTagName: String? = null,
    val pinnedOnly: Boolean = false,
    val trashOnly: Boolean = false,
    val selectedKindFilter: FfiItemKind? = null,
    val selectedItemId: String? = null,
    val selectedItemDetail: FfiItemDetail? = null,
    val selectedRevisions: List<FfiItemRevision> = emptyList(),
    val isLoadingRevisions: Boolean = false,
    val isRestoringRevision: Boolean = false,
    val revisionError: String? = null,
    val editorDraft: EditorDraftState = EditorDraftState(),
    val listScrollIndex: Int = 0,
    val listScrollOffsetPx: Int = 0,
    val searchQuery: String = "",
    val searchMode: SearchMode = SearchMode.LOCAL,
    val searchHits: List<FfiSearchHit> = emptyList(),
    val remoteSearchHits: Map<String, FfiRemoteSearchHit> = emptyMap(),
    val searchModeUsed: String? = null,
    val searchDegraded: Boolean = false,
    val searchFellBackToLocal: Boolean = false,
    val searchTotal: ULong = 0uL,
    val isSearchingRemote: Boolean = false,
    val isOpeningRemoteItem: Boolean = false,
    val searchStatusMessage: String? = null,
    val isGraphVisible: Boolean = false,
    val graphSource: GraphSource = GraphSource.LOCAL,
    val graphFolderId: String? = null,
    val graphKindFilter: FfiItemKind? = null,
    val graphQuery: String = "",
    val graphIncludeVault: Boolean = false,
    val rawGraphSnapshot: FfiGraphSnapshot? = null,
    val graphSnapshot: FfiGraphSnapshot = FfiGraphSnapshot(emptyList(), emptyList()),
    val selectedGraphNodeId: String? = null,
    val isGraphLoading: Boolean = false,
    val graphFellBackToLocal: Boolean = false,
    val graphFallbackReason: String? = null,
    val graphError: String? = null,
    val aiIndexStatus: FfiAiIndexStatusResult? = null,
    val lastAiReindexResult: FfiAiReindexResult? = null,
    val isAiStatusLoading: Boolean = false,
    val isAiReindexing: Boolean = false,
    val aiExcludedByVault: Boolean = false,
    val aiStatusOfflineFallback: Boolean = false,
    val aiStatusMessage: String? = null,
    val aiGlobalPolicy: FfiAiGlobalPolicy = defaultAiGlobalPolicy(),
    val aiGlobalPolicyIsCachedFallback: Boolean = false,
    val isLoadingAiGlobalPolicy: Boolean = false,
    val isUpdatingAiGlobalPolicy: Boolean = false,
    val aiGlobalPolicyMessage: String? = null,
    val aiGlobalPolicyError: String? = null,
    val aiGlobalPolicyConflict: String? = null,
    val cachedConfigs: List<FfiConfigEntry> = emptyList(),
    val inspectedConfigEntry: FfiConfigEntry? = null,
    val inspectedConfigIsCachedFallback: Boolean = false,
    val isLoadingConfig: Boolean = false,
    val isSavingConfig: Boolean = false,
    val configStatusMessage: String? = null,
    val configError: String? = null,
    val configConflict: String? = null,
    val isConfigSheetVisible: Boolean = false,
    val activeTheme: FfiResolvedTheme? = null,
    val themePresets: List<FfiResolvedTheme> = emptyList(),
    val customThemes: List<FfiResolvedTheme> = emptyList(),
    val keymapMode: FfiKeymapMode = FfiKeymapMode.DEFAULT,
    val keymapModeEntry: FfiConfigEntry? = null,
    val keymapOverridesJson: String? = null,
    val keymapOverridesEntry: FfiConfigEntry? = null,
    val pendingRemoteKeymapOverrides: PendingRemoteKeymapOverrides? = null,
    val isActiveKeymapOverridesLocallyApproved: Boolean = false,
    val keymapConfigIsCachedFallback: Boolean = false,
    val isLoadingKeymapConfig: Boolean = false,
    val isSavingKeymapConfig: Boolean = false,
    val keymapConfigStatusMessage: String? = null,
    val keymapConfigError: String? = null,
    val keymapConfigConflict: String? = null,
    val commands: List<FfiCommandDescriptor> = emptyList(),
    val isSidebarVisible: Boolean = true,
    val isInspectorVisible: Boolean = false,
    val editorPresentationMode: EditorPresentationMode = EditorPresentationMode.LIVE_PREVIEW,
    val lastNonSplitEditorMode: EditorPresentationMode = EditorPresentationMode.LIVE_PREVIEW,
    val editorPresentationToken: Long = 0L,
    val isEditorFindVisible: Boolean = false,
    val isEditorReplaceVisible: Boolean = false,
    val editorFindQuery: String = "",
    val editorReplaceQuery: String = "",
    val isEditorFindCaseSensitive: Boolean = false,
    val editorFindMatchRanges: List<EditorFindMatch> = emptyList(),
    val editorFindActiveMatchIndex: Int? = null,
    val editorFindMatchCount: Int = 0,
    val editorFindRevealToken: Long = 0L,
    val editorFindFocusNonce: Long = 0L,
    val editorFindPromptDirection: EditorFindDirection = EditorFindDirection.FORWARD,
    val vimSearchDirection: EditorFindDirection = EditorFindDirection.FORWARD,
    val emacsKeyboardQuitToken: Long = 0L,
    val isCommandPaletteVisible: Boolean = false,
    val isThemeStudioVisible: Boolean = false,
    val isAuthVisible: Boolean = false,
    val isShareSheetVisible: Boolean = false,
    val isExportSheetVisible: Boolean = false,
    val exportFormat: ExportFormat = ExportFormat.MARKDOWN,
    val isPreparingExport: Boolean = false,
    val isWritingExport: Boolean = false,
    val preparedExport: ExportedItem? = null,
    val exportStatusMessage: String? = null,
    val exportError: String? = null,
    val exportVaultLockedError: Boolean = false,
    val pendingExportRequest: PendingExportRequest? = null,
    val authInitialTab: AuthSectionTab = AuthSectionTab.ACCOUNT,
    val commandPaletteQuery: String = "",
    val isSearchFocused: Boolean = false,
    val searchFocusRequestToken: Long = 0L,
    val windowGeometry: WindowGeometry = WindowGeometry(),
    val layoutMode: AdaptiveLayoutMode = AdaptiveLayoutMode.COMPACT,
    val compactRoute: CompactRoute = CompactRoute.ITEM_LIST,
    val coldStartLatencyMs: Double? = null,
    val outboxPending: ULong = 0uL,
    val lastSyncedSeq: ULong = 0uL,
    val syncConfigured: Boolean = false,
    val isSyncing: Boolean = false,
    val isWatching: Boolean = false,
    val lastWatchReport: FfiWatchReport? = null,
    val syncError: String? = null,
    val vaultConfigured: Boolean = false,
    val vaultUnlocked: Boolean = false,
    val isVaultRotating: Boolean = false,
    val pinConfigured: Boolean = false,
    val isAppLocked: Boolean = false,
    val pinFailedAttempts: Int = 0,
    val pinLockoutRemainingSeconds: Int = 0,
    val lastDispatchedCommandId: String? = null,
    val lastError: String? = null,
    val navigationBackStack: List<String> = emptyList(),
    val navigationForwardStack: List<String> = emptyList(),
    val openTabItemIds: List<String> = emptyList(),
    val tabTitlesByItemId: Map<String, String> = emptyMap(),
    val splitPaneOrientation: SplitPaneOrientation = SplitPaneOrientation.NONE,
    val activeSplitPaneIndex: Int = 0,
    val secondaryPaneItemId: String? = null,
    val secondaryPaneDetail: FfiItemDetail? = null,
    val focusedPane: WorkspacePaneFocus? = null,
    val focusRequestToken: Long = 0L,
) {
    val canNavigateBack: Boolean
        get() = navigationBackStack.isNotEmpty()

    val canNavigateForward: Boolean
        get() = navigationForwardStack.isNotEmpty()

    fun tabTitle(itemId: String): String {
        if (selectedItemId == itemId && editorDraft.itemId == itemId) {
            if (editorDraft.isLocked) {
                return "Locked Item"
            }
            return editorDraft.title.trim().ifEmpty { "Untitled" }
        }
        val secondary = secondaryPaneDetail
        if (secondaryPaneItemId == itemId && secondary != null && secondary.item.id == itemId) {
            if (secondary.item.decryptionLocked) {
                return "Locked Item"
            }
            return secondary.item.title.trim().ifEmpty { "Untitled" }
        }
        val listItem = items.firstOrNull { it.id == itemId }
        if (listItem != null) {
            if (listItem.encryptionMode == FfiEncryptionMode.E2EE_V1 && !vaultUnlocked) {
                return "Locked Item"
            }
            return listItem.title.trim().ifEmpty { "Untitled" }
        }
        val cachedTitle = tabTitlesByItemId[itemId]
        if (cachedTitle != null) {
            return cachedTitle.trim().ifEmpty { "Untitled" }
        }
        return if (!vaultUnlocked) "Locked Item" else "Untitled"
    }
}

class TypicaWorkspaceState(
    private val repository: TypicaRepository,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val watchExecutor: (suspend (ULong?, ULong?, Boolean) -> FfiWatchReport)? = null,
    private val aiGlobalPolicyFetchExecutor: (suspend () -> FfiAiGlobalPolicy)? = null,
    private val aiGlobalPolicyUpdateExecutor: (suspend (Boolean, ULong?) -> FfiAiGlobalPolicy)? = null,
    private val remoteConfigFetchExecutor: (suspend (String) -> FfiConfigEntry?)? = null,
    private val remoteConfigPutExecutor: (suspend (String, String, ULong?) -> FfiConfigEntry)? = null,
    private val revisionsLoader: (suspend (String) -> List<FfiItemRevision>)? = null,
    private val exportItemExecutor: (suspend (String, ExportFormat) -> ExportedItem)? = null,
) : AutoCloseable {

    private val _uiState = MutableStateFlow(WorkspaceUiState())
    val uiState: StateFlow<WorkspaceUiState> = _uiState.asStateFlow()
    private val syncSupervisor = SupervisorJob()
    private val stateScope = CoroutineScope(syncSupervisor + ioDispatcher)
    private val isClosed = AtomicBoolean(false)
    private val vaultRotationInProgress = AtomicBoolean(false)
    private val activeSyncJob = AtomicReference<Job?>(null)
    private val activeWatchJob = AtomicReference<Job?>(null)
    private val activeSearchJob = AtomicReference<Job?>(null)
    private val activeGraphJob = AtomicReference<Job?>(null)
    private val activeItemResolutionJob = AtomicReference<Job?>(null)
    private val activeAiStatusJob = AtomicReference<Job?>(null)
    private val activeAiReindexJob = AtomicReference<Job?>(null)
    private val activeAiGlobalPolicyReadJob = AtomicReference<Job?>(null)
    private val activeAiGlobalPolicyWriteJob = AtomicReference<Job?>(null)
    private val activeConfigReadJob = AtomicReference<Job?>(null)
    private val activeConfigWriteJob = AtomicReference<Job?>(null)
    private val activeKeymapReadJob = AtomicReference<Job?>(null)
    private val activeKeymapWriteJob = AtomicReference<Job?>(null)
    private val activeRevisionsJob = AtomicReference<Job?>(null)
    private val activeExportJob = AtomicReference<Job?>(null)
    private val searchGeneration = AtomicLong(0L)
    private val graphGeneration = AtomicLong(0L)
    private val itemSelectionGeneration = AtomicLong(0L)
    private val revisionsGeneration = AtomicLong(0L)
    private val exportGeneration = AtomicLong(0L)
    private val exportWriteGeneration = AtomicLong(0L)
    private val aiStatusGeneration = AtomicLong(0L)
    private val aiReindexGeneration = AtomicLong(0L)
    private val aiGlobalPolicyReadGeneration = AtomicLong(0L)
    private val aiGlobalPolicyWriteGeneration = AtomicLong(0L)
    private val aiGlobalPolicyWriteStateVersion = AtomicLong(0L)
    private val configReadGeneration = AtomicLong(0L)
    private val configWriteGeneration = AtomicLong(0L)
    private val configWriteStateVersion = AtomicLong(0L)
    private val keymapReadGeneration = AtomicLong(0L)
    private val keymapWriteGeneration = AtomicLong(0L)
    private val keymapWriteStateVersion = AtomicLong(0L)
    private val syncEndpointEpoch = AtomicLong(0L)
    private val appLockEpoch = AtomicLong(0L)
    private val watchCycleMutex = Mutex()
    private val syncExecutionLock = Any()
    private val editorDraftLock = Any()
    private val keymapBridgesLock = Any()
    private val keymapApprovalLock = Any()
    private val boundKeymapBridges = linkedSetOf<AndroidKeymapBridge>()
    private val detailSyncCounter = AtomicLong(0L)
    private val editorPendingEditCounter = AtomicLong(0L)
    private var configuredSyncEndpointKey: String? = null
    private var lastConfiguredSyncEndpointKey: String? = null
    private var hasAuthenticatedPinGateThisSession: Boolean = false
    private var lockedSnapshot: FfiColdStartSnapshot? = null
    private var pendingUnsavedDraftBeforeLock: EditorDraftState? = null
    private var pendingLockSaveError: String? = null
    private var retainedPendingExportRequest: PendingExportRequest? = null
    private val activeExportWrites = linkedMapOf<ExportWriteKey, ActiveExportWrite>()
    private var completedSafExportRequest: PendingExportRequest? = null
    @Volatile
    internal var beforeRefreshStorageApplyHook: (() -> Unit)? = null

    private fun rejectIfVaultRotating(): Boolean {
        if (!vaultRotationInProgress.get()) {
            return false
        }
        _uiState.update { it.copy(lastError = VAULT_ROTATION_IN_PROGRESS_MESSAGE) }
        return true
    }

    private fun nextDetailSyncToken(): Long = detailSyncCounter.incrementAndGet()

    private fun nextEditorPendingEditToken(): Long = editorPendingEditCounter.incrementAndGet()

    fun supportsEditorFind(kind: FfiItemKind): Boolean = when (kind) {
        FfiItemKind.MARKDOWN,
        FfiItemKind.PLAINTEXT,
        FfiItemKind.JSON,
        FfiItemKind.JSONL,
        FfiItemKind.XML,
        FfiItemKind.HTML,
        FfiItemKind.LINK -> true
        FfiItemKind.IMAGE,
        FfiItemKind.AUDIO,
        FfiItemKind.VIDEO,
        FfiItemKind.FILE -> false
    }

    private fun supportsEditorMarkdownFormatting(kind: FfiItemKind): Boolean =
        kind == FfiItemKind.MARKDOWN || kind == FfiItemKind.PLAINTEXT

    private fun supportsEditorIndent(kind: FfiItemKind): Boolean = when (kind) {
        FfiItemKind.MARKDOWN,
        FfiItemKind.PLAINTEXT,
        FfiItemKind.JSON,
        FfiItemKind.JSONL,
        FfiItemKind.XML,
        FfiItemKind.HTML -> true
        FfiItemKind.LINK,
        FfiItemKind.IMAGE,
        FfiItemKind.AUDIO,
        FfiItemKind.VIDEO,
        FfiItemKind.FILE -> false
    }

    private fun ensureAppCommands(base: List<FfiCommandDescriptor>): List<FfiCommandDescriptor> {
        val existingIds = base.mapTo(mutableSetOf()) { it.id }
        val additions = mutableListOf<FfiCommandDescriptor>()
        if ("app.auth" !in existingIds) {
            additions.add(
                FfiCommandDescriptor(
                    id = "app.auth",
                    title = "Open Auth & Privacy Vault",
                    category = "app",
                )
            )
        }
        if ("app.lock_app" !in existingIds) {
            additions.add(
                FfiCommandDescriptor(
                    id = "app.lock_app",
                    title = "Lock Workspace",
                    category = "app",
                )
            )
        }
        return if (additions.isEmpty()) base else base + additions
    }

    fun bootstrapColdStart(recentLimit: UInt = 50u) {
        synchronized(editorDraftLock) {
            val loaded = repository.loadColdStartSnapshot(recentLimit)
            val snap = loaded.snapshot
            val presets = repository.listThemePresets()
            val resolvedActiveTheme = repository.resolveConfiguredActiveTheme(snap.theme)
            val customThemes = runCatching { repository.loadCustomThemes() }.getOrDefault(emptyList())
            val commands = ensureAppCommands(repository.listCommands())
            val shouldLock = snap.pinConfigured && (_uiState.value.isAppLocked || !hasAuthenticatedPinGateThisSession)
            val failedAttempts = repository.pinFailedAttempts()
            val lockoutRemaining = repository.pinLockoutRemainingSeconds()

            if (shouldLock) {
                appLockEpoch.incrementAndGet()
                repository.invalidateInFlightConfigOperations()
                cancelRemoteItemResolution()
                cancelRevisionsLoad()
                cancelExportPreparation()
                exportWriteGeneration.incrementAndGet()
                completedSafExportRequest = null
                cancelAiOperations()
                cancelConfigAndAiPolicyOperations(resetPolicyToDefault = true)
                lockedSnapshot = snap
                val redactedDraft = EditorDraftState(detailSyncToken = nextDetailSyncToken())
                _uiState.update { current ->
                    current.copy(
                        folders = emptyList(),
                        tags = emptyList(),
                        items = emptyList(),
                        deletedFolders = emptyList(),
                        deletedTags = emptyList(),
                        selectedFolderId = null,
                        selectedTagName = null,
                        pinnedOnly = false,
                        trashOnly = false,
                        selectedKindFilter = null,
                        selectedItemId = null,
                        selectedItemDetail = null,
                        selectedRevisions = emptyList(),
                        isLoadingRevisions = false,
                        isRestoringRevision = false,
                        revisionError = null,
                        editorDraft = redactedDraft,
                        searchQuery = "",
                        searchHits = emptyList(),
                        remoteSearchHits = emptyMap(),
                        searchModeUsed = null,
                        searchDegraded = false,
                        searchFellBackToLocal = false,
                        searchTotal = 0uL,
                        isSearchingRemote = false,
                        isOpeningRemoteItem = false,
                        searchStatusMessage = null,
                        isGraphVisible = false,
                        graphIncludeVault = false,
                        rawGraphSnapshot = null,
                        graphSnapshot = FfiGraphSnapshot(emptyList(), emptyList()),
                        selectedGraphNodeId = null,
                        isGraphLoading = false,
                        graphFellBackToLocal = false,
                        graphFallbackReason = null,
                        graphError = null,
                        aiIndexStatus = null,
                        lastAiReindexResult = null,
                        isAiStatusLoading = false,
                        isAiReindexing = false,
                        aiExcludedByVault = false,
                        aiStatusOfflineFallback = false,
                        aiStatusMessage = null,
                        aiGlobalPolicy = defaultAiGlobalPolicy(),
                        aiGlobalPolicyIsCachedFallback = false,
                        isLoadingAiGlobalPolicy = false,
                        isUpdatingAiGlobalPolicy = false,
                        aiGlobalPolicyMessage = null,
                        aiGlobalPolicyError = null,
                        aiGlobalPolicyConflict = null,
                        cachedConfigs = emptyList(),
                        inspectedConfigEntry = null,
                        inspectedConfigIsCachedFallback = false,
                        isLoadingConfig = false,
                        isSavingConfig = false,
                        configStatusMessage = null,
                        configError = null,
                        configConflict = null,
                        isConfigSheetVisible = false,
                        activeTheme = resolvedActiveTheme,
                        themePresets = presets,
                        customThemes = customThemes,
                        keymapMode = snap.keymapMode,
                        keymapModeEntry = null,
                        keymapOverridesJson = null,
                        keymapOverridesEntry = null,
                        pendingRemoteKeymapOverrides = null,
                        isActiveKeymapOverridesLocallyApproved = false,
                        keymapConfigIsCachedFallback = false,
                        isLoadingKeymapConfig = false,
                        isSavingKeymapConfig = false,
                        keymapConfigStatusMessage = null,
                        keymapConfigError = null,
                        keymapConfigConflict = null,
                        commands = commands,
                        isCommandPaletteVisible = false,
                        isThemeStudioVisible = false,
                        isAuthVisible = false,
                        isShareSheetVisible = false,
                        isExportSheetVisible = false,
                        isPreparingExport = false,
                        isWritingExport = false,
                        preparedExport = null,
                        exportStatusMessage = null,
                        exportError = null,
                        exportVaultLockedError = false,
                        pendingExportRequest = null,
                        isInspectorVisible = false,
                        isEditorFindVisible = false,
                        isEditorReplaceVisible = false,
                        editorFindPromptDirection = EditorFindDirection.FORWARD,
                        vimSearchDirection = EditorFindDirection.FORWARD,
                        editorFindMatchRanges = emptyList(),
                        editorFindActiveMatchIndex = null,
                        editorFindMatchCount = 0,
                        coldStartLatencyMs = loaded.elapsedMs,
                        outboxPending = snap.outboxPending,
                        lastSyncedSeq = snap.lastSyncedSeq,
                        vaultConfigured = snap.vaultConfigured,
                        vaultUnlocked = snap.vaultUnlocked,
                        pinConfigured = snap.pinConfigured,
                        isAppLocked = true,
                        pinFailedAttempts = failedAttempts,
                        pinLockoutRemainingSeconds = lockoutRemaining,
                        lastError = null,
                        navigationBackStack = emptyList(),
                        navigationForwardStack = emptyList(),
                        openTabItemIds = emptyList(),
                        tabTitlesByItemId = emptyMap(),
                        splitPaneOrientation = SplitPaneOrientation.NONE,
                        activeSplitPaneIndex = 0,
                        secondaryPaneItemId = null,
                        secondaryPaneDetail = null,
                        focusedPane = null,
                        isSearchFocused = false,
                    )
                }
                notifyKeymapBridges(FfiKeymapMode.DEFAULT, null, locallyApproved = false)
                return
            }

            lockedSnapshot = null
            val lastDetail = snap.lastOpenItem
            val initialDraft = draftFromDetail(lastDetail)
            val cachedConfigs = runCatching { repository.listCachedConfigs() }.getOrDefault(emptyList())
            val cachedPolicy = runCatching { repository.getCachedAiGlobalEnabled() }.getOrDefault(defaultAiGlobalPolicy())
            val resolvedKeymapMode = repository.resolveConfiguredKeymapMode(snap.keymapMode)
            val keymapModeEntry = runCatching { repository.getCachedConfig(TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY) }.getOrNull()
            val keymapOverridesEntry = resolveKeymapOverridesEntryForApproval()
            val evaluatedOverrides = evaluateKeymapOverridesEntry(keymapOverridesEntry, isLocalSave = false)
            val outboxPending = runCatching { repository.outboxPendingCount() }.getOrDefault(snap.outboxPending)
            _uiState.update { current ->
                val nextCompactRoute = if (current.layoutMode == AdaptiveLayoutMode.COMPACT && lastDetail != null) {
                    CompactRoute.EDITOR
                } else {
                    current.compactRoute
                }
                val nextSidebarVisible = if (current.layoutMode == AdaptiveLayoutMode.MEDIUM && lastDetail != null) {
                    false
                } else {
                    current.isSidebarVisible
                }
                current.copy(
                    folders = snap.folders,
                    tags = snap.tags,
                    items = snap.recentItems,
                    deletedFolders = emptyList(),
                    deletedTags = emptyList(),
                    selectedItemId = snap.lastOpenItemId,
                    selectedItemDetail = lastDetail,
                    selectedRevisions = emptyList(),
                    isLoadingRevisions = lastDetail != null,
                    isRestoringRevision = false,
                    revisionError = null,
                    editorDraft = initialDraft,
                    aiGlobalPolicy = cachedPolicy,
                    aiGlobalPolicyIsCachedFallback = false,
                    cachedConfigs = cachedConfigs,
                    activeTheme = resolvedActiveTheme,
                    themePresets = presets,
                    customThemes = customThemes,
                    keymapMode = resolvedKeymapMode,
                    keymapModeEntry = keymapModeEntry,
                    keymapOverridesJson = evaluatedOverrides.activeOverridesJson,
                    keymapOverridesEntry = keymapOverridesEntry,
                    pendingRemoteKeymapOverrides = evaluatedOverrides.pendingRemote,
                    isActiveKeymapOverridesLocallyApproved = evaluatedOverrides.isLocallyApproved,
                    keymapConfigIsCachedFallback = false,
                    commands = commands,
                    pendingExportRequest = retainedPendingExportRequest,
                    isSidebarVisible = nextSidebarVisible,
                    coldStartLatencyMs = loaded.elapsedMs,
                    outboxPending = outboxPending,
                    lastSyncedSeq = snap.lastSyncedSeq,
                    vaultConfigured = snap.vaultConfigured,
                    vaultUnlocked = snap.vaultUnlocked,
                    pinConfigured = snap.pinConfigured,
                    isAppLocked = false,
                    pinFailedAttempts = failedAttempts,
                    pinLockoutRemainingSeconds = lockoutRemaining,
                    compactRoute = nextCompactRoute,
                    lastError = null,
                    navigationBackStack = emptyList(),
                    navigationForwardStack = emptyList(),
                    openTabItemIds = if (lastDetail != null) listOf(lastDetail.item.id) else emptyList(),
                    tabTitlesByItemId = if (lastDetail != null && !lastDetail.item.decryptionLocked) {
                        mapOf(lastDetail.item.id to lastDetail.item.title)
                    } else {
                        emptyMap()
                    },
                    splitPaneOrientation = SplitPaneOrientation.NONE,
                    activeSplitPaneIndex = 0,
                    secondaryPaneItemId = null,
                    secondaryPaneDetail = null,
                    focusedPane = null,
                )
            }
            notifyKeymapBridges(
                resolvedKeymapMode,
                evaluatedOverrides.activeOverridesJson,
                locallyApproved = evaluatedOverrides.isLocallyApproved,
            )
            if (lastDetail != null) {
                launchRevisionsLoad(lastDetail.item.id)
            } else {
                cancelRevisionsLoad()
            }
        }
    }

    fun updateWindowGeometry(geometry: WindowGeometry) {
        _uiState.update { current ->
            val nextMode = AdaptiveLayoutResolver.resolve(geometry)
            val resolvedCompactRoute = AdaptiveLayoutResolver.resolveCompactRoute(
                previousMode = current.layoutMode,
                nextMode = nextMode,
                currentRoute = current.compactRoute,
                selectedItemId = current.selectedItemId,
                selectedFolderId = current.selectedFolderId,
            )
            val nextCompactRoute = if (nextMode == AdaptiveLayoutMode.COMPACT && current.isGraphVisible) {
                CompactRoute.GRAPH
            } else {
                resolvedCompactRoute
            }
            val nextSidebarVisible = if (
                current.layoutMode != AdaptiveLayoutMode.MEDIUM &&
                nextMode == AdaptiveLayoutMode.MEDIUM &&
                current.selectedItemId != null
            ) {
                false
            } else {
                current.isSidebarVisible
            }
            current.copy(
                windowGeometry = geometry,
                layoutMode = nextMode,
                compactRoute = nextCompactRoute,
                isSidebarVisible = nextSidebarVisible,
            )
        }
    }

    fun navigateCompact(route: CompactRoute) {
        if (_uiState.value.isAppLocked) {
            return
        }
        _uiState.update {
            it.copy(
                compactRoute = route,
                isGraphVisible = route == CompactRoute.GRAPH,
            )
        }
    }

    fun selectFolder(folderId: String?) {
        if (_uiState.value.isAppLocked) {
            return
        }
        applyScopeFilter(
            folderId = folderId,
            tagName = null,
            pinnedOnly = false,
            trashOnly = false,
            kind = _uiState.value.selectedKindFilter,
            navigateToListOnCompact = true,
        )
    }

    fun selectTag(tagName: String?) {
        if (_uiState.value.isAppLocked) {
            return
        }
        applyScopeFilter(
            folderId = null,
            tagName = tagName,
            pinnedOnly = false,
            trashOnly = false,
            kind = _uiState.value.selectedKindFilter,
            navigateToListOnCompact = true,
        )
    }

    fun selectPinnedOnly() {
        if (_uiState.value.isAppLocked) {
            return
        }
        applyScopeFilter(
            folderId = null,
            tagName = null,
            pinnedOnly = true,
            trashOnly = false,
            kind = _uiState.value.selectedKindFilter,
            navigateToListOnCompact = true,
        )
    }

    fun selectTrash() {
        if (_uiState.value.isAppLocked) {
            return
        }
        activeSearchJob.getAndSet(null)?.cancel()
        searchGeneration.incrementAndGet()
        _uiState.update {
            it.copy(
                searchQuery = "",
                searchHits = emptyList(),
                remoteSearchHits = emptyMap(),
                searchModeUsed = null,
                searchDegraded = false,
                searchFellBackToLocal = false,
                searchTotal = 0uL,
                isSearchingRemote = false,
                searchStatusMessage = null,
            )
        }
        applyScopeFilter(
            folderId = null,
            tagName = null,
            pinnedOnly = false,
            trashOnly = true,
            kind = _uiState.value.selectedKindFilter,
            navigateToListOnCompact = true,
        )
    }

    fun selectKindFilter(kind: FfiItemKind?) {
        if (_uiState.value.isAppLocked) {
            return
        }
        val current = _uiState.value
        applyScopeFilter(
            folderId = current.selectedFolderId,
            tagName = current.selectedTagName,
            pinnedOnly = current.pinnedOnly,
            trashOnly = current.trashOnly,
            kind = kind,
            navigateToListOnCompact = false,
        )
    }

    fun selectItem(itemId: String?) {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return
            }
            if (itemId == _uiState.value.selectedItemId) {
                cancelRemoteItemResolution()
                _uiState.update { current ->
                    val currentDetail = current.selectedItemDetail
                    val nextOpenTabs = if (itemId != null && itemId !in current.openTabItemIds) {
                        current.openTabItemIds + itemId
                    } else {
                        current.openTabItemIds
                    }
                    val nextTabTitles = if (itemId != null && currentDetail != null && currentDetail.item.id == itemId && !currentDetail.item.decryptionLocked) {
                        current.tabTitlesByItemId + (itemId to currentDetail.item.title)
                    } else {
                        current.tabTitlesByItemId
                    }
                    val updated = current.copy(
                        isOpeningRemoteItem = false,
                        openTabItemIds = nextOpenTabs,
                        tabTitlesByItemId = nextTabTitles,
                    )
                    if (itemId != null) {
                        when (updated.layoutMode) {
                            AdaptiveLayoutMode.COMPACT -> updated.copy(compactRoute = CompactRoute.EDITOR)
                            AdaptiveLayoutMode.MEDIUM -> updated.copy(isSidebarVisible = false)
                            AdaptiveLayoutMode.EXPANDED -> updated
                        }
                    } else {
                        updated
                    }
                }
                return
            }
            if (!saveCurrentDraft()) {
                return
            }
            if (itemId == null) {
                cancelRemoteItemResolution()
                try {
                    applyOpenedItemDetail(null)
                } catch (err: Throwable) {
                    _uiState.update { it.copy(lastError = err.message ?: "Failed to open item") }
                }
                return
            }
            try {
                val detail = repository.getItem(itemId)
                if (detail != null) {
                    cancelRemoteItemResolution()
                    applyOpenedItemDetail(detail)
                    return
                }
                if (!_uiState.value.syncConfigured) {
                    cancelRemoteItemResolution()
                    _uiState.update {
                        it.copy(
                            isOpeningRemoteItem = false,
                            lastError = "Remote item is not synced locally. Connect sync to download it before opening.",
                        )
                    }
                    return
                }
                val gen = cancelRemoteItemResolution()
                _uiState.update { it.copy(isOpeningRemoteItem = true, lastError = null) }
                val job = stateScope.launch {
                    resolveRemoteItemInternal(itemId, gen)
                }
                job.invokeOnCompletion {
                    activeItemResolutionJob.compareAndSet(job, null)
                }
                if (!activeItemResolutionJob.compareAndSet(null, job)) {
                    job.cancel()
                } else if (job.isCompleted || itemSelectionGeneration.get() != gen) {
                    activeItemResolutionJob.compareAndSet(job, null)
                    if (itemSelectionGeneration.get() != gen) {
                        job.cancel()
                    }
                }
            } catch (err: Throwable) {
                _uiState.update {
                    it.copy(
                        isOpeningRemoteItem = false,
                        lastError = err.message ?: "Failed to open item",
                    )
                }
            }
        }
    }

    suspend fun selectItemNow(itemId: String?): Boolean {
        val earlyResult: Boolean? = synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return@synchronized false
            }
            if (itemId == _uiState.value.selectedItemId) {
                cancelRemoteItemResolution()
                _uiState.update { current ->
                    val currentDetail = current.selectedItemDetail
                    val nextOpenTabs = if (itemId != null && itemId !in current.openTabItemIds) {
                        current.openTabItemIds + itemId
                    } else {
                        current.openTabItemIds
                    }
                    val nextTabTitles = if (itemId != null && currentDetail != null && currentDetail.item.id == itemId && !currentDetail.item.decryptionLocked) {
                        current.tabTitlesByItemId + (itemId to currentDetail.item.title)
                    } else {
                        current.tabTitlesByItemId
                    }
                    val updated = current.copy(
                        isOpeningRemoteItem = false,
                        openTabItemIds = nextOpenTabs,
                        tabTitlesByItemId = nextTabTitles,
                    )
                    if (itemId != null) {
                        when (updated.layoutMode) {
                            AdaptiveLayoutMode.COMPACT -> updated.copy(compactRoute = CompactRoute.EDITOR)
                            AdaptiveLayoutMode.MEDIUM -> updated.copy(isSidebarVisible = false)
                            AdaptiveLayoutMode.EXPANDED -> updated
                        }
                    } else {
                        updated
                    }
                }
                return@synchronized true
            }
            if (!saveCurrentDraft()) {
                return@synchronized false
            }
            if (itemId == null) {
                cancelRemoteItemResolution()
                return@synchronized try {
                    applyOpenedItemDetail(null)
                } catch (err: Throwable) {
                    _uiState.update { it.copy(lastError = err.message ?: "Failed to open item") }
                    false
                }
            }
            null
        }
        if (earlyResult != null) {
            return earlyResult
        }
        val targetId = itemId ?: return false
        val localItem = try {
            withContext(ioDispatcher) {
                repository.getItem(targetId)
            }
        } catch (err: Throwable) {
            _uiState.update {
                it.copy(
                    isOpeningRemoteItem = false,
                    lastError = err.message ?: "Failed to open item",
                )
            }
            return false
        }
        if (localItem != null) {
            return synchronized(editorDraftLock) {
                if (isClosed.get() || _uiState.value.isAppLocked) {
                    return@synchronized false
                }
                if (!saveCurrentDraft()) {
                    return@synchronized false
                }
                cancelRemoteItemResolution()
                try {
                    applyOpenedItemDetail(localItem)
                } catch (err: Throwable) {
                    _uiState.update { it.copy(lastError = err.message ?: "Failed to open item") }
                    false
                }
            }
        }
        if (!_uiState.value.syncConfigured) {
            cancelRemoteItemResolution()
            _uiState.update {
                it.copy(
                    isOpeningRemoteItem = false,
                    lastError = "Remote item is not synced locally. Connect sync to download it before opening.",
                )
            }
            return false
        }
        val gen = cancelRemoteItemResolution()
        _uiState.update { it.copy(isOpeningRemoteItem = true, lastError = null) }
        return withContext(ioDispatcher) {
            resolveRemoteItemInternal(targetId, gen)
        }
    }

    private fun applyOpenedItemDetail(
        detail: FfiItemDetail?,
        expectedGeneration: Long? = null,
        clearPendingExport: Boolean = true,
        recordHistory: Boolean = true,
        overrideBackStack: List<String>? = null,
        overrideForwardStack: List<String>? = null,
    ): Boolean {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return false
            }
            if (expectedGeneration != null && itemSelectionGeneration.get() != expectedGeneration) {
                return false
            }
            val nextDraft = draftFromDetail(detail)
            val isVaultExcluded = detail != null && isDetailVaultExcluded(detail)
            val switchingItem = detail?.item?.id != _uiState.value.selectedItemId
            val shouldClearPendingExport = clearPendingExport && switchingItem
            if (shouldClearPendingExport) {
                retainedPendingExportRequest = null
            }
            cancelExportPreparation()
            cancelAiOperations()
            var applied = false
            var shouldFetchAi = false
            _uiState.update { current ->
                if (expectedGeneration != null && itemSelectionGeneration.get() != expectedGeneration) {
                    applied = false
                    shouldFetchAi = false
                    return@update current
                }
                applied = true
                val previousItemId = current.selectedItemId
                val nextItemId = detail?.item?.id
                val nextBackStack = overrideBackStack ?: if (recordHistory && previousItemId != nextItemId) {
                    if (previousItemId != null && current.navigationBackStack.lastOrNull() != previousItemId) {
                        current.navigationBackStack + previousItemId
                    } else {
                        current.navigationBackStack
                    }
                } else {
                    current.navigationBackStack
                }
                val nextForwardStack = overrideForwardStack ?: if (recordHistory && previousItemId != nextItemId) {
                    emptyList()
                } else {
                    current.navigationForwardStack
                }
                val nextRoute = if (current.layoutMode == AdaptiveLayoutMode.COMPACT && detail != null) {
                    CompactRoute.EDITOR
                } else {
                    current.compactRoute
                }
                val nextSidebarVisible = if (current.layoutMode == AdaptiveLayoutMode.MEDIUM && detail != null) {
                    false
                } else {
                    current.isSidebarVisible
                }
                val nextOpenTabs = if (nextItemId != null && nextItemId !in current.openTabItemIds) {
                    current.openTabItemIds + nextItemId
                } else {
                    current.openTabItemIds
                }
                val nextTabTitles = when {
                    nextItemId == null || detail == null -> current.tabTitlesByItemId
                    detail.item.decryptionLocked -> current.tabTitlesByItemId - nextItemId
                    else -> current.tabTitlesByItemId + (nextItemId to detail.item.title)
                }
                shouldFetchAi = current.isInspectorVisible && detail != null && !isVaultExcluded && current.syncConfigured
                current.copy(
                    selectedItemId = nextItemId,
                    selectedItemDetail = detail,
                    selectedRevisions = emptyList(),
                    isLoadingRevisions = detail != null,
                    isRestoringRevision = false,
                    revisionError = null,
                    editorDraft = nextDraft,
                    compactRoute = nextRoute,
                    isGraphVisible = if (current.layoutMode == AdaptiveLayoutMode.COMPACT && detail != null) false else current.isGraphVisible,
                    isSidebarVisible = nextSidebarVisible,
                    isShareSheetVisible = false,
                    isExportSheetVisible = false,
                    isPreparingExport = false,
                    isWritingExport = false,
                    preparedExport = null,
                    exportStatusMessage = null,
                    exportError = null,
                    exportVaultLockedError = false,
                    pendingExportRequest = if (shouldClearPendingExport) null else current.pendingExportRequest,
                    isEditorFindVisible = if (detail == null || switchingItem) false else current.isEditorFindVisible,
                    isEditorReplaceVisible = if (detail == null || switchingItem) false else current.isEditorReplaceVisible,
                    editorFindPromptDirection = if (detail == null || switchingItem) {
                        EditorFindDirection.FORWARD
                    } else {
                        current.editorFindPromptDirection
                    },
                    editorFindMatchRanges = if (detail == null || switchingItem) emptyList() else current.editorFindMatchRanges,
                    editorFindActiveMatchIndex = if (detail == null || switchingItem) null else current.editorFindActiveMatchIndex,
                    editorFindMatchCount = if (detail == null || switchingItem) 0 else current.editorFindMatchCount,
                    isOpeningRemoteItem = false,
                    aiIndexStatus = null,
                    lastAiReindexResult = null,
                    isAiStatusLoading = shouldFetchAi,
                    isAiReindexing = false,
                    aiExcludedByVault = isVaultExcluded,
                    aiStatusOfflineFallback = current.isInspectorVisible && detail != null && !isVaultExcluded && !current.syncConfigured,
                    aiStatusMessage = when {
                        detail == null -> null
                        isVaultExcluded -> "Privacy Vault (e2ee_v1) items are strictly excluded from AI indexing."
                        current.isInspectorVisible && !current.syncConfigured -> "Offline: connect sync to load AI index status."
                        else -> null
                    },
                    lastError = null,
                    navigationBackStack = nextBackStack,
                    navigationForwardStack = nextForwardStack,
                    openTabItemIds = nextOpenTabs,
                    tabTitlesByItemId = nextTabTitles,
                )
            }
            if (!applied) {
                return false
            }
            repository.setLastOpenItemId(detail?.item?.id)
            if (detail != null) {
                launchRevisionsLoad(detail.item.id)
            } else {
                cancelRevisionsLoad()
            }
            if (shouldFetchAi && detail != null) {
                launchAiStatusFetch(detail.item.id)
            }
            return true
        }
    }

    private fun resolveRemoteItemInternal(itemId: String, gen: Long): Boolean {
        return try {
            val report = pullRemoteAndRefreshStorageLocked()
            if (report == null || isClosed.get() || _uiState.value.isAppLocked || itemSelectionGeneration.get() != gen) {
                if (!isClosed.get() && itemSelectionGeneration.get() == gen) {
                    _uiState.update { it.copy(isOpeningRemoteItem = false) }
                }
                return false
            }
            val syncedItem = repository.getItem(itemId)
            if (syncedItem != null) {
                synchronized(editorDraftLock) {
                    if (isClosed.get() || _uiState.value.isAppLocked || itemSelectionGeneration.get() != gen) {
                        if (!isClosed.get() && itemSelectionGeneration.get() == gen) {
                            _uiState.update { it.copy(isOpeningRemoteItem = false) }
                        }
                        return@synchronized false
                    }
                    if (!saveCurrentDraft()) {
                        _uiState.update { it.copy(isOpeningRemoteItem = false) }
                        return@synchronized false
                    }
                    applyOpenedItemDetail(syncedItem, expectedGeneration = gen)
                }
            } else {
                if (!isClosed.get() && !_uiState.value.isAppLocked && itemSelectionGeneration.get() == gen) {
                    _uiState.update {
                        it.copy(
                            isOpeningRemoteItem = false,
                            lastError = "Remote item '$itemId' is not available locally after sync (seq ${report.lastSyncedSeq}).",
                        )
                    }
                }
                false
            }
        } catch (err: CancellationException) {
            if (!isClosed.get() && itemSelectionGeneration.get() == gen) {
                _uiState.update { it.copy(isOpeningRemoteItem = false) }
            }
            throw err
        } catch (err: Throwable) {
            if (!isClosed.get() && !_uiState.value.isAppLocked && itemSelectionGeneration.get() == gen) {
                _uiState.update {
                    it.copy(
                        isOpeningRemoteItem = false,
                        lastError = err.message ?: "Failed to sync remote item",
                    )
                }
            }
            false
        }
    }

    private fun cancelRemoteItemResolution(): Long {
        activeItemResolutionJob.getAndSet(null)?.cancel()
        return itemSelectionGeneration.incrementAndGet()
    }

    fun createFolder(name: String, parentId: String? = null, isVault: Boolean = false): FfiFolder? {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return null
            }
            if (rejectIfVaultRotating()) {
                return null
            }
            val trimmed = name.trim()
            if (trimmed.isEmpty()) {
                return null
            }
            return try {
                val created = repository.createFolder(trimmed, parentId, isVault)
                val folders = repository.listFolders()
                val outbox = repository.outboxPendingCount()
                _uiState.update {
                    it.copy(
                        folders = folders,
                        outboxPending = outbox,
                        lastError = null,
                    )
                }
                created
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = unwrapFfiErrorMessage(err)) }
                null
            }
        }
    }

    fun updateFolder(id: String, patch: FfiFolderPatch): FfiFolder? {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return null
            }
            if (rejectIfVaultRotating()) {
                return null
            }
            return try {
                val updated = repository.updateFolder(id, patch)
                val folders = repository.listFolders()
                val current = _uiState.value
                val refresh = refreshItemsAndModeAwareSearch(
                    folderId = current.selectedFolderId,
                    tagName = current.selectedTagName,
                    pinnedOnly = current.pinnedOnly,
                    trashOnly = current.trashOnly,
                    kind = current.selectedKindFilter,
                    searchQuery = current.searchQuery,
                    searchMode = current.searchMode,
                    currentHits = current.searchHits,
                )
                val deletedFolders = if (current.trashOnly) {
                    repository.listFolders(includeDeleted = true).filter { it.deletedAt != null }
                } else {
                    emptyList()
                }
                val refreshedDetail = current.selectedItemId?.let { runCatching { repository.getItem(it) }.getOrNull() }
                val outbox = repository.outboxPendingCount()
                _uiState.update { state ->
                    val preserveRemoteHits = refresh.shouldTriggerRemoteSearch &&
                        state.searchMode != SearchMode.LOCAL &&
                        state.searchQuery.isNotBlank()
                    val nextHits = if (preserveRemoteHits) state.searchHits else refresh.hits
                    state.copy(
                        folders = folders,
                        deletedFolders = deletedFolders,
                        items = refresh.items,
                        searchHits = nextHits,
                        searchTotal = if (!preserveRemoteHits && state.searchMode == SearchMode.LOCAL && state.searchQuery.isNotBlank()) {
                            nextHits.size.toULong()
                        } else {
                            state.searchTotal
                        },
                        isSearchingRemote = if (preserveRemoteHits) true else state.isSearchingRemote,
                        selectedItemDetail = refreshedDetail ?: state.selectedItemDetail,
                        aiExcludedByVault = if (refreshedDetail != null) isDetailVaultExcluded(refreshedDetail) else state.aiExcludedByVault,
                        outboxPending = outbox,
                        lastError = null,
                    )
                }
                if (current.isGraphVisible) {
                    refreshGraphViewAfterMutation()
                }
                if (refresh.shouldTriggerRemoteSearch) {
                    launchSearch()
                }
                updated
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = unwrapFfiErrorMessage(err)) }
                null
            }
        }
    }

    fun deleteFolder(id: String, permanent: Boolean = false): Boolean {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return false
            }
            if (rejectIfVaultRotating()) {
                return false
            }
            return try {
                repository.deleteFolder(id, permanent)
                val folders = repository.listFolders()
                val current = _uiState.value
                val nextFolderId = if (current.selectedFolderId == id) null else current.selectedFolderId
                val refresh = refreshItemsAndModeAwareSearch(
                    folderId = nextFolderId,
                    tagName = current.selectedTagName,
                    pinnedOnly = current.pinnedOnly,
                    trashOnly = current.trashOnly,
                    kind = current.selectedKindFilter,
                    searchQuery = current.searchQuery,
                    searchMode = current.searchMode,
                    currentHits = current.searchHits,
                )
                val deletedFolders = if (current.trashOnly) {
                    repository.listFolders(includeDeleted = true).filter { it.deletedAt != null }
                } else {
                    emptyList()
                }
                val refreshedDetail = current.selectedItemId?.let { runCatching { repository.getItem(it) }.getOrNull() }
                val outbox = repository.outboxPendingCount()
                _uiState.update { state ->
                    val preserveRemoteHits = refresh.shouldTriggerRemoteSearch &&
                        state.searchMode != SearchMode.LOCAL &&
                        state.searchQuery.isNotBlank()
                    val nextHits = if (preserveRemoteHits) state.searchHits else refresh.hits
                    state.copy(
                        folders = folders,
                        deletedFolders = deletedFolders,
                        selectedFolderId = nextFolderId,
                        items = refresh.items,
                        searchHits = nextHits,
                        searchTotal = if (!preserveRemoteHits && state.searchMode == SearchMode.LOCAL && state.searchQuery.isNotBlank()) {
                            nextHits.size.toULong()
                        } else {
                            state.searchTotal
                        },
                        isSearchingRemote = if (preserveRemoteHits) true else state.isSearchingRemote,
                        selectedItemDetail = refreshedDetail,
                        outboxPending = outbox,
                        lastError = null,
                    )
                }
                if (current.isGraphVisible) {
                    refreshGraphViewAfterMutation()
                }
                if (refresh.shouldTriggerRemoteSearch) {
                    launchSearch()
                }
                true
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = unwrapFfiErrorMessage(err)) }
                false
            }
        }
    }

    fun descendantFolderIds(folderId: String): Set<String> {
        val folders = _uiState.value.folders
        val visited = linkedSetOf(folderId)
        val queue = ArrayDeque<String>()
        queue.addLast(folderId)
        while (queue.isNotEmpty()) {
            val currentId = queue.removeFirst()
            for (folder in folders) {
                if (folder.parentId == currentId && visited.add(folder.id)) {
                    queue.addLast(folder.id)
                }
            }
        }
        return visited
    }

    fun validParentFolders(forFolderId: String): List<FfiFolder> {
        val excluded = descendantFolderIds(forFolderId)
        return _uiState.value.folders.filterNot { it.id in excluded }
    }

    fun createTag(name: String, color: String? = null): FfiTag? {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return null
            }
            if (rejectIfVaultRotating()) {
                return null
            }
            val trimmed = name.trim()
            if (trimmed.isEmpty()) {
                return null
            }
            val trimmedColor = color?.trim()?.takeIf { it.isNotEmpty() }
            return try {
                val created = repository.createTag(trimmed, trimmedColor)
                val refreshedTags = repository.listTags()
                val outbox = repository.outboxPendingCount()
                _uiState.update {
                    it.copy(
                        tags = refreshedTags,
                        outboxPending = outbox,
                        lastError = null,
                    )
                }
                created
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = unwrapFfiErrorMessage(err)) }
                null
            }
        }
    }

    fun deleteTag(id: String, permanent: Boolean = false): Boolean {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return false
            }
            if (rejectIfVaultRotating()) {
                return false
            }
            return try {
                val current = _uiState.value
                val targetName = current.tags.firstOrNull { it.id == id }?.name
                    ?: current.deletedTags.firstOrNull { it.id == id }?.name
                repository.deleteTag(id, permanent)
                val refreshedTags = repository.listTags()
                val nextTagName = if (targetName != null && current.selectedTagName == targetName) {
                    null
                } else {
                    current.selectedTagName
                }
                val refresh = refreshItemsAndModeAwareSearch(
                    folderId = current.selectedFolderId,
                    tagName = nextTagName,
                    pinnedOnly = current.pinnedOnly,
                    trashOnly = current.trashOnly,
                    kind = current.selectedKindFilter,
                    searchQuery = current.searchQuery,
                    searchMode = current.searchMode,
                    currentHits = current.searchHits,
                )
                val deletedTags = if (current.trashOnly) {
                    repository.listTags(includeDeleted = true).filter { it.deletedAt != null }
                } else {
                    emptyList()
                }
                val refreshedDetail = current.selectedItemId?.let { runCatching { repository.getItem(it) }.getOrNull() }
                val outbox = repository.outboxPendingCount()
                _uiState.update { state ->
                    val preserveRemoteHits = refresh.shouldTriggerRemoteSearch &&
                        state.searchMode != SearchMode.LOCAL &&
                        state.searchQuery.isNotBlank()
                    val nextHits = if (preserveRemoteHits) state.searchHits else refresh.hits
                    state.copy(
                        tags = refreshedTags,
                        deletedTags = deletedTags,
                        selectedTagName = nextTagName,
                        items = refresh.items,
                        searchHits = nextHits,
                        searchTotal = if (!preserveRemoteHits && state.searchMode == SearchMode.LOCAL && state.searchQuery.isNotBlank()) {
                            nextHits.size.toULong()
                        } else {
                            state.searchTotal
                        },
                        isSearchingRemote = if (preserveRemoteHits) true else state.isSearchingRemote,
                        selectedItemDetail = refreshedDetail,
                        outboxPending = outbox,
                        lastError = null,
                    )
                }
                if (refresh.shouldTriggerRemoteSearch) {
                    launchSearch()
                }
                true
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = unwrapFfiErrorMessage(err)) }
                false
            }
        }
    }

    fun createNote(
        title: String = "Untitled Note",
        content: String = "",
        kind: FfiItemKind = FfiItemKind.MARKDOWN,
        folderId: String? = _uiState.value.selectedFolderId,
        tagNames: List<String> = emptyList(),
        pinned: Boolean = false,
        encrypt: Boolean = false,
    ): FfiItemDetail? {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return null
            }
            if (rejectIfVaultRotating()) {
                return null
            }
            if (!saveCurrentDraft()) {
                return null
            }
            return try {
                val created = repository.createItem(
                    title = title,
                    content = content,
                    kind = kind,
                    folderId = folderId,
                    tagNames = tagNames,
                    pinned = pinned,
                    encrypt = encrypt,
                )
                repository.setLastOpenItemId(created.item.id)
                val current = _uiState.value
                val nextTrashOnly = false
                val refresh = refreshItemsAndModeAwareSearch(
                    folderId = current.selectedFolderId,
                    tagName = current.selectedTagName,
                    pinnedOnly = current.pinnedOnly,
                    trashOnly = nextTrashOnly,
                    kind = current.selectedKindFilter,
                    searchQuery = current.searchQuery,
                    searchMode = current.searchMode,
                    currentHits = current.searchHits,
                )
                val refreshedTags = repository.listTags()
                val outbox = repository.outboxPendingCount()
                val nextDraft = draftFromDetail(created)
                _uiState.update { state ->
                    val preserveRemoteHits = refresh.shouldTriggerRemoteSearch &&
                        state.searchMode != SearchMode.LOCAL &&
                        state.searchQuery.isNotBlank()
                    val nextHits = if (preserveRemoteHits) state.searchHits else refresh.hits
                    val nextRoute = if (state.layoutMode == AdaptiveLayoutMode.COMPACT) {
                        CompactRoute.EDITOR
                    } else {
                        state.compactRoute
                    }
                    val nextSidebarVisible = if (state.layoutMode == AdaptiveLayoutMode.MEDIUM) {
                        false
                    } else {
                        state.isSidebarVisible
                    }
                    val isVaultExcluded = isDetailVaultExcluded(created)
                    val previousItemId = state.selectedItemId
                    val nextBackStack = if (previousItemId != null &&
                        previousItemId != created.item.id &&
                        state.navigationBackStack.lastOrNull() != previousItemId
                    ) {
                        state.navigationBackStack + previousItemId
                    } else {
                        state.navigationBackStack
                    }
                    retainedPendingExportRequest = null
                    cancelRemoteItemResolution()
                    cancelExportPreparation()
                    cancelAiOperations()
                    state.copy(
                        items = refresh.items,
                        deletedFolders = emptyList(),
                        deletedTags = emptyList(),
                        trashOnly = false,
                        searchHits = nextHits,
                        searchTotal = if (!preserveRemoteHits && state.searchMode == SearchMode.LOCAL && state.searchQuery.isNotBlank()) {
                            nextHits.size.toULong()
                        } else {
                            state.searchTotal
                        },
                        isSearchingRemote = if (preserveRemoteHits) true else state.isSearchingRemote,
                        isOpeningRemoteItem = false,
                        tags = refreshedTags,
                        selectedItemId = created.item.id,
                        selectedItemDetail = created,
                        selectedRevisions = emptyList(),
                        isLoadingRevisions = true,
                        isRestoringRevision = false,
                        revisionError = null,
                        editorDraft = nextDraft,
                        outboxPending = outbox,
                        compactRoute = nextRoute,
                        isGraphVisible = if (state.layoutMode == AdaptiveLayoutMode.COMPACT) false else state.isGraphVisible,
                        isSidebarVisible = nextSidebarVisible,
                        isShareSheetVisible = false,
                        isExportSheetVisible = false,
                        isPreparingExport = false,
                        isWritingExport = false,
                        preparedExport = null,
                        exportStatusMessage = null,
                        exportError = null,
                        exportVaultLockedError = false,
                        pendingExportRequest = null,
                        aiIndexStatus = null,
                        lastAiReindexResult = null,
                        isAiStatusLoading = false,
                        isAiReindexing = false,
                        aiExcludedByVault = isVaultExcluded,
                        aiStatusOfflineFallback = false,
                        aiStatusMessage = if (isVaultExcluded) {
                            "Privacy Vault (e2ee_v1) items are strictly excluded from AI indexing."
                        } else {
                            null
                        },
                        lastError = null,
                        navigationBackStack = nextBackStack,
                        navigationForwardStack = emptyList(),
                        openTabItemIds = if (created.item.id in state.openTabItemIds) {
                            state.openTabItemIds
                        } else {
                            state.openTabItemIds + created.item.id
                        },
                        tabTitlesByItemId = if (!created.item.decryptionLocked) {
                            state.tabTitlesByItemId + (created.item.id to created.item.title)
                        } else {
                            state.tabTitlesByItemId - created.item.id
                        },
                    )
                }
                if (current.isGraphVisible) {
                    refreshGraphViewAfterMutation()
                }
                if (refresh.shouldTriggerRemoteSearch) {
                    launchSearch()
                }
                launchRevisionsLoad(created.item.id)
                created
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = err.message ?: "Failed to create note") }
                null
            }
        }
    }

    fun updateEditorTitle(title: String) {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return
            }
            _uiState.update { current ->
                if (current.editorDraft.isLocked ||
                    current.editorDraft.isReadOnly ||
                    current.editorDraft.itemId == null ||
                    current.selectedItemDetail?.item?.deletedAt != null
                ) {
                    return@update current
                }
                current.copy(editorDraft = current.editorDraft.copy(title = title))
            }
        }
    }

    fun updateEditorContent(
        content: String,
        selectionStart: Int,
        selectionEnd: Int,
        compositionStart: Int? = null,
        compositionEnd: Int? = null,
    ) {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return
            }
            _uiState.update { current ->
                if (current.editorDraft.isLocked ||
                    current.editorDraft.isReadOnly ||
                    current.editorDraft.itemId == null ||
                    current.selectedItemDetail?.item?.deletedAt != null
                ) {
                    return@update current
                }
                val maxLen = content.length
                val nextCompStart = if (compositionStart != null && compositionEnd != null) {
                    compositionStart.coerceIn(0, maxLen)
                } else {
                    null
                }
                val nextCompEnd = if (compositionStart != null && compositionEnd != null) {
                    compositionEnd.coerceIn(0, maxLen)
                } else {
                    null
                }
                val nextSelectionStart = selectionStart.coerceIn(0, maxLen)
                val nextSelectionEnd = selectionEnd.coerceIn(0, maxLen)
                val updatedDraft = current.editorDraft.copy(
                    content = content,
                    selectionStart = nextSelectionStart,
                    selectionEnd = nextSelectionEnd,
                    compositionStart = nextCompStart,
                    compositionEnd = nextCompEnd,
                )
                val withDraft = current.copy(editorDraft = updatedDraft)
                if (withDraft.isEditorFindVisible || withDraft.editorFindQuery.isNotEmpty()) {
                    refreshEditorFindMatchesInState(withDraft, syncSelection = false)
                } else {
                    withDraft
                }
            }
        }
    }

    fun updateEditorSelection(start: Int, end: Int) {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return
            }
            _uiState.update { current ->
                val maxLen = current.editorDraft.content.length
                current.copy(
                    editorDraft = current.editorDraft.copy(
                        selectionStart = start.coerceIn(0, maxLen),
                        selectionEnd = end.coerceIn(0, maxLen),
                    )
                )
            }
        }
    }

    fun updateEditorScroll(offsetPx: Int) {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return
            }
            _uiState.update { current ->
                current.copy(
                    editorDraft = current.editorDraft.copy(
                        scrollOffsetPx = offsetPx.coerceAtLeast(0),
                    )
                )
            }
        }
    }

    fun updateEditorFocus(focused: Boolean) {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return
            }
            _uiState.update { current ->
                current.copy(
                    editorDraft = current.editorDraft.copy(isFocused = focused)
                )
            }
        }
    }

    fun updateListScroll(index: Int, offsetPx: Int) {
        _uiState.update { current ->
            current.copy(
                listScrollIndex = index.coerceAtLeast(0),
                listScrollOffsetPx = offsetPx.coerceAtLeast(0),
            )
        }
    }

    fun saveCurrentDraft(): Boolean {
        synchronized(editorDraftLock) {
            val current = _uiState.value
            if (isClosed.get() || current.isAppLocked) {
                return false
            }
            if (rejectIfVaultRotating()) {
                return false
            }
            val draft = current.editorDraft
            val itemId = draft.itemId ?: return true
            if (draft.isLocked || draft.isReadOnly || current.selectedItemDetail?.item?.deletedAt != null) {
                return true
            }
            val baseRev = draft.baseRevision ?: current.selectedItemDetail?.item?.revision ?: return true
            if (!draft.isDirty) {
                return true
            }
            return try {
                val updated = repository.patchItem(
                    id = itemId,
                    baseRevision = baseRev,
                    title = draft.title,
                    contentInline = draft.content,
                )
                val refresh = refreshItemsAndModeAwareSearch(
                    folderId = current.selectedFolderId,
                    tagName = current.selectedTagName,
                    pinnedOnly = current.pinnedOnly,
                    trashOnly = current.trashOnly,
                    kind = current.selectedKindFilter,
                    searchQuery = current.searchQuery,
                    searchMode = current.searchMode,
                    currentHits = current.searchHits,
                )
                val outbox = repository.outboxPendingCount()
                _uiState.update { state ->
                    val preserveRemoteHits = refresh.shouldTriggerRemoteSearch &&
                        state.searchMode != SearchMode.LOCAL &&
                        state.searchQuery.isNotBlank()
                    val nextHits = if (preserveRemoteHits) state.searchHits else refresh.hits
                    val backendContent = updated.item.contentInline ?: ""
                    val contentMatchesDraft = backendContent == state.editorDraft.content
                    val preservedScroll = state.editorDraft.scrollOffsetPx
                    val preservedStart = if (contentMatchesDraft) {
                        state.editorDraft.selectionStart.coerceIn(0, backendContent.length)
                    } else {
                        backendContent.length
                    }
                    val preservedEnd = if (contentMatchesDraft) {
                        state.editorDraft.selectionEnd.coerceIn(0, backendContent.length)
                    } else {
                        backendContent.length
                    }
                    val preservedCompStart = if (contentMatchesDraft) {
                        state.editorDraft.compositionStart?.coerceIn(0, backendContent.length)
                    } else {
                        null
                    }
                    val preservedCompEnd = if (contentMatchesDraft && preservedCompStart != null) {
                        state.editorDraft.compositionEnd?.coerceIn(0, backendContent.length)
                    } else {
                        null
                    }
                    val nextSyncToken = if (contentMatchesDraft) {
                        state.editorDraft.detailSyncToken
                    } else {
                        nextDetailSyncToken()
                    }
                    val preservedFocus = state.editorDraft.isFocused
                    state.copy(
                        items = refresh.items,
                        searchHits = nextHits,
                        searchTotal = if (!preserveRemoteHits && state.searchMode == SearchMode.LOCAL && state.searchQuery.isNotBlank()) {
                            nextHits.size.toULong()
                        } else {
                            state.searchTotal
                        },
                        isSearchingRemote = if (preserveRemoteHits) true else state.isSearchingRemote,
                        selectedItemDetail = updated,
                        editorDraft = EditorDraftState(
                            itemId = updated.item.id,
                            title = updated.item.title,
                            content = backendContent,
                            cleanTitle = updated.item.title,
                            cleanContent = backendContent,
                            baseRevision = updated.item.revision,
                            selectionStart = preservedStart,
                            selectionEnd = preservedEnd,
                            compositionStart = preservedCompStart,
                            compositionEnd = preservedCompEnd,
                            detailSyncToken = nextSyncToken,
                            scrollOffsetPx = preservedScroll,
                            isFocused = preservedFocus,
                            isLocked = updated.item.decryptionLocked,
                            pendingEdits = if (contentMatchesDraft) state.editorDraft.pendingEdits else emptyList(),
                        ),
                        outboxPending = outbox,
                        tabTitlesByItemId = if (!updated.item.decryptionLocked) {
                            state.tabTitlesByItemId + (updated.item.id to updated.item.title)
                        } else {
                            state.tabTitlesByItemId - updated.item.id
                        },
                        secondaryPaneDetail = if (state.secondaryPaneItemId == updated.item.id) {
                            updated
                        } else {
                            state.secondaryPaneDetail
                        },
                        lastError = null,
                    )
                }
                if (refresh.shouldTriggerRemoteSearch) {
                    launchSearch()
                }
                launchRevisionsLoad(updated.item.id)
                true
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = err.message ?: "Failed to save note") }
                false
            }
        }
    }

    fun togglePinSelectedItem() {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return
            }
            if (rejectIfVaultRotating()) {
                return
            }
            val detail = _uiState.value.selectedItemDetail ?: return
            if (detail.item.deletedAt != null) {
                return
            }
            if (!saveCurrentDraft()) {
                return
            }
            val latest = repository.getItem(detail.item.id) ?: detail
            try {
                val updated = repository.patchItem(
                    id = latest.item.id,
                    baseRevision = latest.item.revision,
                    pinned = !latest.item.pinned,
                )
                val current = _uiState.value
                val refresh = refreshItemsAndModeAwareSearch(
                    folderId = current.selectedFolderId,
                    tagName = current.selectedTagName,
                    pinnedOnly = current.pinnedOnly,
                    trashOnly = current.trashOnly,
                    kind = current.selectedKindFilter,
                    searchQuery = current.searchQuery,
                    searchMode = current.searchMode,
                    currentHits = current.searchHits,
                )
                val outbox = repository.outboxPendingCount()
                _uiState.update {
                    val preserveRemoteHits = refresh.shouldTriggerRemoteSearch &&
                        it.searchMode != SearchMode.LOCAL &&
                        it.searchQuery.isNotBlank()
                    val nextHits = if (preserveRemoteHits) it.searchHits else refresh.hits
                    it.copy(
                        items = refresh.items,
                        searchHits = nextHits,
                        searchTotal = if (!preserveRemoteHits && it.searchMode == SearchMode.LOCAL && it.searchQuery.isNotBlank()) {
                            nextHits.size.toULong()
                        } else {
                            it.searchTotal
                        },
                        isSearchingRemote = if (preserveRemoteHits) true else it.isSearchingRemote,
                        selectedItemDetail = updated,
                        editorDraft = it.editorDraft.copy(baseRevision = updated.item.revision),
                        outboxPending = outbox,
                        tabTitlesByItemId = if (!updated.item.decryptionLocked) {
                            it.tabTitlesByItemId + (updated.item.id to updated.item.title)
                        } else {
                            it.tabTitlesByItemId - updated.item.id
                        },
                        secondaryPaneDetail = if (it.secondaryPaneItemId == updated.item.id) {
                            updated
                        } else {
                            it.secondaryPaneDetail
                        },
                        lastError = null,
                    )
                }
                if (refresh.shouldTriggerRemoteSearch) {
                    launchSearch()
                }
                launchRevisionsLoad(updated.item.id)
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = err.message ?: "Failed to update pin") }
            }
        }
    }

    fun deleteSelectedItem(permanent: Boolean = false) {
        val itemId = _uiState.value.selectedItemId ?: return
        deleteItem(itemId = itemId, permanent = permanent)
    }

    fun deleteItem(itemId: String, permanent: Boolean = false): Boolean {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return false
            }
            if (rejectIfVaultRotating()) {
                return false
            }
            val currentBefore = _uiState.value
            if (itemId == currentBefore.selectedItemId &&
                !permanent &&
                currentBefore.selectedItemDetail?.item?.deletedAt == null
            ) {
                if (!saveCurrentDraft()) {
                    return false
                }
            }
            return try {
                repository.deleteItem(itemId, permanent = permanent)
                if (_uiState.value.selectedItemId == itemId) {
                    repository.setLastOpenItemId(null)
                }
                val current = _uiState.value
                val refresh = refreshItemsAndModeAwareSearch(
                    folderId = current.selectedFolderId,
                    tagName = current.selectedTagName,
                    pinnedOnly = current.pinnedOnly,
                    trashOnly = current.trashOnly,
                    kind = current.selectedKindFilter,
                    searchQuery = current.searchQuery,
                    searchMode = current.searchMode,
                    currentHits = current.searchHits,
                )
                val deletedFolders = if (current.trashOnly) {
                    repository.listFolders(includeDeleted = true).filter { it.deletedAt != null }
                } else {
                    emptyList()
                }
                val deletedTags = if (current.trashOnly) {
                    repository.listTags(includeDeleted = true).filter { it.deletedAt != null }
                } else {
                    emptyList()
                }
                val outbox = repository.outboxPendingCount()
                val clearedSelection = current.selectedItemId == itemId
                _uiState.update { state ->
                    val preserveRemoteHits = refresh.shouldTriggerRemoteSearch &&
                        state.searchMode != SearchMode.LOCAL &&
                        state.searchQuery.isNotBlank()
                    val nextHits = if (preserveRemoteHits) {
                        state.searchHits.filterNot { it.itemId == itemId }
                    } else {
                        refresh.hits
                    }
                    val nextRemoteHits = if (preserveRemoteHits) {
                        state.remoteSearchHits - itemId
                    } else {
                        state.remoteSearchHits
                    }
                    val nextTotal = when {
                        preserveRemoteHits && state.searchHits.any { it.itemId == itemId } && state.searchTotal > 0uL ->
                            state.searchTotal - 1uL
                        !preserveRemoteHits && state.searchMode == SearchMode.LOCAL && state.searchQuery.isNotBlank() ->
                            nextHits.size.toULong()
                        else -> state.searchTotal
                    }
                    val nextRoute = if (clearedSelection && state.layoutMode == AdaptiveLayoutMode.COMPACT) {
                        CompactRoute.ITEM_LIST
                    } else {
                        state.compactRoute
                    }
                    if (clearedSelection) {
                        if (retainedPendingExportRequest?.itemId == itemId) {
                            retainedPendingExportRequest = null
                        }
                        cancelRemoteItemResolution()
                        cancelRevisionsLoad()
                        cancelExportPreparation()
                        cancelAiOperations()
                    }
                    state.copy(
                        items = refresh.items,
                        deletedFolders = deletedFolders,
                        deletedTags = deletedTags,
                        searchHits = nextHits,
                        remoteSearchHits = nextRemoteHits,
                        searchTotal = nextTotal,
                        isSearchingRemote = if (preserveRemoteHits) true else state.isSearchingRemote,
                        isOpeningRemoteItem = if (clearedSelection) false else state.isOpeningRemoteItem,
                        selectedItemId = if (clearedSelection) null else state.selectedItemId,
                        selectedItemDetail = if (clearedSelection) null else state.selectedItemDetail,
                        selectedRevisions = if (clearedSelection) emptyList() else state.selectedRevisions,
                        isLoadingRevisions = if (clearedSelection) false else state.isLoadingRevisions,
                        isRestoringRevision = if (clearedSelection) false else state.isRestoringRevision,
                        revisionError = if (clearedSelection) null else state.revisionError,
                        editorDraft = if (clearedSelection) EditorDraftState(detailSyncToken = nextDetailSyncToken()) else state.editorDraft,
                        outboxPending = outbox,
                        compactRoute = nextRoute,
                        isShareSheetVisible = if (clearedSelection) false else state.isShareSheetVisible,
                        isExportSheetVisible = if (clearedSelection) false else state.isExportSheetVisible,
                        isPreparingExport = if (clearedSelection) false else state.isPreparingExport,
                        isWritingExport = if (clearedSelection) false else state.isWritingExport,
                        preparedExport = if (clearedSelection) null else state.preparedExport,
                        exportStatusMessage = if (clearedSelection) null else state.exportStatusMessage,
                        exportError = if (clearedSelection) null else state.exportError,
                        exportVaultLockedError = if (clearedSelection) false else state.exportVaultLockedError,
                        pendingExportRequest = if (clearedSelection && state.pendingExportRequest?.itemId == itemId) {
                            null
                        } else {
                            state.pendingExportRequest
                        },
                        aiIndexStatus = if (clearedSelection) null else state.aiIndexStatus,
                        lastAiReindexResult = if (clearedSelection) null else state.lastAiReindexResult,
                        isAiStatusLoading = if (clearedSelection) false else state.isAiStatusLoading,
                        isAiReindexing = if (clearedSelection) false else state.isAiReindexing,
                        aiExcludedByVault = if (clearedSelection) false else state.aiExcludedByVault,
                        aiStatusOfflineFallback = if (clearedSelection) false else state.aiStatusOfflineFallback,
                        aiStatusMessage = if (clearedSelection) null else state.aiStatusMessage,
                        lastError = null,
                        navigationBackStack = trimAdjacentTopHistory(
                            filteringHistory(state.navigationBackStack, itemId),
                            if (clearedSelection) null else state.selectedItemId,
                        ),
                        navigationForwardStack = trimAdjacentTopHistory(
                            filteringHistory(state.navigationForwardStack, itemId),
                            if (clearedSelection) null else state.selectedItemId,
                        ),
                        openTabItemIds = state.openTabItemIds.filterNot { it == itemId },
                        tabTitlesByItemId = state.tabTitlesByItemId - itemId,
                        splitPaneOrientation = if (clearedSelection || state.secondaryPaneItemId == itemId) {
                            SplitPaneOrientation.NONE
                        } else {
                            state.splitPaneOrientation
                        },
                        activeSplitPaneIndex = if (clearedSelection || state.secondaryPaneItemId == itemId) {
                            0
                        } else {
                            state.activeSplitPaneIndex
                        },
                        secondaryPaneItemId = if (clearedSelection || state.secondaryPaneItemId == itemId) {
                            null
                        } else {
                            state.secondaryPaneItemId
                        },
                        secondaryPaneDetail = if (clearedSelection || state.secondaryPaneItemId == itemId) {
                            null
                        } else {
                            state.secondaryPaneDetail
                        },
                    )
                }
                if (current.isGraphVisible) {
                    refreshGraphViewAfterMutation()
                }
                if (refresh.shouldTriggerRemoteSearch) {
                    launchSearch()
                }
                true
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = unwrapFfiErrorMessage(err)) }
                false
            }
        }
    }

    fun restoreTrashedItem(itemId: String): FfiItemDetail? {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return null
            }
            if (rejectIfVaultRotating()) {
                return null
            }
            return try {
                val currentItem = repository.getItem(itemId)
                if (currentItem == null || currentItem.item.deletedAt == null) {
                    _uiState.update {
                        it.copy(lastError = "Trashed item was not found or is no longer in Trash.")
                    }
                    return null
                }
                if (currentItem.item.decryptionLocked ||
                    (isDetailVaultExcluded(currentItem) && !repository.isVaultUnlocked())
                ) {
                    _uiState.update {
                        it.copy(lastError = "Unlock Privacy Vault before restoring an E2EE item.")
                    }
                    return null
                }
                val revisions = repository.listItemRevisions(itemId)
                val matchingRevision = findMatchingLocalRevision(currentItem.item, revisions)
                if (matchingRevision == null) {
                    _uiState.update {
                        it.copy(
                            lastError = "No local revision matches the current trashed state; cannot restore safely without risking content rollback.",
                        )
                    }
                    return null
                }
                val restored = repository.restoreItemRevision(itemId, matchingRevision.revision, "android")
                val current = _uiState.value
                val isSelected = current.selectedItemId == itemId
                val refreshedRevisions = if (isSelected) repository.listItemRevisions(itemId) else current.selectedRevisions
                val refresh = refreshItemsAndModeAwareSearch(
                    folderId = current.selectedFolderId,
                    tagName = current.selectedTagName,
                    pinnedOnly = current.pinnedOnly,
                    trashOnly = current.trashOnly,
                    kind = current.selectedKindFilter,
                    searchQuery = current.searchQuery,
                    searchMode = current.searchMode,
                    currentHits = current.searchHits,
                )
                val refreshedTags = repository.listTags()
                val deletedFolders = if (current.trashOnly) {
                    repository.listFolders(includeDeleted = true).filter { it.deletedAt != null }
                } else {
                    emptyList()
                }
                val deletedTags = if (current.trashOnly) {
                    repository.listTags(includeDeleted = true).filter { it.deletedAt != null }
                } else {
                    emptyList()
                }
                val outbox = repository.outboxPendingCount()
                _uiState.update { state ->
                    val preserveRemoteHits = refresh.shouldTriggerRemoteSearch &&
                        state.searchMode != SearchMode.LOCAL &&
                        state.searchQuery.isNotBlank()
                    val nextHits = if (preserveRemoteHits) state.searchHits else refresh.hits
                    state.copy(
                        items = refresh.items,
                        deletedFolders = deletedFolders,
                        deletedTags = deletedTags,
                        tags = refreshedTags,
                        searchHits = nextHits,
                        searchTotal = if (!preserveRemoteHits && state.searchMode == SearchMode.LOCAL && state.searchQuery.isNotBlank()) {
                            nextHits.size.toULong()
                        } else {
                            state.searchTotal
                        },
                        isSearchingRemote = if (preserveRemoteHits) true else state.isSearchingRemote,
                        selectedItemDetail = if (isSelected) restored else state.selectedItemDetail,
                        selectedRevisions = if (isSelected) refreshedRevisions else state.selectedRevisions,
                        editorDraft = if (isSelected) draftFromDetail(restored) else state.editorDraft,
                        outboxPending = outbox,
                        tabTitlesByItemId = if (restored.item.id in state.openTabItemIds && !restored.item.decryptionLocked) {
                            state.tabTitlesByItemId + (restored.item.id to restored.item.title)
                        } else {
                            state.tabTitlesByItemId
                        },
                        secondaryPaneDetail = if (state.secondaryPaneItemId == restored.item.id) {
                            restored
                        } else {
                            state.secondaryPaneDetail
                        },
                        lastError = null,
                    )
                }
                if (current.isGraphVisible) {
                    refreshGraphViewAfterMutation()
                }
                if (refresh.shouldTriggerRemoteSearch) {
                    launchSearch()
                }
                restored
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = unwrapFfiErrorMessage(err)) }
                null
            }
        }
    }

    private fun findMatchingLocalRevision(
        item: FfiItem,
        revisions: List<FfiItemRevision>,
    ): FfiItemRevision? {
        return revisions.firstOrNull { revision ->
            revision.revision == item.revision &&
                repository.verifyLocalRevisionMatchesItem(item.id, revision.revision)
        }
    }

    fun purgeTrash(): Boolean {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return false
            }
            if (rejectIfVaultRotating()) {
                return false
            }
            return try {
                val current = _uiState.value
                val trashedItems = repository.listTrashedItems(limit = 10_000u)
                val purgedIds = trashedItems.mapTo(mutableSetOf()) { it.id }
                var clearedSelection = false
                for (item in trashedItems) {
                    repository.deleteItem(item.id, permanent = true)
                    if (current.selectedItemId == item.id) {
                        repository.setLastOpenItemId(null)
                        clearedSelection = true
                    }
                }
                val deletedFolders = repository.listFolders(includeDeleted = true).filter { it.deletedAt != null }
                for (folder in deletedFolders) {
                    repository.deleteFolder(folder.id, permanent = true)
                }
                val deletedTags = repository.listTags(includeDeleted = true).filter { it.deletedAt != null }
                for (tag in deletedTags) {
                    repository.deleteTag(tag.id, permanent = true)
                }
                val folders = repository.listFolders()
                val tags = repository.listTags()
                val refresh = refreshItemsAndModeAwareSearch(
                    folderId = current.selectedFolderId,
                    tagName = current.selectedTagName,
                    pinnedOnly = current.pinnedOnly,
                    trashOnly = current.trashOnly,
                    kind = current.selectedKindFilter,
                    searchQuery = current.searchQuery,
                    searchMode = current.searchMode,
                    currentHits = current.searchHits,
                )
                val outbox = repository.outboxPendingCount()
                if (clearedSelection) {
                    cancelRemoteItemResolution()
                    cancelRevisionsLoad()
                    cancelAiOperations()
                }
                _uiState.update { state ->
                    val preserveRemoteHits = refresh.shouldTriggerRemoteSearch &&
                        state.searchMode != SearchMode.LOCAL &&
                        state.searchQuery.isNotBlank()
                    val nextHits = if (preserveRemoteHits) state.searchHits else refresh.hits
                    state.copy(
                        folders = folders,
                        tags = tags,
                        items = refresh.items,
                        deletedFolders = emptyList(),
                        deletedTags = emptyList(),
                        searchHits = nextHits,
                        searchTotal = if (!preserveRemoteHits && state.searchMode == SearchMode.LOCAL && state.searchQuery.isNotBlank()) {
                            nextHits.size.toULong()
                        } else {
                            state.searchTotal
                        },
                        isSearchingRemote = if (preserveRemoteHits) true else state.isSearchingRemote,
                        selectedItemId = if (clearedSelection) null else state.selectedItemId,
                        selectedItemDetail = if (clearedSelection) null else state.selectedItemDetail,
                        selectedRevisions = if (clearedSelection) emptyList() else state.selectedRevisions,
                        isLoadingRevisions = if (clearedSelection) false else state.isLoadingRevisions,
                        editorDraft = if (clearedSelection) EditorDraftState(detailSyncToken = nextDetailSyncToken()) else state.editorDraft,
                        outboxPending = outbox,
                        lastError = null,
                        navigationBackStack = trimAdjacentTopHistory(
                            filteringHistorySet(state.navigationBackStack, purgedIds),
                            if (clearedSelection) null else state.selectedItemId,
                        ),
                        navigationForwardStack = trimAdjacentTopHistory(
                            filteringHistorySet(state.navigationForwardStack, purgedIds),
                            if (clearedSelection) null else state.selectedItemId,
                        ),
                        openTabItemIds = state.openTabItemIds.filterNot { it in purgedIds },
                        tabTitlesByItemId = state.tabTitlesByItemId - purgedIds,
                        splitPaneOrientation = if (clearedSelection || state.secondaryPaneItemId in purgedIds) {
                            SplitPaneOrientation.NONE
                        } else {
                            state.splitPaneOrientation
                        },
                        activeSplitPaneIndex = if (clearedSelection || state.secondaryPaneItemId in purgedIds) {
                            0
                        } else {
                            state.activeSplitPaneIndex
                        },
                        secondaryPaneItemId = if (clearedSelection || state.secondaryPaneItemId in purgedIds) {
                            null
                        } else {
                            state.secondaryPaneItemId
                        },
                        secondaryPaneDetail = if (clearedSelection || state.secondaryPaneItemId in purgedIds) {
                            null
                        } else {
                            state.secondaryPaneDetail
                        },
                    )
                }
                if (current.isGraphVisible) {
                    refreshGraphViewAfterMutation()
                }
                if (refresh.shouldTriggerRemoteSearch) {
                    launchSearch()
                }
                true
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = unwrapFfiErrorMessage(err)) }
                false
            }
        }
    }

    fun moveSelectedItemToFolder(folderId: String?): Boolean {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return false
            }
            if (rejectIfVaultRotating()) {
                return false
            }
            val detail = _uiState.value.selectedItemDetail ?: return false
            if (detail.item.deletedAt != null) {
                return false
            }
            if (!saveCurrentDraft()) {
                return false
            }
            val latest = repository.getItem(detail.item.id) ?: detail
            if (latest.item.folderId == folderId) {
                return true
            }
            return try {
                val updated = repository.patchItem(
                    id = latest.item.id,
                    baseRevision = latest.item.revision,
                    folderId = folderId,
                    clearFolder = folderId == null,
                )
                val current = _uiState.value
                val refresh = refreshItemsAndModeAwareSearch(
                    folderId = current.selectedFolderId,
                    tagName = current.selectedTagName,
                    pinnedOnly = current.pinnedOnly,
                    trashOnly = current.trashOnly,
                    kind = current.selectedKindFilter,
                    searchQuery = current.searchQuery,
                    searchMode = current.searchMode,
                    currentHits = current.searchHits,
                )
                val outbox = repository.outboxPendingCount()
                val isVaultExcluded = isDetailVaultExcluded(updated)
                _uiState.update { state ->
                    val preserveRemoteHits = refresh.shouldTriggerRemoteSearch &&
                        state.searchMode != SearchMode.LOCAL &&
                        state.searchQuery.isNotBlank()
                    val nextHits = if (preserveRemoteHits) state.searchHits else refresh.hits
                    state.copy(
                        items = refresh.items,
                        searchHits = nextHits,
                        searchTotal = if (!preserveRemoteHits && state.searchMode == SearchMode.LOCAL && state.searchQuery.isNotBlank()) {
                            nextHits.size.toULong()
                        } else {
                            state.searchTotal
                        },
                        isSearchingRemote = if (preserveRemoteHits) true else state.isSearchingRemote,
                        selectedItemDetail = updated,
                        editorDraft = state.editorDraft.copy(
                            baseRevision = updated.item.revision,
                            isLocked = updated.item.decryptionLocked,
                        ),
                        aiExcludedByVault = isVaultExcluded,
                        outboxPending = outbox,
                        tabTitlesByItemId = if (!updated.item.decryptionLocked) {
                            state.tabTitlesByItemId + (updated.item.id to updated.item.title)
                        } else {
                            state.tabTitlesByItemId - updated.item.id
                        },
                        secondaryPaneDetail = if (state.secondaryPaneItemId == updated.item.id) {
                            updated
                        } else {
                            state.secondaryPaneDetail
                        },
                        lastError = null,
                    )
                }
                if (current.isGraphVisible) {
                    refreshGraphViewAfterMutation()
                }
                if (refresh.shouldTriggerRemoteSearch) {
                    launchSearch()
                }
                launchRevisionsLoad(updated.item.id)
                true
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = unwrapFfiErrorMessage(err)) }
                false
            }
        }
    }

    fun selectSearchMode(mode: SearchMode) {
        if (_uiState.value.isAppLocked) {
            return
        }
        val current = _uiState.value
        if (current.searchMode == mode) {
            return
        }
        activeSearchJob.getAndSet(null)?.cancel()
        searchGeneration.incrementAndGet()
        val trimmed = current.searchQuery.trim()
        _uiState.update {
            it.copy(
                searchMode = mode,
                remoteSearchHits = emptyMap(),
                searchModeUsed = null,
                searchDegraded = false,
                searchFellBackToLocal = false,
                searchTotal = 0uL,
                isSearchingRemote = !current.trashOnly && mode != SearchMode.LOCAL && trimmed.isNotEmpty(),
                searchStatusMessage = null,
                lastError = null,
            )
        }
        if (trimmed.isNotEmpty()) {
            if (current.trashOnly) {
                runTrashSearchSync(_uiState.value.searchQuery)
            } else if (mode == SearchMode.LOCAL) {
                runLocalSearchSync(_uiState.value.searchQuery)
            } else {
                launchSearch()
            }
        }
    }

    fun updateSearchQuery(query: String) {
        if (_uiState.value.isAppLocked) {
            return
        }
        activeSearchJob.getAndSet(null)?.cancel()
        searchGeneration.incrementAndGet()
        val trimmed = query.trim()
        if (trimmed.isEmpty()) {
            _uiState.update {
                it.copy(
                    searchQuery = query,
                    searchHits = emptyList(),
                    remoteSearchHits = emptyMap(),
                    searchModeUsed = null,
                    searchDegraded = false,
                    searchFellBackToLocal = false,
                    searchTotal = 0uL,
                    isSearchingRemote = false,
                    searchStatusMessage = null,
                    lastError = null,
                )
            }
            return
        }
        if (_uiState.value.trashOnly) {
            runTrashSearchSync(query)
            return
        }
        if (_uiState.value.searchMode == SearchMode.LOCAL) {
            runLocalSearchSync(query)
        } else {
            _uiState.update {
                it.copy(
                    searchQuery = query,
                    isSearchingRemote = true,
                    searchStatusMessage = null,
                    lastError = null,
                )
            }
            launchSearch()
        }
    }

    suspend fun searchNow(
        query: String = _uiState.value.searchQuery,
        mode: SearchMode = _uiState.value.searchMode,
    ): WorkspaceSearchResult? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        val trimmed = query.trim()
        if (trimmed.isEmpty()) {
            _uiState.update {
                it.copy(
                    searchQuery = query,
                    searchHits = emptyList(),
                    remoteSearchHits = emptyMap(),
                    searchModeUsed = null,
                    searchDegraded = false,
                    searchFellBackToLocal = false,
                    searchTotal = 0uL,
                    isSearchingRemote = false,
                    searchStatusMessage = null,
                )
            }
            return null
        }
        if (_uiState.value.trashOnly) {
            runTrashSearchSync(query)
            val current = _uiState.value
            return WorkspaceSearchResult(
                modeRequested = SearchMode.LOCAL,
                modeUsed = "trash_local",
                hits = current.searchHits,
                total = current.searchTotal,
            )
        }
        activeSearchJob.getAndSet(null)?.cancel()
        val gen = searchGeneration.incrementAndGet()
        val snapshot = _uiState.value
        _uiState.update {
            it.copy(
                searchQuery = query,
                searchMode = mode,
                isSearchingRemote = mode != SearchMode.LOCAL,
                lastError = null,
            )
        }
        return try {
            val result = withContext(ioDispatcher) {
                repository.searchWithMode(
                    query = trimmed,
                    mode = mode,
                    kind = snapshot.selectedKindFilter,
                    folderId = snapshot.selectedFolderId,
                    tagName = snapshot.selectedTagName,
                    pinnedOnly = snapshot.pinnedOnly,
                )
            }
            if (!isClosed.get() && !_uiState.value.isAppLocked && searchGeneration.get() == gen) {
                _uiState.update {
                    it.copy(
                        searchHits = result.hits,
                        remoteSearchHits = result.remoteHitsByItemId,
                        searchModeUsed = result.modeUsed,
                        searchDegraded = result.degraded,
                        searchFellBackToLocal = result.fellBackToLocal,
                        searchTotal = result.total,
                        isSearchingRemote = false,
                        searchStatusMessage = result.fallbackReason,
                        lastError = null,
                    )
                }
            }
            result
        } catch (err: CancellationException) {
            throw err
        } catch (err: Throwable) {
            if (!isClosed.get() && !_uiState.value.isAppLocked && searchGeneration.get() == gen) {
                _uiState.update {
                    it.copy(
                        isSearchingRemote = false,
                        lastError = err.message ?: "Search failed",
                    )
                }
            }
            null
        }
    }

    private fun runTrashSearchSync(query: String) {
        val trimmed = query.trim()
        try {
            val current = _uiState.value
            val trashed = repository.listTrashedItems(kind = current.selectedKindFilter)
            val hits = searchTrashedItems(trashed, trimmed)
            _uiState.update {
                it.copy(
                    searchQuery = query,
                    items = trashed,
                    searchHits = hits,
                    remoteSearchHits = emptyMap(),
                    searchModeUsed = "trash_local",
                    searchDegraded = false,
                    searchFellBackToLocal = false,
                    searchTotal = hits.size.toULong(),
                    isSearchingRemote = false,
                    searchStatusMessage = null,
                    lastError = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update {
                it.copy(
                    searchQuery = query,
                    isSearchingRemote = false,
                    lastError = unwrapFfiErrorMessage(err),
                )
            }
        }
    }

    private fun searchTrashedItems(
        trashedItems: List<FfiItem>,
        trimmedQuery: String,
    ): List<FfiSearchHit> {
        if (trimmedQuery.isEmpty()) {
            return emptyList()
        }
        val folderNamesById = runCatching {
            repository.listFolders(includeDeleted = true).associate { it.id to it.name }
        }.getOrDefault(emptyMap())
        return trashedItems.mapNotNull { item ->
            val titleMatch = item.title.contains(trimmedQuery, ignoreCase = true)
            val body = item.contentInline.orEmpty()
            val bodyMatch = body.contains(trimmedQuery, ignoreCase = true)
            val folderName = item.folderId?.let { folderNamesById[it] }
            val folderMatch = folderName?.contains(trimmedQuery, ignoreCase = true) == true
            if (!titleMatch && !bodyMatch && !folderMatch) {
                return@mapNotNull null
            }
            FfiSearchHit(
                itemId = item.id,
                title = item.title,
                kind = item.kind,
                folderId = item.folderId,
                snippet = body.lineSequence().firstOrNull().orEmpty(),
                score = when {
                    titleMatch -> 2.0
                    bodyMatch -> 1.0
                    else -> 0.5
                },
                fromVault = item.encryptionMode == FfiEncryptionMode.E2EE_V1,
            )
        }.sortedByDescending { it.score }
    }

    private fun runLocalSearchSync(query: String) {
        if (_uiState.value.trashOnly) {
            runTrashSearchSync(query)
            return
        }
        val trimmed = query.trim()
        try {
            val current = _uiState.value
            val hits = repository.search(
                query = trimmed,
                kind = current.selectedKindFilter,
                folderId = current.selectedFolderId,
                tagName = current.selectedTagName,
                pinnedOnly = current.pinnedOnly,
            )
            _uiState.update {
                it.copy(
                    searchQuery = query,
                    searchHits = hits,
                    remoteSearchHits = emptyMap(),
                    searchModeUsed = "local_fts5",
                    searchDegraded = false,
                    searchFellBackToLocal = false,
                    searchTotal = hits.size.toULong(),
                    isSearchingRemote = false,
                    searchStatusMessage = null,
                    lastError = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update {
                it.copy(
                    searchQuery = query,
                    isSearchingRemote = false,
                    lastError = err.message ?: "Search failed",
                )
            }
        }
    }

    private fun launchSearch(clearErrorOnSuccess: Boolean = true): Job? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        if (_uiState.value.trashOnly) {
            runTrashSearchSync(_uiState.value.searchQuery)
            return null
        }
        activeSearchJob.getAndSet(null)?.cancel()
        val gen = searchGeneration.incrementAndGet()
        val snapshot = _uiState.value
        val trimmed = snapshot.searchQuery.trim()
        if (trimmed.isEmpty()) {
            return null
        }
        val initialError = snapshot.lastError
        val job = stateScope.launch {
            try {
                val result = repository.searchWithMode(
                    query = trimmed,
                    mode = snapshot.searchMode,
                    kind = snapshot.selectedKindFilter,
                    folderId = snapshot.selectedFolderId,
                    tagName = snapshot.selectedTagName,
                    pinnedOnly = snapshot.pinnedOnly,
                )
                if (!isClosed.get() && !_uiState.value.isAppLocked && searchGeneration.get() == gen) {
                    _uiState.update {
                        it.copy(
                            searchHits = result.hits,
                            remoteSearchHits = result.remoteHitsByItemId,
                            searchModeUsed = result.modeUsed,
                            searchDegraded = result.degraded,
                            searchFellBackToLocal = result.fellBackToLocal,
                            searchTotal = result.total,
                            isSearchingRemote = false,
                            searchStatusMessage = result.fallbackReason,
                            lastError = if (clearErrorOnSuccess && it.lastError == initialError) {
                                null
                            } else {
                                it.lastError
                            },
                        )
                    }
                }
            } catch (err: CancellationException) {
                throw err
            } catch (err: Throwable) {
                if (!isClosed.get() && !_uiState.value.isAppLocked && searchGeneration.get() == gen) {
                    _uiState.update {
                        it.copy(
                            isSearchingRemote = false,
                            lastError = if (clearErrorOnSuccess && it.lastError == initialError) {
                                err.message ?: "Search failed"
                            } else {
                                it.lastError ?: (err.message ?: "Search failed")
                            },
                        )
                    }
                }
            }
        }
        activeSearchJob.getAndSet(job)?.cancel()
        return job
    }

    fun openGraphView() {
        if (_uiState.value.isAppLocked) {
            return
        }
        _uiState.update { current ->
            val nextRoute = if (current.layoutMode == AdaptiveLayoutMode.COMPACT) {
                CompactRoute.GRAPH
            } else {
                current.compactRoute
            }
            current.copy(
                isGraphVisible = true,
                compactRoute = nextRoute,
                graphError = null,
            )
        }
        reloadGraphForCurrentState()
    }

    fun closeGraphView() {
        activeGraphJob.getAndSet(null)?.cancel()
        graphGeneration.incrementAndGet()
        _uiState.update { current ->
            val nextRoute = if (current.compactRoute == CompactRoute.GRAPH) {
                if (current.selectedItemId != null) CompactRoute.EDITOR else CompactRoute.ITEM_LIST
            } else {
                current.compactRoute
            }
            current.copy(
                isGraphVisible = false,
                isGraphLoading = false,
                compactRoute = nextRoute,
            )
        }
    }

    fun toggleGraphView() {
        if (_uiState.value.isAppLocked) {
            return
        }
        if (_uiState.value.isGraphVisible) {
            closeGraphView()
        } else {
            openGraphView()
        }
    }

    fun setGraphSource(source: GraphSource) {
        if (_uiState.value.isAppLocked) {
            return
        }
        _uiState.update { current ->
            current.copy(
                graphSource = source,
                graphIncludeVault = if (source == GraphSource.REMOTE) false else current.graphIncludeVault,
                graphFellBackToLocal = false,
                graphFallbackReason = null,
                graphError = null,
            )
        }
        reloadGraphForCurrentState()
    }

    fun setGraphFolderFilter(folderId: String?) {
        if (_uiState.value.isAppLocked) {
            return
        }
        _uiState.update {
            it.copy(
                graphFolderId = folderId,
                graphError = null,
            )
        }
        reloadGraphForCurrentState()
    }

    fun setGraphKindFilter(kind: FfiItemKind?) {
        if (_uiState.value.isAppLocked) {
            return
        }
        _uiState.update { current ->
            val allowVault = current.graphSource == GraphSource.LOCAL &&
                current.graphIncludeVault &&
                current.vaultUnlocked
            val filtered = filterGraphSnapshot(
                raw = current.rawGraphSnapshot,
                kindFilter = kind,
                query = current.graphQuery,
                allowVault = allowVault,
            )
            val keptIds = filtered.nodes.mapTo(mutableSetOf()) { it.id }
            current.copy(
                graphKindFilter = kind,
                graphSnapshot = filtered,
                selectedGraphNodeId = current.selectedGraphNodeId?.takeIf { it in keptIds },
            )
        }
    }

    fun updateGraphQuery(query: String) {
        if (_uiState.value.isAppLocked) {
            return
        }
        _uiState.update { current ->
            val allowVault = current.graphSource == GraphSource.LOCAL &&
                current.graphIncludeVault &&
                current.vaultUnlocked
            val filtered = filterGraphSnapshot(
                raw = current.rawGraphSnapshot,
                kindFilter = current.graphKindFilter,
                query = query,
                allowVault = allowVault,
            )
            val keptIds = filtered.nodes.mapTo(mutableSetOf()) { it.id }
            current.copy(
                graphQuery = query,
                graphSnapshot = filtered,
                selectedGraphNodeId = current.selectedGraphNodeId?.takeIf { it in keptIds },
            )
        }
    }

    fun setGraphIncludeVault(includeVault: Boolean) {
        if (_uiState.value.isAppLocked) {
            return
        }
        val current = _uiState.value
        val effective = includeVault && current.graphSource == GraphSource.LOCAL && current.vaultUnlocked
        _uiState.update {
            it.copy(
                graphIncludeVault = effective,
                graphError = null,
            )
        }
        reloadGraphForCurrentState()
    }

    fun selectGraphNode(nodeId: String?) {
        if (_uiState.value.isAppLocked) {
            return
        }
        _uiState.update { it.copy(selectedGraphNodeId = nodeId) }
    }

    fun openGraphNodeInEditor(nodeId: String) {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return
        }
        val localItem = runCatching { repository.getItem(nodeId) }.getOrNull()
        if (localItem != null) {
            closeGraphView()
            selectItem(nodeId)
            return
        }
        if (!_uiState.value.syncConfigured) {
            _uiState.update {
                it.copy(
                    isGraphLoading = false,
                    graphError = "Remote item is not synced locally. Connect sync to download it before opening.",
                )
            }
            return
        }
        cancelRemoteItemResolution()
        activeGraphJob.getAndSet(null)?.cancel()
        val gen = graphGeneration.incrementAndGet()
        _uiState.update { it.copy(isGraphLoading = true, graphError = null) }
        val job = stateScope.launch {
            resolveRemoteGraphNodeInternal(nodeId, gen)
        }
        if (!job.isCompleted) {
            activeGraphJob.set(job)
        }
    }

    suspend fun openGraphNodeInEditorNow(nodeId: String): Boolean {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return false
        }
        val localItem = withContext(ioDispatcher) {
            runCatching { repository.getItem(nodeId) }.getOrNull()
        }
        if (localItem != null) {
            closeGraphView()
            selectItem(nodeId)
            return true
        }
        if (!_uiState.value.syncConfigured) {
            _uiState.update {
                it.copy(
                    isGraphLoading = false,
                    graphError = "Remote item is not synced locally. Connect sync to download it before opening.",
                )
            }
            return false
        }
        cancelRemoteItemResolution()
        activeGraphJob.getAndSet(null)?.cancel()
        val gen = graphGeneration.incrementAndGet()
        _uiState.update { it.copy(isGraphLoading = true, graphError = null) }
        return withContext(ioDispatcher) {
            resolveRemoteGraphNodeInternal(nodeId, gen)
        }
    }

    private fun resolveRemoteGraphNodeInternal(nodeId: String, gen: Long): Boolean {
        return try {
            val report = pullRemoteAndRefreshStorageLocked()
            if (report == null || isClosed.get() || _uiState.value.isAppLocked || graphGeneration.get() != gen) {
                if (!isClosed.get() && graphGeneration.get() == gen) {
                    _uiState.update { it.copy(isGraphLoading = false) }
                }
                return false
            }
            val syncedItem = repository.getItem(nodeId)
            if (syncedItem != null) {
                if (isClosed.get() || _uiState.value.isAppLocked || graphGeneration.get() != gen) {
                    return false
                }
                activeGraphJob.set(null)
                _uiState.update { it.copy(isGraphLoading = false, graphError = null) }
                closeGraphView()
                selectItem(nodeId)
                true
            } else {
                if (!isClosed.get() && !_uiState.value.isAppLocked && graphGeneration.get() == gen) {
                    _uiState.update {
                        it.copy(
                            isGraphLoading = false,
                            graphError = "Remote item '$nodeId' is not available locally after sync (seq ${report.lastSyncedSeq}).",
                        )
                    }
                }
                false
            }
        } catch (err: CancellationException) {
            throw err
        } catch (err: Throwable) {
            if (!isClosed.get() && !_uiState.value.isAppLocked && graphGeneration.get() == gen) {
                _uiState.update {
                    it.copy(
                        isGraphLoading = false,
                        graphError = err.message ?: "Failed to sync remote graph node",
                    )
                }
            }
            false
        }
    }

    suspend fun refreshGraphNow(): GraphLoadResult? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        activeGraphJob.getAndSet(null)?.cancel()
        val gen = graphGeneration.incrementAndGet()
        val snapshotState = _uiState.value
        val effectiveIncludeVault = snapshotState.graphSource == GraphSource.LOCAL &&
            snapshotState.graphIncludeVault &&
            snapshotState.vaultUnlocked
        _uiState.update { it.copy(isGraphLoading = true, graphError = null) }
        return try {
            val loaded = withContext(ioDispatcher) {
                repository.loadGraph(
                    folderId = snapshotState.graphFolderId,
                    source = snapshotState.graphSource,
                    includeVault = effectiveIncludeVault,
                )
            }
            if (!isClosed.get() && !_uiState.value.isAppLocked && graphGeneration.get() == gen) {
                applyLoadedGraph(loaded, allowVault = effectiveIncludeVault && !loaded.fellBackToLocal)
            }
            loaded
        } catch (err: CancellationException) {
            throw err
        } catch (err: Throwable) {
            if (!isClosed.get() && !_uiState.value.isAppLocked && graphGeneration.get() == gen) {
                _uiState.update {
                    it.copy(
                        isGraphLoading = false,
                        graphError = err.message ?: "Failed to load graph",
                    )
                }
            }
            null
        }
    }

    private fun reloadGraphForCurrentState() {
        val current = _uiState.value
        if (current.graphSource == GraphSource.LOCAL) {
            loadLocalGraphSync()
        } else {
            launchRemoteGraphLoad()
        }
    }

    private fun refreshGraphViewAfterMutation() {
        if (_uiState.value.graphSource == GraphSource.LOCAL) {
            loadLocalGraphSync()
        }
    }

    private fun loadLocalGraphSync() {
        activeGraphJob.getAndSet(null)?.cancel()
        val gen = graphGeneration.incrementAndGet()
        val current = _uiState.value
        val effectiveIncludeVault = current.graphIncludeVault && current.vaultUnlocked
        try {
            val loaded = repository.loadGraph(
                folderId = current.graphFolderId,
                source = GraphSource.LOCAL,
                includeVault = effectiveIncludeVault,
            )
            if (graphGeneration.get() == gen) {
                applyLoadedGraph(loaded, allowVault = effectiveIncludeVault)
            }
        } catch (err: Throwable) {
            _uiState.update {
                it.copy(
                    isGraphLoading = false,
                    graphError = err.message ?: "Failed to load local graph",
                )
            }
        }
    }

    private fun launchRemoteGraphLoad(): Job? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        val gen = graphGeneration.incrementAndGet()
        val snapshotState = _uiState.value
        _uiState.update { it.copy(isGraphLoading = true, graphError = null) }
        val job = stateScope.launch {
            try {
                val loaded = repository.loadGraph(
                    folderId = snapshotState.graphFolderId,
                    source = GraphSource.REMOTE,
                    includeVault = false,
                )
                if (!isClosed.get() && !_uiState.value.isAppLocked && graphGeneration.get() == gen) {
                    applyLoadedGraph(loaded, allowVault = false)
                }
            } catch (err: CancellationException) {
                throw err
            } catch (err: Throwable) {
                if (!isClosed.get() && !_uiState.value.isAppLocked && graphGeneration.get() == gen) {
                    _uiState.update {
                        it.copy(
                            isGraphLoading = false,
                            graphError = err.message ?: "Failed to load remote graph",
                        )
                    }
                }
            }
        }
        activeGraphJob.getAndSet(job)?.cancel()
        return job
    }

    private fun applyLoadedGraph(loaded: GraphLoadResult, allowVault: Boolean) {
        _uiState.update { current ->
            val filtered = filterGraphSnapshot(
                raw = loaded.snapshot,
                kindFilter = current.graphKindFilter,
                query = current.graphQuery,
                allowVault = allowVault,
            )
            val keptIds = filtered.nodes.mapTo(mutableSetOf()) { it.id }
            current.copy(
                rawGraphSnapshot = loaded.snapshot,
                graphSnapshot = filtered,
                selectedGraphNodeId = current.selectedGraphNodeId?.takeIf { it in keptIds },
                isGraphLoading = false,
                graphFellBackToLocal = loaded.fellBackToLocal,
                graphFallbackReason = loaded.fallbackReason,
                graphError = null,
            )
        }
    }

    private fun filterGraphSnapshot(
        raw: FfiGraphSnapshot?,
        kindFilter: FfiItemKind?,
        query: String,
        allowVault: Boolean,
    ): FfiGraphSnapshot {
        if (raw == null) {
            return FfiGraphSnapshot(emptyList(), emptyList())
        }
        val trimmed = query.trim()
        val nodes = raw.nodes.filter { node ->
            val vaultAllowed = allowVault || (!node.fromVault && !repository.isVaultFolder(node.folderId))
            val kindMatches = kindFilter == null || node.kind == kindFilter
            val queryMatches = trimmed.isEmpty() ||
                node.title.contains(trimmed, ignoreCase = true) ||
                node.id.contains(trimmed, ignoreCase = true)
            vaultAllowed && kindMatches && queryMatches
        }
        val keptIds = nodes.mapTo(mutableSetOf()) { it.id }
        val edges = raw.edges.filter { edge ->
            edge.source in keptIds && edge.target in keptIds
        }
        return FfiGraphSnapshot(nodes = nodes, edges = edges)
    }

    private fun pullRemoteAndRefreshStorageLocked(): FfiSyncReport? {
        return synchronized(syncExecutionLock) {
            if (isClosed.get() || _uiState.value.isAppLocked || !_uiState.value.syncConfigured || vaultRotationInProgress.get()) {
                null
            } else {
                val pullReport = repository.pullNow()
                if (!isClosed.get() && !_uiState.value.isAppLocked) {
                    refreshFromStorageInternal(
                        outboxPending = pullReport.outboxPending,
                        lastSyncedSeq = pullReport.lastSyncedSeq,
                        clearSyncing = false,
                    )
                }
                pullReport
            }
        }
    }

    fun refreshAiIndexStatus() {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return
        }
        val itemId = _uiState.value.selectedItemId ?: return
        val detail = _uiState.value.selectedItemDetail
        if ((detail != null && detail.item.id == itemId && isDetailVaultExcluded(detail)) ||
            repository.isItemVaultIsolated(itemId)
        ) {
            cancelAiStatusFetch()
            _uiState.update {
                it.copy(
                    aiIndexStatus = null,
                    isAiStatusLoading = false,
                    aiExcludedByVault = true,
                    aiStatusOfflineFallback = false,
                    aiStatusMessage = "Privacy Vault (e2ee_v1) items are strictly excluded from AI indexing.",
                )
            }
            return
        }
        launchAiStatusFetch(itemId)
    }

    suspend fun refreshAiIndexStatusNow(itemId: String? = _uiState.value.selectedItemId): AiIndexStatusLoadResult? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        val targetId = itemId?.trim()?.takeIf { it.isNotEmpty() } ?: return null
        val gen = cancelAiStatusFetch()
        val detail = _uiState.value.selectedItemDetail
        if ((detail != null && detail.item.id == targetId && isDetailVaultExcluded(detail)) ||
            repository.isItemVaultIsolated(targetId)
        ) {
            val excluded = AiIndexStatusLoadResult(
                status = null,
                excludedByVault = true,
                offlineFallback = false,
                message = "Privacy Vault (e2ee_v1) items are strictly excluded from AI indexing.",
            )
            if (_uiState.value.selectedItemId == targetId && aiStatusGeneration.get() == gen) {
                _uiState.update {
                    it.copy(
                        aiIndexStatus = null,
                        isAiStatusLoading = false,
                        aiExcludedByVault = true,
                        aiStatusOfflineFallback = false,
                        aiStatusMessage = excluded.message,
                    )
                }
            }
            return excluded
        }
        _uiState.update {
            it.copy(
                isAiStatusLoading = true,
                aiExcludedByVault = false,
                aiStatusOfflineFallback = false,
                aiStatusMessage = null,
            )
        }
        val res = try {
            withContext(ioDispatcher) {
                repository.getAiIndexStatus(targetId)
            }
        } catch (err: CancellationException) {
            if (!isClosed.get() && aiStatusGeneration.get() == gen) {
                _uiState.update { it.copy(isAiStatusLoading = false) }
            }
            throw err
        } catch (err: Throwable) {
            if (!isClosed.get() && !_uiState.value.isAppLocked && aiStatusGeneration.get() == gen && _uiState.value.selectedItemId == targetId) {
                _uiState.update {
                    it.copy(
                        isAiStatusLoading = false,
                        aiStatusOfflineFallback = true,
                        aiStatusMessage = err.message ?: "Offline: AI index status unavailable.",
                    )
                }
            }
            return null
        }
        if (!isClosed.get() && !_uiState.value.isAppLocked && aiStatusGeneration.get() == gen && _uiState.value.selectedItemId == targetId) {
            _uiState.update {
                it.copy(
                    aiIndexStatus = res.status,
                    isAiStatusLoading = false,
                    aiExcludedByVault = res.excludedByVault,
                    aiStatusOfflineFallback = res.offlineFallback,
                    aiStatusMessage = res.message,
                )
            }
        }
        return res
    }

    fun triggerAiReindex() {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return
        }
        val itemId = _uiState.value.selectedItemId ?: return
        val detail = _uiState.value.selectedItemDetail
        if ((detail != null && detail.item.id == itemId && isDetailVaultExcluded(detail)) ||
            repository.isItemVaultIsolated(itemId)
        ) {
            cancelAiOperations()
            _uiState.update {
                it.copy(
                    aiIndexStatus = null,
                    lastAiReindexResult = null,
                    isAiStatusLoading = false,
                    isAiReindexing = false,
                    aiExcludedByVault = true,
                    aiStatusOfflineFallback = false,
                    aiStatusMessage = "Privacy Vault (e2ee_v1) items are strictly excluded from AI indexing.",
                )
            }
            return
        }
        cancelAiStatusFetch()
        activeAiReindexJob.getAndSet(null)?.cancel()
        val gen = aiReindexGeneration.incrementAndGet()
        _uiState.update {
            it.copy(
                isAiStatusLoading = false,
                isAiReindexing = true,
                aiExcludedByVault = false,
                aiStatusOfflineFallback = false,
                aiStatusMessage = null,
            )
        }
        val job = stateScope.launch {
            try {
                val res = repository.triggerAiReindex(itemId)
                if (!isClosed.get() && !_uiState.value.isAppLocked && aiReindexGeneration.get() == gen && _uiState.value.selectedItemId == itemId) {
                    applyAiReindexResult(res)
                }
            } catch (err: CancellationException) {
                if (!isClosed.get() && aiReindexGeneration.get() == gen) {
                    _uiState.update { it.copy(isAiReindexing = false) }
                }
                throw err
            } catch (err: Throwable) {
                if (!isClosed.get() && !_uiState.value.isAppLocked && aiReindexGeneration.get() == gen && _uiState.value.selectedItemId == itemId) {
                    _uiState.update {
                        it.copy(
                            isAiReindexing = false,
                            aiStatusOfflineFallback = true,
                            aiStatusMessage = err.message ?: "Offline: AI reindex failed.",
                        )
                    }
                }
            }
        }
        job.invokeOnCompletion {
            activeAiReindexJob.compareAndSet(job, null)
        }
        if (!activeAiReindexJob.compareAndSet(null, job)) {
            job.cancel()
        } else if (job.isCompleted || aiReindexGeneration.get() != gen) {
            activeAiReindexJob.compareAndSet(job, null)
            if (aiReindexGeneration.get() != gen) {
                job.cancel()
            }
        }
    }

    suspend fun triggerAiReindexNow(itemId: String? = _uiState.value.selectedItemId): AiReindexActionResult? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        val targetId = itemId?.trim()?.takeIf { it.isNotEmpty() } ?: return null
        cancelAiStatusFetch()
        activeAiReindexJob.getAndSet(null)?.cancel()
        val gen = aiReindexGeneration.incrementAndGet()
        val detail = _uiState.value.selectedItemDetail
        if ((detail != null && detail.item.id == targetId && isDetailVaultExcluded(detail)) ||
            repository.isItemVaultIsolated(targetId)
        ) {
            val excluded = AiReindexActionResult(
                result = null,
                excludedByVault = true,
                offlineFallback = false,
                message = "Privacy Vault (e2ee_v1) items are strictly excluded from AI indexing.",
            )
            if (_uiState.value.selectedItemId == targetId && aiReindexGeneration.get() == gen) {
                _uiState.update {
                    it.copy(
                        aiIndexStatus = null,
                        lastAiReindexResult = null,
                        isAiStatusLoading = false,
                        isAiReindexing = false,
                        aiExcludedByVault = true,
                        aiStatusOfflineFallback = false,
                        aiStatusMessage = excluded.message,
                    )
                }
            }
            return excluded
        }
        _uiState.update {
            it.copy(
                isAiStatusLoading = false,
                isAiReindexing = true,
                aiExcludedByVault = false,
                aiStatusOfflineFallback = false,
                aiStatusMessage = null,
            )
        }
        val res = try {
            withContext(ioDispatcher) {
                repository.triggerAiReindex(targetId)
            }
        } catch (err: CancellationException) {
            if (!isClosed.get() && aiReindexGeneration.get() == gen) {
                _uiState.update { it.copy(isAiReindexing = false) }
            }
            throw err
        } catch (err: Throwable) {
            if (!isClosed.get() && !_uiState.value.isAppLocked && aiReindexGeneration.get() == gen && _uiState.value.selectedItemId == targetId) {
                _uiState.update {
                    it.copy(
                        isAiReindexing = false,
                        aiStatusOfflineFallback = true,
                        aiStatusMessage = err.message ?: "Offline: AI reindex failed.",
                    )
                }
            }
            return null
        }
        if (!isClosed.get() && !_uiState.value.isAppLocked && aiReindexGeneration.get() == gen && _uiState.value.selectedItemId == targetId) {
            applyAiReindexResult(res)
        }
        return res
    }

    private fun applyAiReindexResult(res: AiReindexActionResult) {
        cancelAiStatusFetch()
        _uiState.update { current ->
            val updatedStatus = res.result?.let { actionRes ->
                val existing = current.aiIndexStatus
                if (existing != null) {
                    existing.copy(
                        aiIndexStatus = actionRes.aiIndexStatus,
                        policyReason = actionRes.reason ?: existing.policyReason,
                    )
                } else {
                    FfiAiIndexStatusResult(
                        itemId = actionRes.itemId,
                        aiIndexStatus = actionRes.aiIndexStatus,
                        aiEnabled = actionRes.queued,
                        policyReason = actionRes.reason,
                        revision = current.selectedItemDetail?.item?.revision ?: 1uL,
                        updatedAt = System.currentTimeMillis(),
                    )
                }
            } ?: current.aiIndexStatus
            current.copy(
                aiIndexStatus = if (res.excludedByVault) null else updatedStatus,
                lastAiReindexResult = res.result,
                isAiStatusLoading = false,
                isAiReindexing = false,
                aiExcludedByVault = res.excludedByVault,
                aiStatusOfflineFallback = res.offlineFallback,
                aiStatusMessage = res.message,
            )
        }
    }

    private fun launchAiStatusFetch(itemId: String): Job? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        val gen = cancelAiStatusFetch()
        _uiState.update {
            it.copy(
                isAiStatusLoading = true,
                aiExcludedByVault = false,
                aiStatusOfflineFallback = false,
                aiStatusMessage = null,
            )
        }
        val job = stateScope.launch {
            try {
                val res = repository.getAiIndexStatus(itemId)
                if (!isClosed.get() && !_uiState.value.isAppLocked && aiStatusGeneration.get() == gen && _uiState.value.selectedItemId == itemId) {
                    _uiState.update {
                        it.copy(
                            aiIndexStatus = res.status,
                            isAiStatusLoading = false,
                            aiExcludedByVault = res.excludedByVault,
                            aiStatusOfflineFallback = res.offlineFallback,
                            aiStatusMessage = res.message,
                        )
                    }
                }
            } catch (err: CancellationException) {
                if (!isClosed.get() && aiStatusGeneration.get() == gen) {
                    _uiState.update { it.copy(isAiStatusLoading = false) }
                }
                throw err
            } catch (err: Throwable) {
                if (!isClosed.get() && !_uiState.value.isAppLocked && aiStatusGeneration.get() == gen && _uiState.value.selectedItemId == itemId) {
                    _uiState.update {
                        it.copy(
                            isAiStatusLoading = false,
                            aiStatusOfflineFallback = true,
                            aiStatusMessage = err.message ?: "Offline: AI index status unavailable.",
                        )
                    }
                }
            }
        }
        job.invokeOnCompletion {
            activeAiStatusJob.compareAndSet(job, null)
        }
        if (!activeAiStatusJob.compareAndSet(null, job)) {
            job.cancel()
        } else if (job.isCompleted || aiStatusGeneration.get() != gen) {
            activeAiStatusJob.compareAndSet(job, null)
            if (aiStatusGeneration.get() != gen) {
                job.cancel()
            }
        }
        return job
    }

    private fun cancelAiStatusFetch(): Long {
        activeAiStatusJob.getAndSet(null)?.cancel()
        return aiStatusGeneration.incrementAndGet()
    }

    private fun cancelAiOperations() {
        aiStatusGeneration.incrementAndGet()
        aiReindexGeneration.incrementAndGet()
        activeAiStatusJob.getAndSet(null)?.cancel()
        activeAiReindexJob.getAndSet(null)?.cancel()
    }

    private fun isDetailVaultExcluded(detail: FfiItemDetail): Boolean {
        return detail.item.encryptionMode == FfiEncryptionMode.E2EE_V1 ||
            repository.isVaultFolder(detail.item.folderId)
    }

    fun toggleSidebar() {
        if (_uiState.value.isAppLocked) {
            return
        }
        _uiState.update { current ->
            val nextVisible = !current.isSidebarVisible
            val nextFocused = if (!nextVisible && current.focusedPane == WorkspacePaneFocus.SIDEBAR) {
                if (current.selectedItemId != null) WorkspacePaneFocus.EDITOR else WorkspacePaneFocus.LIST
            } else {
                current.focusedPane
            }
            current.copy(
                isSidebarVisible = nextVisible,
                focusedPane = nextFocused,
            )
        }
    }

    fun toggleInspector() {
        setInspectorVisible(!_uiState.value.isInspectorVisible, forceRefreshRevisions = false)
    }

    fun closeInspector() {
        setInspectorVisible(visible = false, forceRefreshRevisions = false)
    }

    fun openInspectorForRevisions() {
        setInspectorVisible(visible = true, forceRefreshRevisions = true)
    }

    private fun setInspectorVisible(visible: Boolean, forceRefreshRevisions: Boolean) {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return
        }
        val detail = _uiState.value.selectedItemDetail
        val isVaultExcluded = detail != null && isDetailVaultExcluded(detail)
        val syncConfigured = _uiState.value.syncConfigured
        val wasVisible = _uiState.value.isInspectorVisible
        _uiState.update {
            val nextFocused = if (!visible && it.focusedPane == WorkspacePaneFocus.INSPECTOR) {
                if (it.selectedItemId != null) WorkspacePaneFocus.EDITOR else null
            } else {
                it.focusedPane
            }
            it.copy(
                isInspectorVisible = visible,
                focusedPane = nextFocused,
                aiExcludedByVault = isVaultExcluded,
                aiStatusOfflineFallback = visible && detail != null && !isVaultExcluded && !syncConfigured,
                aiStatusMessage = when {
                    !visible || detail == null -> it.aiStatusMessage
                    isVaultExcluded -> "Privacy Vault (e2ee_v1) items are strictly excluded from AI indexing."
                    !syncConfigured -> "Offline: connect sync to load AI index status."
                    else -> null
                },
            )
        }
        if (visible && detail != null && (!wasVisible || forceRefreshRevisions)) {
            launchRevisionsLoad(detail.item.id)
        }
        if (visible && detail != null && !isVaultExcluded && syncConfigured && !wasVisible) {
            launchAiStatusFetch(detail.item.id)
        }
    }

    fun focusPane(pane: WorkspacePaneFocus) {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return
            }
            val dismissModalInspector =
                pane != WorkspacePaneFocus.INSPECTOR && _uiState.value.layoutMode != AdaptiveLayoutMode.EXPANDED
            if (pane == WorkspacePaneFocus.INSPECTOR) {
                setInspectorVisible(visible = true, forceRefreshRevisions = false)
            } else if (dismissModalInspector && _uiState.value.isInspectorVisible) {
                setInspectorVisible(visible = false, forceRefreshRevisions = false)
            }
            _uiState.update { current ->
                val nextCompactRoute = when (pane) {
                    WorkspacePaneFocus.SIDEBAR -> if (current.layoutMode == AdaptiveLayoutMode.COMPACT) {
                        CompactRoute.FOLDERS
                    } else {
                        current.compactRoute
                    }
                    WorkspacePaneFocus.LIST -> if (current.layoutMode == AdaptiveLayoutMode.COMPACT) {
                        CompactRoute.ITEM_LIST
                    } else {
                        current.compactRoute
                    }
                    WorkspacePaneFocus.EDITOR -> if (current.layoutMode == AdaptiveLayoutMode.COMPACT && current.selectedItemId != null) {
                        CompactRoute.EDITOR
                    } else {
                        current.compactRoute
                    }
                    WorkspacePaneFocus.INSPECTOR -> current.compactRoute
                }
                val nextSidebarVisible = when (pane) {
                    WorkspacePaneFocus.SIDEBAR -> if (current.layoutMode != AdaptiveLayoutMode.COMPACT) {
                        true
                    } else {
                        current.isSidebarVisible
                    }
                    else -> current.isSidebarVisible
                }
                val nextGraphVisible = when (pane) {
                    WorkspacePaneFocus.SIDEBAR, WorkspacePaneFocus.LIST ->
                        if (current.layoutMode == AdaptiveLayoutMode.COMPACT) false else current.isGraphVisible
                    WorkspacePaneFocus.EDITOR ->
                        if (current.selectedItemId != null) false else current.isGraphVisible
                    WorkspacePaneFocus.INSPECTOR -> current.isGraphVisible
                }
                val canFocusEditor = pane == WorkspacePaneFocus.EDITOR &&
                    current.selectedItemId != null &&
                    !current.editorDraft.isLocked
                current.copy(
                    focusedPane = pane,
                    focusRequestToken = current.focusRequestToken + 1L,
                    isSearchFocused = false,
                    isCommandPaletteVisible = false,
                    isSidebarVisible = nextSidebarVisible,
                    isInspectorVisible = when {
                        pane == WorkspacePaneFocus.INSPECTOR -> true
                        current.layoutMode != AdaptiveLayoutMode.EXPANDED -> false
                        else -> current.isInspectorVisible
                    },
                    isGraphVisible = nextGraphVisible,
                    compactRoute = nextCompactRoute,
                    editorDraft = current.editorDraft.copy(isFocused = canFocusEditor),
                )
            }
        }
    }

    fun navigateBack(): Boolean = navigateHistory(forward = false)

    fun navigateForward(): Boolean = navigateHistory(forward = true)

    private fun navigateHistory(forward: Boolean): Boolean {
        synchronized(editorDraftLock) {
            val current = _uiState.value
            if (isClosed.get() || current.isAppLocked) {
                return false
            }
            if (rejectIfVaultRotating()) {
                return false
            }
            val initialSource = if (forward) current.navigationForwardStack else current.navigationBackStack
            if (initialSource.isEmpty()) {
                return false
            }
            if (!saveCurrentDraft()) {
                return false
            }
            val latest = _uiState.value
            val previousId = latest.selectedItemId
            var backStack = latest.navigationBackStack.toMutableList()
            var forwardStack = latest.navigationForwardStack.toMutableList()
            var targetDetail: FfiItemDetail? = null
            var targetId: String? = null

            while (true) {
                val activeStack = if (forward) forwardStack else backStack
                if (activeStack.isEmpty()) {
                    break
                }
                val candidate = activeStack.removeAt(activeStack.lastIndex)
                if (candidate == previousId) {
                    continue
                }
                val detail = runCatching { repository.getItem(candidate) }.getOrNull()
                val isSelectable = detail != null && (detail.item.deletedAt == null || latest.trashOnly)
                if (isSelectable) {
                    targetDetail = detail
                    targetId = detail!!.item.id
                    break
                }
                backStack = filteringHistory(backStack, candidate).toMutableList()
                forwardStack = filteringHistory(forwardStack, candidate).toMutableList()
            }

            if (targetDetail == null || targetId == null) {
                _uiState.update { state ->
                    state.copy(
                        navigationBackStack = trimAdjacentTopHistory(backStack, state.selectedItemId),
                        navigationForwardStack = trimAdjacentTopHistory(forwardStack, state.selectedItemId),
                    )
                }
                return false
            }

            if (previousId != null) {
                if (forward) {
                    if (backStack.lastOrNull() != previousId) {
                        backStack.add(previousId)
                    }
                } else {
                    if (forwardStack.lastOrNull() != previousId) {
                        forwardStack.add(previousId)
                    }
                }
            }
            val cleanBack = trimAdjacentTopHistory(backStack, targetId)
            val cleanForward = trimAdjacentTopHistory(forwardStack, targetId)
            cancelRemoteItemResolution()
            return try {
                applyOpenedItemDetail(
                    detail = targetDetail,
                    recordHistory = false,
                    overrideBackStack = cleanBack,
                    overrideForwardStack = cleanForward,
                )
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = err.message ?: "Failed to open item") }
                false
            }
        }
    }

    private fun filteringHistory(stack: List<String>, removing: String): List<String> {
        val filtered = mutableListOf<String>()
        for (id in stack) {
            if (id == removing) {
                continue
            }
            if (filtered.lastOrNull() != id) {
                filtered.add(id)
            }
        }
        return filtered
    }

    private fun filteringHistorySet(stack: List<String>, removing: Set<String>): List<String> {
        if (removing.isEmpty()) {
            return stack
        }
        val filtered = mutableListOf<String>()
        for (id in stack) {
            if (id in removing) {
                continue
            }
            if (filtered.lastOrNull() != id) {
                filtered.add(id)
            }
        }
        return filtered
    }

    private fun trimAdjacentTopHistory(stack: List<String>, currentId: String?): List<String> {
        if (currentId == null || stack.isEmpty()) {
            return stack
        }
        var end = stack.size
        while (end > 0 && stack[end - 1] == currentId) {
            end -= 1
        }
        return if (end == stack.size) stack else stack.subList(0, end)
    }

    private fun isItemSelectable(detail: FfiItemDetail?, trashOnly: Boolean): Boolean {
        return detail != null && (detail.item.deletedAt == null || trashOnly)
    }

    private fun ensureSplitPanesVaultUnlockedLocked(): Boolean {
        val current = _uiState.value
        val vaultUnlocked = repository.isVaultUnlocked()
        val activeLocked = current.editorDraft.isLocked ||
            (current.selectedItemId != null && repository.isItemVaultIsolated(current.selectedItemId) && !vaultUnlocked)
        val secondaryLocked = current.secondaryPaneItemId != null &&
            repository.isItemVaultIsolated(current.secondaryPaneItemId) &&
            !vaultUnlocked
        if (activeLocked || secondaryLocked) {
            _uiState.update {
                it.copy(lastError = "Unlock Privacy Vault before using split panes with an encrypted item.")
            }
            return false
        }
        return true
    }

    private fun pruneInvalidTabsAndSplitLocked() {
        val current = _uiState.value
        val trashOnly = current.trashOnly
        val validTabs = mutableListOf<String>()
        val nextTitles = current.tabTitlesByItemId.toMutableMap()
        val invalidIds = mutableSetOf<String>()
        for (tabId in current.openTabItemIds) {
            val detail = runCatching { repository.getItem(tabId) }.getOrNull()
            if (isItemSelectable(detail, trashOnly)) {
                validTabs.add(tabId)
                if (detail != null && !detail.item.decryptionLocked) {
                    nextTitles[tabId] = detail.item.title
                } else {
                    nextTitles.remove(tabId)
                }
            } else {
                invalidIds.add(tabId)
                nextTitles.remove(tabId)
            }
        }
        var nextOrientation = current.splitPaneOrientation
        var nextActivePaneIndex = current.activeSplitPaneIndex
        var nextSecondaryId = current.secondaryPaneItemId
        var nextSecondaryDetail = current.secondaryPaneDetail
        if (nextOrientation != SplitPaneOrientation.NONE) {
            val activeDetail = current.selectedItemId?.let { runCatching { repository.getItem(it) }.getOrNull() }
            val secondaryDetail = nextSecondaryId?.let { runCatching { repository.getItem(it) }.getOrNull() }
            val activeInvalid = current.selectedItemId != null && !isItemSelectable(activeDetail, trashOnly)
            val secondaryInvalid = nextSecondaryId != null && !isItemSelectable(secondaryDetail, trashOnly)
            if (activeInvalid || secondaryInvalid) {
                nextOrientation = SplitPaneOrientation.NONE
                nextActivePaneIndex = 0
                nextSecondaryId = null
                nextSecondaryDetail = null
            } else {
                nextSecondaryDetail = secondaryDetail
            }
        }
        if (invalidIds.isNotEmpty() ||
            validTabs != current.openTabItemIds ||
            nextTitles != current.tabTitlesByItemId ||
            nextOrientation != current.splitPaneOrientation ||
            nextActivePaneIndex != current.activeSplitPaneIndex ||
            nextSecondaryId != current.secondaryPaneItemId ||
            nextSecondaryDetail != current.secondaryPaneDetail
        ) {
            _uiState.update { state ->
                state.copy(
                    openTabItemIds = validTabs,
                    tabTitlesByItemId = nextTitles,
                    navigationBackStack = trimAdjacentTopHistory(
                        filteringHistorySet(state.navigationBackStack, invalidIds),
                        state.selectedItemId,
                    ),
                    navigationForwardStack = trimAdjacentTopHistory(
                        filteringHistorySet(state.navigationForwardStack, invalidIds),
                        state.selectedItemId,
                    ),
                    splitPaneOrientation = nextOrientation,
                    activeSplitPaneIndex = nextActivePaneIndex,
                    secondaryPaneItemId = nextSecondaryId,
                    secondaryPaneDetail = nextSecondaryDetail,
                )
            }
        }
    }

    fun selectTab(itemId: String): Boolean {
        synchronized(editorDraftLock) {
            val current = _uiState.value
            if (isClosed.get() || current.isAppLocked) {
                return false
            }
            if (rejectIfVaultRotating()) {
                return false
            }
            val detail = runCatching { repository.getItem(itemId) }.getOrNull()
            if (!isItemSelectable(detail, current.trashOnly)) {
                _uiState.update { state ->
                    val collapseSplit = state.selectedItemId == itemId || state.secondaryPaneItemId == itemId
                    state.copy(
                        openTabItemIds = state.openTabItemIds.filterNot { it == itemId },
                        tabTitlesByItemId = state.tabTitlesByItemId - itemId,
                        navigationBackStack = trimAdjacentTopHistory(
                            filteringHistory(state.navigationBackStack, itemId),
                            if (state.selectedItemId == itemId) null else state.selectedItemId,
                        ),
                        navigationForwardStack = trimAdjacentTopHistory(
                            filteringHistory(state.navigationForwardStack, itemId),
                            if (state.selectedItemId == itemId) null else state.selectedItemId,
                        ),
                        splitPaneOrientation = if (collapseSplit) SplitPaneOrientation.NONE else state.splitPaneOrientation,
                        activeSplitPaneIndex = if (collapseSplit) 0 else state.activeSplitPaneIndex,
                        secondaryPaneItemId = if (collapseSplit) null else state.secondaryPaneItemId,
                        secondaryPaneDetail = if (collapseSplit) null else state.secondaryPaneDetail,
                    )
                }
                return false
            }
            if (itemId == current.selectedItemId) {
                selectItem(itemId)
                return true
            }
            if (!saveCurrentDraft()) {
                return false
            }
            cancelRemoteItemResolution()
            return try {
                applyOpenedItemDetail(detail)
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = err.message ?: "Failed to select tab") }
                false
            }
        }
    }

    fun cycleTab(forward: Boolean): Boolean {
        synchronized(editorDraftLock) {
            val current = _uiState.value
            if (isClosed.get() || current.isAppLocked) {
                return false
            }
            if (rejectIfVaultRotating()) {
                return false
            }
            pruneInvalidTabsAndSplitLocked()
            val latest = _uiState.value
            val tabs = latest.openTabItemIds
            if (tabs.isEmpty()) {
                return false
            }
            val currentId = latest.selectedItemId
            val currentIndex = if (currentId != null) tabs.indexOf(currentId) else -1
            if (tabs.size == 1 && currentIndex == 0) {
                return false
            }
            val step = if (forward) 1 else -1
            val targetId = if (currentIndex >= 0) {
                val nextIndex = (currentIndex + step + tabs.size) % tabs.size
                tabs[nextIndex]
            } else {
                if (forward) tabs.first() else tabs.last()
            }
            if (targetId == currentId) {
                return false
            }
            if (!saveCurrentDraft()) {
                return false
            }
            val detail = runCatching { repository.getItem(targetId) }.getOrNull()
            if (!isItemSelectable(detail, _uiState.value.trashOnly)) {
                pruneInvalidTabsAndSplitLocked()
                return false
            }
            cancelRemoteItemResolution()
            return try {
                applyOpenedItemDetail(detail)
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = err.message ?: "Failed to switch tab") }
                false
            }
        }
    }

    fun closeTab(itemId: String? = null): Boolean {
        synchronized(editorDraftLock) {
            val current = _uiState.value
            if (isClosed.get() || current.isAppLocked) {
                return false
            }
            if (rejectIfVaultRotating()) {
                return false
            }
            val targetId = itemId ?: current.selectedItemId ?: current.openTabItemIds.lastOrNull() ?: return false
            val removedIndex = current.openTabItemIds.indexOf(targetId)
            if (removedIndex < 0 && targetId != current.selectedItemId) {
                return false
            }
            if (targetId == current.selectedItemId) {
                if (!saveCurrentDraft()) {
                    return false
                }
            }
            val latest = _uiState.value
            val remaining = latest.openTabItemIds.filterNot { it == targetId }.toMutableList()
            val updatedTitles = latest.tabTitlesByItemId - targetId
            if (targetId != latest.selectedItemId) {
                _uiState.update { state ->
                    state.copy(
                        openTabItemIds = remaining,
                        tabTitlesByItemId = updatedTitles,
                    )
                }
                return true
            }
            var fallbackDetail: FfiItemDetail? = null
            var searchIndex = if (removedIndex >= 0) removedIndex else 0
            val prunedIds = mutableSetOf(targetId)
            while (remaining.isNotEmpty()) {
                val fallbackIndex = searchIndex.coerceAtMost(remaining.lastIndex)
                val candidateId = remaining[fallbackIndex]
                val candidateDetail = runCatching { repository.getItem(candidateId) }.getOrNull()
                if (isItemSelectable(candidateDetail, latest.trashOnly)) {
                    fallbackDetail = candidateDetail
                    break
                }
                remaining.removeAt(fallbackIndex)
                prunedIds.add(candidateId)
                searchIndex = fallbackIndex
            }
            val nextBack = trimAdjacentTopHistory(
                filteringHistorySet(latest.navigationBackStack, prunedIds),
                fallbackDetail?.item?.id,
            )
            val nextForward = trimAdjacentTopHistory(
                filteringHistorySet(latest.navigationForwardStack, prunedIds),
                fallbackDetail?.item?.id,
            )
            cancelRemoteItemResolution()
            _uiState.update { state ->
                val collapseSplit = fallbackDetail == null
                state.copy(
                    openTabItemIds = remaining,
                    tabTitlesByItemId = updatedTitles - prunedIds,
                    splitPaneOrientation = if (collapseSplit) SplitPaneOrientation.NONE else state.splitPaneOrientation,
                    activeSplitPaneIndex = if (collapseSplit) 0 else state.activeSplitPaneIndex,
                    secondaryPaneItemId = if (collapseSplit) null else state.secondaryPaneItemId,
                    secondaryPaneDetail = if (collapseSplit) null else state.secondaryPaneDetail,
                    compactRoute = if (fallbackDetail == null && state.layoutMode == AdaptiveLayoutMode.COMPACT) {
                        CompactRoute.ITEM_LIST
                    } else {
                        state.compactRoute
                    },
                )
            }
            return try {
                applyOpenedItemDetail(
                    detail = fallbackDetail,
                    recordHistory = false,
                    overrideBackStack = nextBack,
                    overrideForwardStack = nextForward,
                )
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = err.message ?: "Failed to close tab") }
                false
            }
        }
    }

    fun splitWindow(orientation: SplitPaneOrientation): Boolean {
        if (orientation == SplitPaneOrientation.NONE) {
            return deleteOtherWindows()
        }
        synchronized(editorDraftLock) {
            val current = _uiState.value
            if (isClosed.get() || current.isAppLocked) {
                return false
            }
            if (rejectIfVaultRotating()) {
                return false
            }
            if (!ensureSplitPanesVaultUnlockedLocked()) {
                return false
            }
            if (!saveCurrentDraft()) {
                return false
            }
            pruneInvalidTabsAndSplitLocked()
            _uiState.update { state ->
                if (state.splitPaneOrientation == SplitPaneOrientation.NONE) {
                    state.copy(
                        splitPaneOrientation = orientation,
                        activeSplitPaneIndex = 0,
                        secondaryPaneItemId = state.selectedItemId,
                        secondaryPaneDetail = state.selectedItemDetail,
                        isGraphVisible = if (state.selectedItemId != null) false else state.isGraphVisible,
                        compactRoute = if (state.layoutMode == AdaptiveLayoutMode.COMPACT && state.selectedItemId != null) {
                            CompactRoute.EDITOR
                        } else {
                            state.compactRoute
                        },
                    )
                } else {
                    state.copy(
                        splitPaneOrientation = orientation,
                        isGraphVisible = if (state.selectedItemId != null) false else state.isGraphVisible,
                    )
                }
            }
            return true
        }
    }

    fun deleteOtherWindows(): Boolean {
        synchronized(editorDraftLock) {
            val current = _uiState.value
            if (isClosed.get() || current.isAppLocked) {
                return false
            }
            if (rejectIfVaultRotating()) {
                return false
            }
            if (!ensureSplitPanesVaultUnlockedLocked()) {
                return false
            }
            if (!saveCurrentDraft()) {
                return false
            }
            pruneInvalidTabsAndSplitLocked()
            val wasSplit = _uiState.value.splitPaneOrientation != SplitPaneOrientation.NONE
            _uiState.update { state ->
                state.copy(
                    splitPaneOrientation = SplitPaneOrientation.NONE,
                    activeSplitPaneIndex = 0,
                    secondaryPaneItemId = null,
                    secondaryPaneDetail = null,
                )
            }
            return wasSplit
        }
    }

    fun otherWindow(): Boolean {
        synchronized(editorDraftLock) {
            val current = _uiState.value
            if (isClosed.get() || current.isAppLocked) {
                return false
            }
            if (rejectIfVaultRotating()) {
                return false
            }
            if (!ensureSplitPanesVaultUnlockedLocked()) {
                return false
            }
            if (!saveCurrentDraft()) {
                return false
            }
            pruneInvalidTabsAndSplitLocked()
            val latest = _uiState.value
            if (latest.splitPaneOrientation == SplitPaneOrientation.NONE) {
                return false
            }
            val previousActiveId = latest.selectedItemId
            val previousActiveDetail = latest.selectedItemDetail
            val targetId = latest.secondaryPaneItemId
            val nextPaneIndex = 1 - latest.activeSplitPaneIndex
            if (targetId == previousActiveId) {
                _uiState.update { state ->
                    state.copy(
                        activeSplitPaneIndex = nextPaneIndex,
                        secondaryPaneItemId = previousActiveId,
                        secondaryPaneDetail = previousActiveDetail,
                        focusedPane = WorkspacePaneFocus.EDITOR,
                        focusRequestToken = state.focusRequestToken + 1L,
                        isGraphVisible = false,
                        compactRoute = if (state.layoutMode == AdaptiveLayoutMode.COMPACT && previousActiveId != null) {
                            CompactRoute.EDITOR
                        } else {
                            state.compactRoute
                        },
                    )
                }
                return true
            }
            val targetDetail = targetId?.let { runCatching { repository.getItem(it) }.getOrNull() }
            if (targetId != null && !isItemSelectable(targetDetail, latest.trashOnly)) {
                _uiState.update { state ->
                    state.copy(
                        splitPaneOrientation = SplitPaneOrientation.NONE,
                        activeSplitPaneIndex = 0,
                        secondaryPaneItemId = null,
                        secondaryPaneDetail = null,
                    )
                }
                return false
            }
            cancelRemoteItemResolution()
            val applied = try {
                applyOpenedItemDetail(targetDetail, recordHistory = false)
            } catch (err: Throwable) {
                _uiState.update { it.copy(lastError = err.message ?: "Failed to switch split pane") }
                false
            }
            if (!applied) {
                return false
            }
            _uiState.update { state ->
                state.copy(
                    activeSplitPaneIndex = nextPaneIndex,
                    secondaryPaneItemId = previousActiveId,
                    secondaryPaneDetail = previousActiveDetail,
                    focusedPane = WorkspacePaneFocus.EDITOR,
                    focusRequestToken = state.focusRequestToken + 1L,
                    isGraphVisible = false,
                )
            }
            return true
        }
    }

    fun applyEditorFormattingCommand(commandId: String, argsJson: String? = null): Boolean {
        synchronized(editorDraftLock) {
            val current = _uiState.value
            val detail = current.selectedItemDetail
            if (isClosed.get() ||
                current.isAppLocked ||
                detail == null ||
                current.editorDraft.isLocked ||
                current.editorDraft.isReadOnly ||
                detail.item.deletedAt != null
            ) {
                return false
            }
            val kindSupported = when (commandId) {
                "editor.indent", "editor.outdent" -> supportsEditorIndent(detail.item.kind)
                "editor.toggle_bold", "editor.toggle_italic", "editor.toggle_code", "editor.insert_link" ->
                    supportsEditorMarkdownFormatting(detail.item.kind)
                else -> false
            }
            if (!kindSupported) {
                return false
            }
            val draft = current.editorDraft
            val transformed = EditorFormattingCommands.applyCommand(
                commandId = commandId,
                text = draft.content,
                selectionStart = draft.selectionStart,
                selectionEnd = draft.selectionEnd,
                count = 1,
                argsJson = argsJson,
            ) ?: return false
            if (transformed.patches.isEmpty()) {
                return false
            }
            val pendingEdit = EditorPendingEdit(
                token = nextEditorPendingEditToken(),
                detailSyncToken = draft.detailSyncToken,
                patches = transformed.patches,
                expectedContent = transformed.text,
                selectionStart = transformed.selectionStart,
                selectionEnd = transformed.selectionEnd,
            )
            _uiState.update { state ->
                val nextPendingEdits = (state.editorDraft.pendingEdits + pendingEdit).takeLast(MAX_PENDING_EDITOR_EDITS)
                val withDraft = state.copy(
                    editorDraft = state.editorDraft.copy(
                        content = transformed.text,
                        selectionStart = transformed.selectionStart,
                        selectionEnd = transformed.selectionEnd,
                        compositionStart = null,
                        compositionEnd = null,
                        pendingEdits = nextPendingEdits,
                    ),
                )
                if (withDraft.isEditorFindVisible || withDraft.editorFindQuery.isNotEmpty()) {
                    refreshEditorFindMatchesInState(withDraft, syncSelection = false)
                } else {
                    withDraft
                }
            }
            return true
        }
    }

    fun setEditorPresentationMode(mode: EditorPresentationMode) {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return
        }
        _uiState.update { current ->
            current.copy(
                editorPresentationMode = mode,
                lastNonSplitEditorMode = if (mode == EditorPresentationMode.SPLIT) {
                    current.lastNonSplitEditorMode
                } else {
                    mode
                },
                editorPresentationToken = current.editorPresentationToken + 1L,
            )
        }
    }

    fun toggleEditorPreview() {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return
        }
        _uiState.update { current ->
            val nextMode = when (current.editorPresentationMode) {
                EditorPresentationMode.LIVE_PREVIEW -> EditorPresentationMode.SOURCE
                EditorPresentationMode.SOURCE, EditorPresentationMode.SPLIT -> EditorPresentationMode.LIVE_PREVIEW
            }
            current.copy(
                editorPresentationMode = nextMode,
                lastNonSplitEditorMode = nextMode,
                editorPresentationToken = current.editorPresentationToken + 1L,
            )
        }
    }

    fun toggleEditorSplit() {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return
        }
        _uiState.update { current ->
            if (current.editorPresentationMode == EditorPresentationMode.SPLIT) {
                current.copy(
                    editorPresentationMode = current.lastNonSplitEditorMode,
                    editorPresentationToken = current.editorPresentationToken + 1L,
                )
            } else {
                current.copy(
                    lastNonSplitEditorMode = current.editorPresentationMode,
                    editorPresentationMode = EditorPresentationMode.SPLIT,
                    editorPresentationToken = current.editorPresentationToken + 1L,
                )
            }
        }
    }

    fun openEditorFind(
        includeReplace: Boolean = false,
        promptDirection: EditorFindDirection = EditorFindDirection.FORWARD,
    ) {
        synchronized(editorDraftLock) {
            val current = _uiState.value
            if (isClosed.get() || current.isAppLocked) {
                return
            }
            val detail = current.selectedItemDetail
            if (detail == null || current.editorDraft.isLocked || !supportsEditorFind(detail.item.kind)) {
                closeEditorFind()
                return
            }
            if (current.layoutMode != AdaptiveLayoutMode.EXPANDED && current.isInspectorVisible) {
                setInspectorVisible(visible = false, forceRefreshRevisions = false)
            }
            val canReplace = !current.editorDraft.isReadOnly && detail.item.deletedAt == null
            _uiState.update { state ->
                val isCompact = state.layoutMode == AdaptiveLayoutMode.COMPACT
                val opened = state.copy(
                    isSearchFocused = false,
                    compactRoute = if (isCompact) CompactRoute.EDITOR else state.compactRoute,
                    isGraphVisible = if (isCompact) false else state.isGraphVisible,
                    isEditorFindVisible = true,
                    isEditorReplaceVisible = (includeReplace || state.isEditorReplaceVisible) && canReplace,
                    editorFindPromptDirection = promptDirection,
                    editorFindRevealToken = state.editorFindRevealToken + 1L,
                    editorFindFocusNonce = state.editorFindFocusNonce + 1L,
                )
                refreshEditorFindMatchesInState(
                    state = opened,
                    syncSelection = opened.editorFindQuery.isNotEmpty(),
                )
            }
        }
    }

    fun closeEditorFind() {
        synchronized(editorDraftLock) {
            _uiState.update {
                it.copy(
                    isEditorFindVisible = false,
                    isEditorReplaceVisible = false,
                    editorFindPromptDirection = EditorFindDirection.FORWARD,
                    editorFindMatchRanges = emptyList(),
                    editorFindActiveMatchIndex = null,
                    editorFindMatchCount = 0,
                )
            }
        }
    }

    fun submitEditorFind(): Boolean {
        return when (_uiState.value.editorFindPromptDirection) {
            EditorFindDirection.FORWARD -> findNextEditorMatch()
            EditorFindDirection.BACKWARD -> findPreviousEditorMatch()
        }
    }

    fun toggleEditorReplaceVisible() {
        synchronized(editorDraftLock) {
            val current = _uiState.value
            val detail = current.selectedItemDetail
            if (isClosed.get() ||
                current.isAppLocked ||
                detail == null ||
                current.editorDraft.isLocked ||
                current.editorDraft.isReadOnly ||
                detail.item.deletedAt != null ||
                !supportsEditorFind(detail.item.kind)
            ) {
                return
            }
            if (!current.isEditorFindVisible) {
                openEditorFind(includeReplace = true)
            } else {
                _uiState.update { it.copy(isEditorReplaceVisible = !it.isEditorReplaceVisible) }
            }
        }
    }

    fun updateEditorFindQuery(query: String) {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return
            }
            _uiState.update { current ->
                val updated = current.copy(
                    editorFindQuery = query,
                    editorFindRevealToken = current.editorFindRevealToken + 1L,
                )
                refreshEditorFindMatchesInState(updated, syncSelection = true)
            }
        }
    }

    fun updateEditorReplaceQuery(replacement: String) {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return
            }
            _uiState.update { it.copy(editorReplaceQuery = replacement) }
        }
    }

    fun setEditorFindCaseSensitive(caseSensitive: Boolean) {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return
            }
            _uiState.update { current ->
                val updated = current.copy(
                    isEditorFindCaseSensitive = caseSensitive,
                    editorFindRevealToken = current.editorFindRevealToken + 1L,
                )
                refreshEditorFindMatchesInState(updated, syncSelection = true)
            }
        }
    }

    fun findNextEditorMatch(): Boolean {
        synchronized(editorDraftLock) {
            val current = _uiState.value
            val detail = current.selectedItemDetail
            if (isClosed.get() ||
                current.isAppLocked ||
                detail == null ||
                current.editorDraft.isLocked ||
                !supportsEditorFind(detail.item.kind)
            ) {
                return false
            }
            if (current.editorFindQuery.isEmpty()) {
                _uiState.update {
                    it.copy(
                        editorFindMatchRanges = emptyList(),
                        editorFindActiveMatchIndex = null,
                        editorFindMatchCount = 0,
                    )
                }
                return false
            }
            val matches = computeEditorFindMatches(
                text = current.editorDraft.content,
                query = current.editorFindQuery,
                caseSensitive = current.isEditorFindCaseSensitive,
            )
            if (matches.isEmpty()) {
                _uiState.update {
                    it.copy(
                        editorFindMatchRanges = emptyList(),
                        editorFindActiveMatchIndex = null,
                        editorFindMatchCount = 0,
                    )
                }
                return false
            }
            val selStart = current.editorDraft.selectionStart
            val selEnd = current.editorDraft.selectionEnd
            val matchedIdx = resolveSelectedMatchIndex(
                matches = matches,
                activeIdx = current.editorFindActiveMatchIndex,
                selStart = selStart,
                selEnd = selEnd,
            )
            val nextIndex = if (matchedIdx >= 0) {
                (matchedIdx + 1) % matches.size
            } else {
                matches.indexOfFirst { it.start >= selStart }.let { if (it >= 0) it else 0 }
            }
            val match = matches[nextIndex]
            _uiState.update { state ->
                state.copy(
                    editorFindMatchRanges = matches,
                    editorFindActiveMatchIndex = nextIndex,
                    editorFindMatchCount = matches.size,
                    editorFindRevealToken = state.editorFindRevealToken + 1L,
                    editorDraft = state.editorDraft.copy(
                        selectionStart = match.start,
                        selectionEnd = match.end,
                    ),
                )
            }
            return true
        }
    }

    fun findPreviousEditorMatch(): Boolean {
        synchronized(editorDraftLock) {
            val current = _uiState.value
            val detail = current.selectedItemDetail
            if (isClosed.get() ||
                current.isAppLocked ||
                detail == null ||
                current.editorDraft.isLocked ||
                !supportsEditorFind(detail.item.kind)
            ) {
                return false
            }
            if (current.editorFindQuery.isEmpty()) {
                _uiState.update {
                    it.copy(
                        editorFindMatchRanges = emptyList(),
                        editorFindActiveMatchIndex = null,
                        editorFindMatchCount = 0,
                    )
                }
                return false
            }
            val matches = computeEditorFindMatches(
                text = current.editorDraft.content,
                query = current.editorFindQuery,
                caseSensitive = current.isEditorFindCaseSensitive,
            )
            if (matches.isEmpty()) {
                _uiState.update {
                    it.copy(
                        editorFindMatchRanges = emptyList(),
                        editorFindActiveMatchIndex = null,
                        editorFindMatchCount = 0,
                    )
                }
                return false
            }
            val selStart = current.editorDraft.selectionStart
            val selEnd = current.editorDraft.selectionEnd
            val matchedIdx = resolveSelectedMatchIndex(
                matches = matches,
                activeIdx = current.editorFindActiveMatchIndex,
                selStart = selStart,
                selEnd = selEnd,
            )
            val prevIndex = if (matchedIdx >= 0) {
                (matchedIdx - 1 + matches.size) % matches.size
            } else {
                matches.indexOfLast { it.start < selStart }.let { if (it >= 0) it else matches.lastIndex }
            }
            val match = matches[prevIndex]
            _uiState.update { state ->
                state.copy(
                    editorFindMatchRanges = matches,
                    editorFindActiveMatchIndex = prevIndex,
                    editorFindMatchCount = matches.size,
                    editorFindRevealToken = state.editorFindRevealToken + 1L,
                    editorDraft = state.editorDraft.copy(
                        selectionStart = match.start,
                        selectionEnd = match.end,
                    ),
                )
            }
            return true
        }
    }

    private fun resolveSelectedMatchIndex(
        matches: List<EditorFindMatch>,
        activeIdx: Int?,
        selStart: Int,
        selEnd: Int,
    ): Int {
        if (activeIdx != null &&
            activeIdx in matches.indices &&
            matches[activeIdx].start == selStart &&
            matches[activeIdx].end == selEnd
        ) {
            return activeIdx
        }
        return if (activeIdx == null) {
            matches.indexOfFirst { it.start == selStart && it.end == selEnd }
        } else {
            -1
        }
    }

    fun replaceCurrentEditorMatch(): Boolean {
        synchronized(editorDraftLock) {
            val current = _uiState.value
            val detail = current.selectedItemDetail
            if (isClosed.get() ||
                current.isAppLocked ||
                detail == null ||
                current.editorDraft.isLocked ||
                current.editorDraft.isReadOnly ||
                detail.item.deletedAt != null ||
                !supportsEditorFind(detail.item.kind)
            ) {
                return false
            }
            val query = current.editorFindQuery
            if (query.isEmpty()) {
                _uiState.update {
                    it.copy(
                        editorFindMatchRanges = emptyList(),
                        editorFindActiveMatchIndex = null,
                        editorFindMatchCount = 0,
                    )
                }
                return false
            }
            val content = current.editorDraft.content
            val matches = computeEditorFindMatches(
                text = content,
                query = query,
                caseSensitive = current.isEditorFindCaseSensitive,
            )
            if (matches.isEmpty()) {
                _uiState.update {
                    it.copy(
                        editorFindMatchRanges = emptyList(),
                        editorFindActiveMatchIndex = null,
                        editorFindMatchCount = 0,
                    )
                }
                return false
            }
            val selStart = current.editorDraft.selectionStart
            val selEnd = current.editorDraft.selectionEnd
            val activeIdx = current.editorFindActiveMatchIndex
            val targetIndex = if (activeIdx != null &&
                activeIdx in matches.indices &&
                matches[activeIdx].start == selStart &&
                matches[activeIdx].end == selEnd
            ) {
                activeIdx
            } else {
                resolveActiveMatchIndex(matches, selStart, selEnd)
            }
            val target = matches[targetIndex]
            val replacement = current.editorReplaceQuery
            val updatedContent = buildString(content.length - (target.end - target.start) + replacement.length) {
                append(content, 0, target.start)
                append(replacement)
                append(content, target.end, content.length)
            }
            val postCursor = (target.start + replacement.length).coerceIn(0, updatedContent.length)
            val nextMatches = computeEditorFindMatches(
                text = updatedContent,
                query = query,
                caseSensitive = current.isEditorFindCaseSensitive,
            )
            val nextActiveIndex: Int?
            val nextSelStart: Int
            val nextSelEnd: Int
            if (nextMatches.isEmpty()) {
                nextActiveIndex = null
                nextSelStart = postCursor
                nextSelEnd = postCursor
            } else {
                val nextIdx = nextMatches.indexOfFirst { it.start >= postCursor }.let { if (it >= 0) it else 0 }
                nextActiveIndex = nextIdx
                nextSelStart = nextMatches[nextIdx].start
                nextSelEnd = nextMatches[nextIdx].end
            }
            val pendingEdit = EditorPendingEdit(
                token = nextEditorPendingEditToken(),
                detailSyncToken = current.editorDraft.detailSyncToken,
                patches = listOf(
                    EditorTextPatch(
                        start = target.start,
                        end = target.end,
                        replacement = replacement,
                    )
                ),
                expectedContent = updatedContent,
                selectionStart = nextSelStart,
                selectionEnd = nextSelEnd,
            )
            _uiState.update { state ->
                val nextPendingEdits = (state.editorDraft.pendingEdits + pendingEdit).takeLast(MAX_PENDING_EDITOR_EDITS)
                state.copy(
                    editorFindMatchRanges = nextMatches,
                    editorFindActiveMatchIndex = nextActiveIndex,
                    editorFindMatchCount = nextMatches.size,
                    editorFindRevealToken = state.editorFindRevealToken + 1L,
                    editorDraft = state.editorDraft.copy(
                        content = updatedContent,
                        selectionStart = nextSelStart,
                        selectionEnd = nextSelEnd,
                        compositionStart = null,
                        compositionEnd = null,
                        pendingEdits = nextPendingEdits,
                    ),
                )
            }
            return true
        }
    }

    fun replaceAllEditorMatches(): Int {
        synchronized(editorDraftLock) {
            val current = _uiState.value
            val detail = current.selectedItemDetail
            if (isClosed.get() ||
                current.isAppLocked ||
                detail == null ||
                current.editorDraft.isLocked ||
                current.editorDraft.isReadOnly ||
                detail.item.deletedAt != null ||
                !supportsEditorFind(detail.item.kind)
            ) {
                return 0
            }
            val query = current.editorFindQuery
            if (query.isEmpty()) {
                _uiState.update {
                    it.copy(
                        editorFindMatchRanges = emptyList(),
                        editorFindActiveMatchIndex = null,
                        editorFindMatchCount = 0,
                    )
                }
                return 0
            }
            val content = current.editorDraft.content
            val matches = computeEditorFindMatches(
                text = content,
                query = query,
                caseSensitive = current.isEditorFindCaseSensitive,
            )
            if (matches.isEmpty()) {
                _uiState.update {
                    it.copy(
                        editorFindMatchRanges = emptyList(),
                        editorFindActiveMatchIndex = null,
                        editorFindMatchCount = 0,
                    )
                }
                return 0
            }
            val replacement = current.editorReplaceQuery
            val updatedContent = buildString(content.length) {
                var cursor = 0
                for (match in matches) {
                    append(content, cursor, match.start)
                    append(replacement)
                    cursor = match.end
                }
                append(content, cursor, content.length)
            }
            val nextMatches = computeEditorFindMatches(
                text = updatedContent,
                query = query,
                caseSensitive = current.isEditorFindCaseSensitive,
            )
            val nextActiveIndex = if (nextMatches.isEmpty()) null else 0
            val nextSelStart = nextMatches.firstOrNull()?.start ?: 0
            val nextSelEnd = nextMatches.firstOrNull()?.end ?: 0
            val pendingEdit = EditorPendingEdit(
                token = nextEditorPendingEditToken(),
                detailSyncToken = current.editorDraft.detailSyncToken,
                patches = matches.map { match ->
                    EditorTextPatch(
                        start = match.start,
                        end = match.end,
                        replacement = replacement,
                    )
                },
                expectedContent = updatedContent,
                selectionStart = nextSelStart,
                selectionEnd = nextSelEnd,
            )
            _uiState.update { state ->
                val nextPendingEdits = (state.editorDraft.pendingEdits + pendingEdit).takeLast(MAX_PENDING_EDITOR_EDITS)
                state.copy(
                    editorFindMatchRanges = nextMatches,
                    editorFindActiveMatchIndex = nextActiveIndex,
                    editorFindMatchCount = nextMatches.size,
                    editorFindRevealToken = state.editorFindRevealToken + 1L,
                    editorDraft = state.editorDraft.copy(
                        content = updatedContent,
                        selectionStart = nextSelStart,
                        selectionEnd = nextSelEnd,
                        compositionStart = null,
                        compositionEnd = null,
                        pendingEdits = nextPendingEdits,
                    ),
                )
            }
            return matches.size
        }
    }

    private fun refreshEditorFindMatchesInState(
        state: WorkspaceUiState,
        syncSelection: Boolean,
    ): WorkspaceUiState {
        val detail = state.selectedItemDetail
        if (detail == null ||
            state.editorDraft.isLocked ||
            state.editorFindQuery.isEmpty() ||
            !supportsEditorFind(detail.item.kind)
        ) {
            return state.copy(
                editorFindMatchRanges = emptyList(),
                editorFindActiveMatchIndex = null,
                editorFindMatchCount = 0,
            )
        }
        val matches = computeEditorFindMatches(
            text = state.editorDraft.content,
            query = state.editorFindQuery,
            caseSensitive = state.isEditorFindCaseSensitive,
        )
        if (matches.isEmpty()) {
            return state.copy(
                editorFindMatchRanges = emptyList(),
                editorFindActiveMatchIndex = null,
                editorFindMatchCount = 0,
            )
        }
        val chosenIndex = resolveActiveMatchIndex(
            matches = matches,
            selectionStart = state.editorDraft.selectionStart,
            selectionEnd = state.editorDraft.selectionEnd,
            direction = state.editorFindPromptDirection,
        )
        val chosen = matches[chosenIndex]
        val nextDraft = if (syncSelection) {
            state.editorDraft.copy(
                selectionStart = chosen.start,
                selectionEnd = chosen.end,
            )
        } else {
            state.editorDraft
        }
        return state.copy(
            editorFindMatchRanges = matches,
            editorFindActiveMatchIndex = chosenIndex,
            editorFindMatchCount = matches.size,
            editorDraft = nextDraft,
        )
    }

    private fun computeEditorFindMatches(
        text: String,
        query: String,
        caseSensitive: Boolean,
    ): List<EditorFindMatch> {
        if (query.isEmpty() || text.isEmpty() || query.length > text.length) {
            return emptyList()
        }
        val matches = mutableListOf<EditorFindMatch>()
        var searchFrom = 0
        while (searchFrom <= text.length - query.length) {
            val idx = text.indexOf(query, startIndex = searchFrom, ignoreCase = !caseSensitive)
            if (idx < 0) {
                break
            }
            val end = idx + query.length
            matches.add(EditorFindMatch(start = idx, end = end))
            searchFrom = end.coerceAtLeast(idx + 1)
        }
        return matches
    }

    private fun resolveActiveMatchIndex(
        matches: List<EditorFindMatch>,
        selectionStart: Int,
        selectionEnd: Int,
        direction: EditorFindDirection = EditorFindDirection.FORWARD,
    ): Int {
        val exact = matches.indexOfFirst { it.start == selectionStart && it.end == selectionEnd }
        if (exact >= 0) {
            return exact
        }
        return when (direction) {
            EditorFindDirection.FORWARD -> {
                val atOrAfter = matches.indexOfFirst { it.start >= selectionStart }
                if (atOrAfter >= 0) atOrAfter else 0
            }
            EditorFindDirection.BACKWARD -> {
                val atOrBefore = matches.indexOfLast { it.start <= selectionStart }
                if (atOrBefore >= 0) atOrBefore else matches.lastIndex
            }
        }
    }

    fun openCommandPalette() {
        if (_uiState.value.isAppLocked) {
            return
        }
        _uiState.update { it.copy(isCommandPaletteVisible = true, commandPaletteQuery = "") }
    }

    fun closeCommandPalette() {
        _uiState.update { it.copy(isCommandPaletteVisible = false) }
    }

    fun updateCommandPaletteQuery(query: String) {
        _uiState.update { it.copy(commandPaletteQuery = query) }
    }

    fun openThemeStudio() {
        if (_uiState.value.isAppLocked) {
            return
        }
        _uiState.update { it.copy(isThemeStudioVisible = true, isCommandPaletteVisible = false) }
    }

    fun closeThemeStudio() {
        _uiState.update { it.copy(isThemeStudioVisible = false) }
    }

    fun openAuthSheet(tab: AuthSectionTab = AuthSectionTab.ACCOUNT) {
        if (_uiState.value.isAppLocked) {
            return
        }
        _uiState.update {
            it.copy(
                isAuthVisible = true,
                authInitialTab = tab,
                isCommandPaletteVisible = false,
            )
        }
    }

    fun closeAuthSheet() {
        _uiState.update { it.copy(isAuthVisible = false) }
    }

    fun openShareSheet() {
        if (_uiState.value.isAppLocked || _uiState.value.selectedItemDetail == null) {
            return
        }
        _uiState.update { it.copy(isShareSheetVisible = true, isCommandPaletteVisible = false) }
    }

    fun closeShareSheet() {
        _uiState.update { it.copy(isShareSheetVisible = false) }
    }

    private fun validateExportRequest(itemId: String): Pair<String, Boolean> {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            val msg = "Workspace is locked"
            _uiState.update { it.copy(lastError = msg) }
            throw IllegalStateException(msg)
        }
        val trimmedId = itemId.trim()
        if (trimmedId.isEmpty()) {
            val msg = "Item id must not be empty"
            _uiState.update { it.copy(lastError = msg) }
            throw IllegalArgumentException(msg)
        }
        val knownItem = _uiState.value.selectedItemDetail?.item?.takeIf { it.id == trimmedId }
            ?: _uiState.value.items.firstOrNull { it.id == trimmedId }
            ?: runCatching { repository.getItem(trimmedId)?.item }.getOrNull()
        val isVaultIsolated = knownItem != null && (
            knownItem.decryptionLocked ||
                knownItem.encryptionMode == FfiEncryptionMode.E2EE_V1 ||
                repository.isVaultFolder(knownItem.folderId)
            )
        if (knownItem != null &&
            (knownItem.decryptionLocked || (isVaultIsolated && !(_uiState.value.vaultUnlocked && repository.isVaultUnlocked())))
        ) {
            throw FfiException.VaultLocked("Unlock Privacy Vault before exporting this item.")
        }
        return trimmedId to isVaultIsolated
    }

    fun openExportSheet(): Boolean {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return false
        }
        val pending = _uiState.value.pendingRemoteKeymapOverrides
        if (pending != null) {
            val commandsText = if (pending.sensitiveCommands.isEmpty()) {
                "sensitive commands"
            } else {
                pending.sensitiveCommands.joinToString(", ")
            }
            _uiState.update {
                it.copy(
                    isCommandPaletteVisible = false,
                    lastError = "Remote keymap overrides pending approval ($commandsText) block item.export.",
                )
            }
            return false
        }
        if (rejectIfVaultRotating()) {
            return false
        }
        val targetItemId: String
        val targetFormat: ExportFormat
        synchronized(editorDraftLock) {
            val current = _uiState.value
            val detail = current.selectedItemDetail ?: return false
            if (current.editorDraft.isDirty && current.editorDraft.itemId == detail.item.id) {
                if (!saveCurrentDraft()) {
                    return false
                }
            }
            targetItemId = _uiState.value.selectedItemDetail?.item?.id ?: detail.item.id
            targetFormat = _uiState.value.exportFormat
        }
        val gen = cancelExportPreparation()
        synchronized(editorDraftLock) {
            completedSafExportRequest = null
        }
        _uiState.update {
            it.copy(
                isExportSheetVisible = true,
                isCommandPaletteVisible = false,
                isPreparingExport = true,
                isWritingExport = false,
                preparedExport = null,
                exportStatusMessage = null,
                exportError = null,
                exportVaultLockedError = false,
                lastError = null,
            )
        }
        launchExportPreparation(
            itemId = targetItemId,
            format = targetFormat,
            generation = gen,
        )
        return true
    }

    fun closeExportSheet() {
        cancelExportPreparation()
        synchronized(editorDraftLock) {
            retainedPendingExportRequest = null
            completedSafExportRequest = null
            _uiState.update {
                it.copy(
                    isExportSheetVisible = false,
                    isPreparingExport = false,
                    isWritingExport = false,
                    preparedExport = null,
                    exportStatusMessage = null,
                    exportError = null,
                    exportVaultLockedError = false,
                    pendingExportRequest = null,
                )
            }
        }
    }

    fun setPendingExportRequest(request: PendingExportRequest) {
        val normalizedItemId = request.itemId.trim()
        if (normalizedItemId.isEmpty()) {
            clearPendingExportRequest()
            return
        }
        val normalizedRequest = request.copy(
            itemId = normalizedItemId,
            destinationUri = request.destinationUri?.trim()?.takeIf { it.isNotEmpty() },
            destinationLabel = request.destinationLabel?.trim()?.takeIf { it.isNotEmpty() },
        )
        synchronized(editorDraftLock) {
            retainedPendingExportRequest = normalizedRequest
            completedSafExportRequest = null
            _uiState.update { current ->
                if (current.isAppLocked) {
                    current.copy(pendingExportRequest = null)
                } else {
                    current.copy(pendingExportRequest = normalizedRequest)
                }
            }
        }
    }

    fun retainPendingExportDestination(
        destinationUri: String,
        destinationLabel: String? = null,
    ): Boolean {
        val trimmedUri = destinationUri.trim().takeIf { it.isNotEmpty() } ?: return false
        val trimmedLabel = destinationLabel?.trim()?.takeIf { it.isNotEmpty() }
        synchronized(editorDraftLock) {
            val existing = retainedPendingExportRequest ?: return false
            val updated = existing.copy(
                destinationUri = trimmedUri,
                destinationLabel = trimmedLabel,
            )
            retainedPendingExportRequest = updated
            _uiState.update { current ->
                if (current.isAppLocked) {
                    current.copy(pendingExportRequest = null)
                } else {
                    current.copy(pendingExportRequest = updated)
                }
            }
            return true
        }
    }

    fun currentPendingExportRequest(): PendingExportRequest? {
        return synchronized(editorDraftLock) {
            retainedPendingExportRequest
        }
    }

    fun clearPendingExportRequest() {
        synchronized(editorDraftLock) {
            retainedPendingExportRequest = null
            completedSafExportRequest = null
            _uiState.update { it.copy(pendingExportRequest = null) }
        }
    }

    fun consumeCompletedExportRequestIfMatches(request: PendingExportRequest): Boolean {
        synchronized(editorDraftLock) {
            val completed = completedSafExportRequest ?: return false
            if (completed == request) {
                completedSafExportRequest = null
                return true
            }
            return false
        }
    }

    fun selectExportFormat(format: ExportFormat): Job? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        val itemId = _uiState.value.selectedItemDetail?.item?.id ?: _uiState.value.selectedItemId
        if (_uiState.value.exportFormat == format &&
            _uiState.value.preparedExport != null &&
            _uiState.value.exportError == null
        ) {
            return null
        }
        val gen = cancelExportPreparation()
        synchronized(editorDraftLock) {
            completedSafExportRequest = null
        }
        _uiState.update {
            it.copy(
                exportFormat = format,
                preparedExport = null,
                exportStatusMessage = null,
                exportError = null,
                exportVaultLockedError = false,
                isPreparingExport = it.isExportSheetVisible && itemId != null,
            )
        }
        if (!_uiState.value.isExportSheetVisible || itemId == null) {
            return null
        }
        return launchExportPreparation(
            itemId = itemId,
            format = format,
            generation = gen,
        )
    }

    fun retryExportPreparation(): Job? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        val current = _uiState.value
        val itemId = current.selectedItemDetail?.item?.id ?: current.selectedItemId ?: return null
        val gen = cancelExportPreparation()
        synchronized(editorDraftLock) {
            completedSafExportRequest = null
        }
        _uiState.update {
            it.copy(
                isPreparingExport = true,
                preparedExport = null,
                exportStatusMessage = null,
                exportError = null,
                exportVaultLockedError = false,
            )
        }
        return launchExportPreparation(
            itemId = itemId,
            format = current.exportFormat,
            generation = gen,
        )
    }

    suspend fun exportItemNow(
        itemId: String,
        format: ExportFormat,
    ): ExportedItem {
        val (trimmedId, preVaultIsolated) = validateExportRequest(itemId)
        synchronized(editorDraftLock) {
            val current = _uiState.value
            if (current.editorDraft.isDirty && current.editorDraft.itemId == trimmedId) {
                if (!saveCurrentDraft()) {
                    throw IllegalStateException(_uiState.value.lastError ?: "Failed to save draft before export.")
                }
            }
        }
        val postFlushCheck = validateExportRequest(trimmedId)
        val vaultIsolated = preVaultIsolated || postFlushCheck.second
        val exported = try {
            withContext(ioDispatcher) {
                exportItemExecutor?.invoke(trimmedId, format) ?: repository.exportItem(trimmedId, format)
            }
        } catch (err: CancellationException) {
            throw err
        } catch (err: Throwable) {
            _uiState.update { it.copy(lastError = unwrapFfiErrorMessage(err)) }
            throw err
        }
        if (isClosed.get() || _uiState.value.isAppLocked) {
            val msg = "Workspace is locked"
            _uiState.update { it.copy(lastError = msg) }
            throw IllegalStateException(msg)
        }
        if (vaultIsolated && !(_uiState.value.vaultUnlocked && repository.isVaultUnlocked())) {
            val err = FfiException.VaultLocked("Unlock Privacy Vault before exporting this item.")
            _uiState.update { it.copy(lastError = unwrapFfiErrorMessage(err)) }
            throw err
        }
        _uiState.update { it.copy(lastError = null) }
        return exported
    }

    suspend fun exportSelectedItemNow(
        format: ExportFormat = _uiState.value.exportFormat,
    ): ExportedItem {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            val msg = "Workspace is locked"
            _uiState.update { it.copy(lastError = msg) }
            throw IllegalStateException(msg)
        }
        val itemId = _uiState.value.selectedItemDetail?.item?.id
            ?: _uiState.value.selectedItemId
            ?: run {
                val msg = "No item selected"
                _uiState.update { it.copy(lastError = msg) }
                throw IllegalStateException(msg)
            }
        return exportItemNow(itemId, format)
    }

    suspend fun writePreparedExport(
        destinationLabel: String? = null,
        writeBytes: suspend (ByteArray) -> Unit,
    ): Boolean {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return false
        }
        val snapshot = _uiState.value
        val pending = synchronized(editorDraftLock) { retainedPendingExportRequest }
        val itemId = pending?.itemId
            ?: snapshot.selectedItemDetail?.item?.id
            ?: snapshot.selectedItemId
            ?: return false
        val format = pending?.format ?: snapshot.exportFormat
        return executeExportWrite(
            request = PendingExportRequest(
                itemId = itemId,
                format = format,
                destinationUri = pending?.destinationUri,
                destinationLabel = destinationLabel ?: pending?.destinationLabel,
            ),
            writeBytes = writeBytes,
        )
    }

    suspend fun writePendingExport(
        request: PendingExportRequest,
        writeBytes: suspend (ByteArray) -> Unit,
    ): Boolean {
        val normalizedItemId = request.itemId.trim()
        if (normalizedItemId.isEmpty()) {
            clearPendingExportRequest()
            return false
        }
        val normalizedRequest = request.copy(
            itemId = normalizedItemId,
            destinationUri = request.destinationUri?.trim()?.takeIf { it.isNotEmpty() },
            destinationLabel = request.destinationLabel?.trim()?.takeIf { it.isNotEmpty() },
        )
        if (isClosed.get()) {
            return false
        }
        if (_uiState.value.isAppLocked) {
            synchronized(editorDraftLock) {
                retainedPendingExportRequest = normalizedRequest
                _uiState.update { it.copy(pendingExportRequest = null) }
            }
            return false
        }
        return executeExportWrite(normalizedRequest, writeBytes)
    }

    suspend fun resumePendingExport(
        writeBytes: suspend (ByteArray) -> Unit,
    ): Boolean {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return false
        }
        val request = synchronized(editorDraftLock) { retainedPendingExportRequest } ?: return false
        return executeExportWrite(request, writeBytes)
    }

    private suspend fun executeExportWrite(
        request: PendingExportRequest,
        writeBytes: suspend (ByteArray) -> Unit,
    ): Boolean {
        val key = ExportWriteKey(
            itemId = request.itemId,
            format = request.format,
            destinationUri = request.destinationUri,
        )
        while (true) {
            var joinExisting: Deferred<Boolean>? = null
            var waitConflictingUri: Deferred<Boolean>? = null
            var startedEntry: ActiveExportWrite? = null
            synchronized(editorDraftLock) {
                if (isClosed.get()) {
                    return false
                }
                retainedPendingExportRequest = request
                completedSafExportRequest = null
                if (_uiState.value.isAppLocked) {
                    _uiState.update { it.copy(pendingExportRequest = null) }
                    return false
                }
                val currentLockEpoch = appLockEpoch.get()
                val existing = activeExportWrites[key]
                if (existing != null && existing.lockEpoch == currentLockEpoch && !existing.deferred.isCompleted) {
                    joinExisting = existing.deferred
                } else {
                    val conflictingUriEntry = if (request.destinationUri != null) {
                        activeExportWrites.values.firstOrNull { entry ->
                            entry.key.destinationUri == request.destinationUri && !entry.deferred.isCompleted
                        }
                    } else {
                        null
                    }
                    if (conflictingUriEntry != null) {
                        waitConflictingUri = conflictingUriEntry.deferred
                    } else {
                        val writeGeneration = exportWriteGeneration.incrementAndGet()
                        val deferred = stateScope.async {
                            performExportWrite(
                                request = request,
                                writeGeneration = writeGeneration,
                                lockEpoch = currentLockEpoch,
                                writeBytes = writeBytes,
                            )
                        }
                        val entry = ActiveExportWrite(
                            key = key,
                            lockEpoch = currentLockEpoch,
                            writeGeneration = writeGeneration,
                            deferred = deferred,
                        )
                        activeExportWrites[key] = entry
                        deferred.invokeOnCompletion {
                            synchronized(editorDraftLock) {
                                if (activeExportWrites[key] === entry) {
                                    activeExportWrites.remove(key)
                                }
                            }
                        }
                        startedEntry = entry
                    }
                }
            }
            if (joinExisting != null) {
                return joinExisting!!.await()
            }
            if (waitConflictingUri != null) {
                runCatching { waitConflictingUri!!.await() }
                currentCoroutineContext().ensureActive()
                continue
            }
            return startedEntry!!.deferred.await()
        }
    }

    private suspend fun performExportWrite(
        request: PendingExportRequest,
        writeGeneration: Long,
        lockEpoch: Long,
        writeBytes: suspend (ByteArray) -> Unit,
    ): Boolean {
        var reusablePrepared: ExportedItem? = null
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked || appLockEpoch.get() != lockEpoch) {
                return false
            }
            val current = _uiState.value
            if (current.selectedItemId != request.itemId || current.selectedItemDetail?.item?.id != request.itemId) {
                val canSwitch = !current.editorDraft.isDirty ||
                    current.editorDraft.itemId == null ||
                    current.editorDraft.itemId == request.itemId ||
                    saveCurrentDraft()
                if (canSwitch) {
                    val targetDetail = runCatching { repository.getItem(request.itemId) }.getOrNull()
                    if (targetDetail != null) {
                        applyOpenedItemDetail(targetDetail, clearPendingExport = false)
                    }
                }
            }
            cancelExportPreparation()
            val afterSelect = _uiState.value
            val isTargetSelected = afterSelect.selectedItemId == request.itemId &&
                afterSelect.selectedItemDetail?.item?.id == request.itemId
            reusablePrepared = afterSelect.preparedExport.takeIf {
                it != null &&
                    isTargetSelected &&
                    afterSelect.exportFormat == request.format &&
                    !afterSelect.editorDraft.isDirty &&
                    !afterSelect.exportVaultLockedError
            }
            if (isTargetSelected) {
                _uiState.update {
                    it.copy(
                        isExportSheetVisible = true,
                        exportFormat = request.format,
                        preparedExport = reusablePrepared,
                        isPreparingExport = false,
                        isWritingExport = true,
                        exportStatusMessage = null,
                        exportError = null,
                        exportVaultLockedError = false,
                    )
                }
            }
        }
        try {
            val exported = reusablePrepared ?: exportItemNow(request.itemId, request.format)
            val (_, vaultIsolated) = validateExportRequest(request.itemId)
            withContext(ioDispatcher) {
                writeBytes(exported.bytes)
            }
            if (isClosed.get() || _uiState.value.isAppLocked || appLockEpoch.get() != lockEpoch) {
                return false
            }
            if (vaultIsolated && !(_uiState.value.vaultUnlocked && repository.isVaultUnlocked())) {
                throw FfiException.VaultLocked("Unlock Privacy Vault before exporting this item.")
            }
            val label = request.destinationLabel?.trim()?.takeIf { it.isNotEmpty() }
            val message = if (label != null && label != exported.filename) {
                "Exported ${exported.filename} to $label."
            } else {
                "Exported ${exported.filename}."
            }
            synchronized(editorDraftLock) {
                if (isClosed.get() || _uiState.value.isAppLocked || appLockEpoch.get() != lockEpoch) {
                    return false
                }
                if (retainedPendingExportRequest == request) {
                    retainedPendingExportRequest = null
                }
                if (request.destinationUri != null) {
                    completedSafExportRequest = request
                }
                val current = _uiState.value
                val isLatestWrite = exportWriteGeneration.get() == writeGeneration
                val matchesActiveSheet = current.selectedItemId == request.itemId &&
                    current.selectedItemDetail?.item?.id == request.itemId &&
                    current.isExportSheetVisible &&
                    current.exportFormat == request.format
                if (matchesActiveSheet && isLatestWrite) {
                    _uiState.update {
                        it.copy(
                            isExportSheetVisible = true,
                            exportFormat = request.format,
                            preparedExport = exported,
                            isPreparingExport = false,
                            isWritingExport = false,
                            exportStatusMessage = message,
                            exportError = null,
                            exportVaultLockedError = false,
                            pendingExportRequest = null,
                            lastError = null,
                        )
                    }
                } else {
                    _uiState.update {
                        it.copy(
                            isWritingExport = if (isLatestWrite) false else it.isWritingExport,
                            pendingExportRequest = if (it.pendingExportRequest == request) null else it.pendingExportRequest,
                        )
                    }
                }
            }
            return true
        } catch (err: CancellationException) {
            synchronized(editorDraftLock) {
                if (!isClosed.get() &&
                    !_uiState.value.isAppLocked &&
                    appLockEpoch.get() == lockEpoch &&
                    exportWriteGeneration.get() == writeGeneration
                ) {
                    if (retainedPendingExportRequest == request) {
                        retainedPendingExportRequest = null
                    }
                    _uiState.update {
                        it.copy(
                            isWritingExport = false,
                            pendingExportRequest = if (it.pendingExportRequest == request) null else it.pendingExportRequest,
                        )
                    }
                }
            }
            throw err
        } catch (err: Throwable) {
            val isVaultLocked = err is FfiException.VaultLocked
            val msg = unwrapFfiErrorMessage(err)
            synchronized(editorDraftLock) {
                if (!isClosed.get() && !_uiState.value.isAppLocked && appLockEpoch.get() == lockEpoch) {
                    if (retainedPendingExportRequest == request) {
                        retainedPendingExportRequest = null
                    }
                    val current = _uiState.value
                    val isLatestWrite = exportWriteGeneration.get() == writeGeneration
                    val matchesActiveSheet = current.selectedItemId == request.itemId &&
                        current.selectedItemDetail?.item?.id == request.itemId &&
                        current.isExportSheetVisible &&
                        current.exportFormat == request.format
                    if (matchesActiveSheet && isLatestWrite) {
                        _uiState.update {
                            it.copy(
                                isWritingExport = false,
                                isExportSheetVisible = true,
                                exportFormat = request.format,
                                exportStatusMessage = null,
                                exportError = msg,
                                exportVaultLockedError = isVaultLocked,
                                pendingExportRequest = null,
                            )
                        }
                    } else {
                        _uiState.update {
                            val clearPending = if (it.pendingExportRequest == request) {
                                null
                            } else {
                                it.pendingExportRequest
                            }
                            val nextLastError = if (it.selectedItemDetail == null && isLatestWrite) {
                                msg
                            } else {
                                it.lastError
                            }
                            it.copy(
                                isWritingExport = if (isLatestWrite) false else it.isWritingExport,
                                pendingExportRequest = clearPending,
                                lastError = nextLastError,
                            )
                        }
                    }
                }
            }
            return false
        }
    }

    private fun launchExportPreparation(
        itemId: String,
        format: ExportFormat,
        generation: Long,
    ): Job {
        val job = stateScope.launch {
            try {
                val (trimmedId, vaultIsolated) = validateExportRequest(itemId)
                val exported = exportItemExecutor?.invoke(trimmedId, format)
                    ?: repository.exportItem(trimmedId, format)
                if (isClosed.get() ||
                    _uiState.value.isAppLocked ||
                    exportGeneration.get() != generation ||
                    !_uiState.value.isExportSheetVisible ||
                    _uiState.value.selectedItemId != trimmedId ||
                    _uiState.value.exportFormat != format
                ) {
                    return@launch
                }
                if (vaultIsolated && !(_uiState.value.vaultUnlocked && repository.isVaultUnlocked())) {
                    throw FfiException.VaultLocked("Unlock Privacy Vault before exporting this item.")
                }
                _uiState.update { current ->
                    if (exportGeneration.get() == generation &&
                        !current.isAppLocked &&
                        current.isExportSheetVisible &&
                        current.selectedItemId == trimmedId &&
                        current.exportFormat == format
                    ) {
                        current.copy(
                            isPreparingExport = false,
                            preparedExport = exported,
                            exportError = null,
                            exportVaultLockedError = false,
                        )
                    } else {
                        current
                    }
                }
            } catch (err: CancellationException) {
                if (!isClosed.get() && exportGeneration.get() == generation) {
                    _uiState.update { it.copy(isPreparingExport = false) }
                }
                throw err
            } catch (err: Throwable) {
                val isVaultLocked = err is FfiException.VaultLocked
                val msg = unwrapFfiErrorMessage(err)
                if (!isClosed.get() &&
                    !_uiState.value.isAppLocked &&
                    exportGeneration.get() == generation &&
                    _uiState.value.isExportSheetVisible &&
                    _uiState.value.selectedItemId == itemId &&
                    _uiState.value.exportFormat == format
                ) {
                    _uiState.update {
                        it.copy(
                            isPreparingExport = false,
                            preparedExport = null,
                            exportError = msg,
                            exportVaultLockedError = isVaultLocked,
                        )
                    }
                }
            }
        }
        job.invokeOnCompletion {
            activeExportJob.compareAndSet(job, null)
        }
        if (!activeExportJob.compareAndSet(null, job)) {
            job.cancel()
        } else if (job.isCompleted || exportGeneration.get() != generation) {
            activeExportJob.compareAndSet(job, null)
            if (exportGeneration.get() != generation) {
                job.cancel()
            }
        }
        return job
    }

    private fun cancelExportPreparation(): Long {
        activeExportJob.getAndSet(null)?.cancel()
        return exportGeneration.incrementAndGet()
    }

    fun openConfigSheet() {
        if (_uiState.value.isAppLocked) {
            return
        }
        _uiState.update { it.copy(isConfigSheetVisible = true, isCommandPaletteVisible = false) }
    }

    fun closeConfigSheet() {
        _uiState.update { it.copy(isConfigSheetVisible = false) }
    }

    fun clearAiGlobalPolicyError() {
        _uiState.update {
            it.copy(
                aiGlobalPolicyError = null,
                aiGlobalPolicyConflict = null,
            )
        }
    }

    fun clearConfigError() {
        _uiState.update {
            it.copy(
                configError = null,
                configConflict = null,
            )
        }
    }

    fun getCachedConfig(key: String): FfiConfigEntry? {
        check(!isClosed.get() && !_uiState.value.isAppLocked) { "Workspace is locked" }
        return repository.getCachedConfig(key)
    }

    fun listCachedConfigs(prefix: String? = null): List<FfiConfigEntry> {
        check(!isClosed.get() && !_uiState.value.isAppLocked) { "Workspace is locked" }
        val entries = repository.listCachedConfigs(prefix)
        if (prefix == null && !isClosed.get() && !_uiState.value.isAppLocked) {
            _uiState.update { it.copy(cachedConfigs = entries) }
        }
        return entries
    }

    fun getCachedAiGlobalEnabled(): FfiAiGlobalPolicy {
        check(!isClosed.get() && !_uiState.value.isAppLocked) { "Workspace is locked" }
        val policy = repository.getCachedAiGlobalEnabled()
        val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(_uiState.value.cachedConfigs)
        if (!isClosed.get() && !_uiState.value.isAppLocked) {
            _uiState.update {
                it.copy(
                    aiGlobalPolicy = policy,
                    aiGlobalPolicyIsCachedFallback = policy.configured,
                    cachedConfigs = entries,
                )
            }
        }
        return policy
    }

    fun setLocalAiGlobalEnabled(
        enabled: Boolean,
        baseRevision: ULong? = null,
    ): FfiAiGlobalPolicy {
        check(!isClosed.get() && !_uiState.value.isAppLocked) { "Workspace is locked" }
        if (baseRevision == 0uL) {
            val err = IllegalArgumentException("Base revision must be at least 1.")
            _uiState.update { it.copy(aiGlobalPolicyError = err.message) }
            throw err
        }
        activeAiGlobalPolicyWriteJob.getAndSet(null)?.cancel()
        aiGlobalPolicyWriteGeneration.incrementAndGet()
        aiGlobalPolicyWriteStateVersion.incrementAndGet()
        val endpointEpoch = syncEndpointEpoch.get()
        val lockEpoch = appLockEpoch.get()
        val repoEndpointGen = repository.currentConfigEndpointGeneration()
        val repoMutationEpoch = repository.currentConfigMutationEpoch()
        _uiState.update {
            it.copy(
                isUpdatingAiGlobalPolicy = false,
                aiGlobalPolicyConflict = null,
                aiGlobalPolicyError = null,
                aiGlobalPolicyMessage = null,
            )
        }
        return try {
            val policy = repository.setLocalAiGlobalEnabled(
                enabled = enabled,
                baseRevision = baseRevision,
                expectedEndpointGeneration = repoEndpointGen,
                expectedMutationEpoch = repoMutationEpoch,
            )
            if (!isClosed.get() && !_uiState.value.isAppLocked && syncEndpointEpoch.get() == endpointEpoch && appLockEpoch.get() == lockEpoch) {
                aiGlobalPolicyWriteStateVersion.incrementAndGet()
                val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(_uiState.value.cachedConfigs)
                val outbox = runCatching { repository.outboxPendingCount() }.getOrDefault(_uiState.value.outboxPending)
                _uiState.update {
                    it.copy(
                        aiGlobalPolicy = policy,
                        aiGlobalPolicyIsCachedFallback = true,
                        aiGlobalPolicyConflict = null,
                        aiGlobalPolicyError = null,
                        aiGlobalPolicyMessage = "Saved AI policy locally (pending sync).",
                        cachedConfigs = entries,
                        outboxPending = outbox,
                        lastError = null,
                    )
                }
            }
            policy
        } catch (err: FfiException.Conflict) {
            val msg = unwrapFfiErrorMessage(err)
            if (!isClosed.get() && !_uiState.value.isAppLocked && syncEndpointEpoch.get() == endpointEpoch && appLockEpoch.get() == lockEpoch) {
                aiGlobalPolicyWriteStateVersion.incrementAndGet()
                _uiState.update {
                    it.copy(
                        aiGlobalPolicyConflict = msg,
                        aiGlobalPolicyError = msg,
                    )
                }
            }
            throw err
        } catch (err: Throwable) {
            val msg = unwrapFfiErrorMessage(err)
            if (!isClosed.get() && !_uiState.value.isAppLocked && syncEndpointEpoch.get() == endpointEpoch && appLockEpoch.get() == lockEpoch) {
                aiGlobalPolicyWriteStateVersion.incrementAndGet()
                _uiState.update { it.copy(aiGlobalPolicyError = msg) }
            }
            throw err
        }
    }

    fun refreshAiGlobalPolicy(): Job? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        val prep = prepareAiGlobalPolicyRead() ?: return null
        if (!prep.syncConfigured) {
            loadCachedAiPolicyFallback(
                notice = "Sync not configured — using cached AI policy.",
                readGeneration = prep.readGen,
                writeStateAtStart = prep.writeStateAtStart,
                endpointEpoch = prep.endpointEpoch,
                lockEpoch = prep.lockEpoch,
            )
            return null
        }
        val job = stateScope.launch {
            executeGetAiGlobalEnabled(prep)
        }
        job.invokeOnCompletion {
            activeAiGlobalPolicyReadJob.compareAndSet(job, null)
            if (aiGlobalPolicyReadGeneration.get() == prep.readGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isLoadingAiGlobalPolicy = false) }
            }
        }
        if (!activeAiGlobalPolicyReadJob.compareAndSet(null, job)) {
            job.cancel()
        } else if (job.isCompleted || aiGlobalPolicyReadGeneration.get() != prep.readGen) {
            activeAiGlobalPolicyReadJob.compareAndSet(job, null)
            if (aiGlobalPolicyReadGeneration.get() != prep.readGen) {
                job.cancel()
            }
        }
        return job
    }

    suspend fun getAiGlobalEnabledNow(): FfiAiGlobalPolicy {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return defaultAiGlobalPolicy()
        }
        val prep = prepareAiGlobalPolicyRead() ?: return defaultAiGlobalPolicy()
        if (!prep.syncConfigured) {
            return loadCachedAiPolicyFallback(
                notice = "Sync not configured — using cached AI policy.",
                readGeneration = prep.readGen,
                writeStateAtStart = prep.writeStateAtStart,
                endpointEpoch = prep.endpointEpoch,
                lockEpoch = prep.lockEpoch,
            )
        }
        return try {
            executeGetAiGlobalEnabled(prep)
        } finally {
            if (aiGlobalPolicyReadGeneration.get() == prep.readGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isLoadingAiGlobalPolicy = false) }
            }
        }
    }

    fun setAiGlobalEnabled(
        enabled: Boolean,
        baseRevision: ULong? = null,
    ): Job? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        if (baseRevision == 0uL) {
            _uiState.update { it.copy(aiGlobalPolicyError = "Base revision must be at least 1.") }
            return null
        }
        val prep = prepareAiGlobalPolicyWrite(baseRevision) ?: return null
        val job = stateScope.launch {
            executeSetAiGlobalEnabled(enabled, prep)
        }
        job.invokeOnCompletion {
            activeAiGlobalPolicyWriteJob.compareAndSet(job, null)
            if (aiGlobalPolicyWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isUpdatingAiGlobalPolicy = false) }
            }
        }
        if (!activeAiGlobalPolicyWriteJob.compareAndSet(null, job)) {
            job.cancel()
        } else if (job.isCompleted || aiGlobalPolicyWriteGeneration.get() != prep.writeGen) {
            activeAiGlobalPolicyWriteJob.compareAndSet(job, null)
            if (aiGlobalPolicyWriteGeneration.get() != prep.writeGen) {
                job.cancel()
            }
        }
        return job
    }

    suspend fun setAiGlobalEnabledNow(
        enabled: Boolean,
        baseRevision: ULong? = null,
    ): FfiAiGlobalPolicy? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        if (baseRevision == 0uL) {
            _uiState.update { it.copy(aiGlobalPolicyError = "Base revision must be at least 1.") }
            return null
        }
        val prep = prepareAiGlobalPolicyWrite(baseRevision) ?: return null
        return try {
            executeSetAiGlobalEnabled(enabled, prep)
        } finally {
            if (aiGlobalPolicyWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isUpdatingAiGlobalPolicy = false) }
            }
        }
    }

    fun refreshRemoteConfig(key: String): Job? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        val prep = prepareConfigRead(key) ?: return null
        if (!prep.syncConfigured) {
            loadCachedConfigFallback(
                key = prep.trimmedKey,
                noticePrefix = "Sync not configured",
                readGeneration = prep.readGen,
                writeStateAtStart = prep.writeStateAtStart,
                endpointEpoch = prep.endpointEpoch,
                lockEpoch = prep.lockEpoch,
            )
            return null
        }
        val job = stateScope.launch {
            executeGetRemoteConfig(prep)
        }
        job.invokeOnCompletion {
            activeConfigReadJob.compareAndSet(job, null)
            if (configReadGeneration.get() == prep.readGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isLoadingConfig = false) }
            }
        }
        if (!activeConfigReadJob.compareAndSet(null, job)) {
            job.cancel()
        } else if (job.isCompleted || configReadGeneration.get() != prep.readGen) {
            activeConfigReadJob.compareAndSet(job, null)
            if (configReadGeneration.get() != prep.readGen) {
                job.cancel()
            }
        }
        return job
    }

    suspend fun getRemoteConfigNow(key: String): FfiConfigEntry? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        val prep = prepareConfigRead(key) ?: return null
        if (!prep.syncConfigured) {
            return loadCachedConfigFallback(
                key = prep.trimmedKey,
                noticePrefix = "Sync not configured",
                readGeneration = prep.readGen,
                writeStateAtStart = prep.writeStateAtStart,
                endpointEpoch = prep.endpointEpoch,
                lockEpoch = prep.lockEpoch,
            )
        }
        return try {
            executeGetRemoteConfig(prep)
        } finally {
            if (configReadGeneration.get() == prep.readGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isLoadingConfig = false) }
            }
        }
    }

    fun saveRemoteConfig(
        key: String,
        valueJson: String,
        baseRevision: ULong? = null,
    ): Job? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        if (baseRevision == 0uL) {
            _uiState.update { it.copy(configError = "Base revision must be at least 1.") }
            return null
        }
        val prep = prepareConfigWrite(key, baseRevision) ?: return null
        if (!prep.syncConfigured) {
            _uiState.update {
                it.copy(
                    isSavingConfig = false,
                    configError = "Sync not configured — connect to a server to update remote config.",
                )
            }
            return null
        }
        val job = stateScope.launch {
            executePutRemoteConfig(valueJson, prep)
        }
        job.invokeOnCompletion {
            activeConfigWriteJob.compareAndSet(job, null)
            if (configWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isSavingConfig = false) }
            }
        }
        if (!activeConfigWriteJob.compareAndSet(null, job)) {
            job.cancel()
        } else if (job.isCompleted || configWriteGeneration.get() != prep.writeGen) {
            activeConfigWriteJob.compareAndSet(job, null)
            if (configWriteGeneration.get() != prep.writeGen) {
                job.cancel()
            }
        }
        return job
    }

    suspend fun putRemoteConfigNow(
        key: String,
        valueJson: String,
        baseRevision: ULong? = null,
    ): FfiConfigEntry? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        if (baseRevision == 0uL) {
            _uiState.update { it.copy(configError = "Base revision must be at least 1.") }
            return null
        }
        val prep = prepareConfigWrite(key, baseRevision) ?: return null
        if (!prep.syncConfigured) {
            _uiState.update {
                it.copy(
                    isSavingConfig = false,
                    configError = "Sync not configured — connect to a server to update remote config.",
                )
            }
            return null
        }
        return try {
            executePutRemoteConfig(valueJson, prep)
        } finally {
            if (configWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isSavingConfig = false) }
            }
        }
    }

    fun filteredCommands(): List<FfiCommandDescriptor> {
        val state = _uiState.value
        val trimmed = state.commandPaletteQuery.trim().lowercase()
        if (trimmed.isEmpty()) {
            return state.commands
        }
        return state.commands
            .mapNotNull { cmd ->
                val score = scoreCommand(cmd, trimmed) ?: return@mapNotNull null
                cmd to score
            }
            .sortedWith(
                compareByDescending<Pair<FfiCommandDescriptor, Int>> { it.second }
                    .thenBy { it.first.title.length }
                    .thenBy { it.first.id }
            )
            .map { it.first }
    }

    fun dispatchCommand(commandId: String) {
        if (_uiState.value.isAppLocked) {
            return
        }
        _uiState.update { it.copy(lastDispatchedCommandId = commandId) }
        when (commandId) {
            "nav.command_palette", "emacs.execute_extended_command" -> {
                openCommandPalette()
                return
            }
            "app.settings" -> {
                openThemeStudio()
                return
            }
            "app.auth" -> {
                openAuthSheet(AuthSectionTab.ACCOUNT)
                return
            }
            "app.lock_app" -> {
                runCatching { lockApp() }
                return
            }
            "app.lock_vault" -> lockVault()
            "nav.toggle_sidebar" -> toggleSidebar()
            "nav.toggle_inspector" -> toggleInspector()
            "nav.focus_sidebar" -> focusPane(WorkspacePaneFocus.SIDEBAR)
            "nav.focus_list" -> focusPane(WorkspacePaneFocus.LIST)
            "nav.focus_editor" -> focusPane(WorkspacePaneFocus.EDITOR)
            "nav.focus_inspector" -> focusPane(WorkspacePaneFocus.INSPECTOR)
            "nav.back" -> navigateBack()
            "nav.forward" -> navigateForward()
            "nav.next_tab", "emacs.switch_buffer" -> cycleTab(forward = true)
            "nav.prev_tab" -> cycleTab(forward = false)
            "nav.close_tab", "emacs.kill_buffer" -> closeTab()
            "emacs.split_window_below" -> splitWindow(SplitPaneOrientation.BELOW)
            "emacs.split_window_right" -> splitWindow(SplitPaneOrientation.RIGHT)
            "emacs.delete_other_windows" -> deleteOtherWindows()
            "emacs.other_window" -> otherWindow()
            "nav.quick_open", "nav.search", "emacs.find_file" -> focusWorkspaceSearch()
            "editor.toggle_bold",
            "editor.toggle_italic",
            "editor.toggle_code",
            "editor.insert_link",
            "editor.indent",
            "editor.outdent" -> applyEditorFormattingCommand(commandId)
            "editor.find" -> {
                val current = _uiState.value
                val detail = current.selectedItemDetail
                if (detail != null && !current.editorDraft.isLocked && supportsEditorFind(detail.item.kind)) {
                    openEditorFind(includeReplace = false)
                } else {
                    closeEditorFind()
                    focusWorkspaceSearch()
                }
            }
            "editor.find_next" -> {
                val current = _uiState.value
                val detail = current.selectedItemDetail
                if (detail != null && !current.editorDraft.isLocked && supportsEditorFind(detail.item.kind)) {
                    if (current.editorFindQuery.isEmpty()) {
                        openEditorFind(includeReplace = false)
                    } else {
                        findNextEditorMatch()
                    }
                }
            }
            "editor.find_prev" -> {
                val current = _uiState.value
                val detail = current.selectedItemDetail
                if (detail != null && !current.editorDraft.isLocked && supportsEditorFind(detail.item.kind)) {
                    if (current.editorFindQuery.isEmpty()) {
                        openEditorFind(includeReplace = false)
                    } else {
                        findPreviousEditorMatch()
                    }
                }
            }
            "emacs.isearch_forward" -> handleEmacsIsearch(forward = true)
            "emacs.isearch_backward" -> handleEmacsIsearch(forward = false)
            "emacs.keyboard_quit" -> {
                performEmacsKeyboardQuit()
                return
            }
            "vim.search_forward" -> handleVimSearch(forward = true)
            "vim.search_backward" -> handleVimSearch(forward = false)
            "vim.search_next" -> handleVimSearchRepeat(reverse = false)
            "vim.search_prev" -> handleVimSearchRepeat(reverse = true)
            "editor.replace" -> {
                val current = _uiState.value
                val detail = current.selectedItemDetail
                if (detail != null &&
                    !current.editorDraft.isLocked &&
                    !current.editorDraft.isReadOnly &&
                    detail.item.deletedAt == null &&
                    supportsEditorFind(detail.item.kind)
                ) {
                    if (!current.isEditorFindVisible) {
                        openEditorFind(includeReplace = true)
                    } else {
                        if (current.layoutMode != AdaptiveLayoutMode.EXPANDED && current.isInspectorVisible) {
                            setInspectorVisible(visible = false, forceRefreshRevisions = false)
                        }
                        _uiState.update {
                            val isCompact = it.layoutMode == AdaptiveLayoutMode.COMPACT
                            it.copy(
                                isEditorReplaceVisible = true,
                                editorFindPromptDirection = EditorFindDirection.FORWARD,
                                compactRoute = if (isCompact) CompactRoute.EDITOR else it.compactRoute,
                                isGraphVisible = if (isCompact) false else it.isGraphVisible,
                            )
                        }
                        if (current.editorFindQuery.isNotEmpty()) {
                            replaceCurrentEditorMatch()
                        }
                    }
                }
            }
            "editor.toggle_preview", "emacs.toggle_preview" -> toggleEditorPreview()
            "editor.toggle_split" -> toggleEditorSplit()
            "item.new" -> createNote()
            "item.save", "emacs.save_buffer" -> saveCurrentDraft()
            "item.pin_toggle" -> togglePinSelectedItem()
            "item.revisions" -> openInspectorForRevisions()
            "item.share" -> {
                openShareSheet()
                return
            }
            "item.export" -> {
                openExportSheet()
                return
            }
            "item.delete" -> deleteSelectedItem()
            "sync.trigger" -> triggerSyncAsync()
        }
        closeCommandPalette()
    }

    private fun performEmacsKeyboardQuit() {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return
            }
            _uiState.update { state ->
                val maxLen = state.editorDraft.content.length
                val collapsedSelection = minOf(
                    state.editorDraft.selectionStart,
                    state.editorDraft.selectionEnd,
                ).coerceIn(0, maxLen)
                state.copy(
                    isEditorFindVisible = false,
                    isEditorReplaceVisible = false,
                    editorFindPromptDirection = EditorFindDirection.FORWARD,
                    editorFindMatchRanges = emptyList(),
                    editorFindActiveMatchIndex = null,
                    editorFindMatchCount = 0,
                    isCommandPaletteVisible = false,
                    editorDraft = state.editorDraft.copy(
                        selectionStart = collapsedSelection,
                        selectionEnd = collapsedSelection,
                    ),
                    emacsKeyboardQuitToken = state.emacsKeyboardQuitToken + 1L,
                )
            }
        }
    }

    private fun handleEmacsIsearch(forward: Boolean) {
        val current = _uiState.value
        val detail = current.selectedItemDetail
        if (detail == null || current.editorDraft.isLocked || !supportsEditorFind(detail.item.kind)) {
            closeEditorFind()
            focusWorkspaceSearch()
            return
        }
        if (!current.isEditorFindVisible || current.editorFindQuery.isEmpty()) {
            openEditorFind(includeReplace = false, promptDirection = EditorFindDirection.FORWARD)
            return
        }
        if (current.editorFindPromptDirection != EditorFindDirection.FORWARD) {
            _uiState.update { it.copy(editorFindPromptDirection = EditorFindDirection.FORWARD) }
        }
        if (forward) {
            findNextEditorMatch()
        } else {
            findPreviousEditorMatch()
        }
    }

    private fun handleVimSearch(forward: Boolean) {
        val direction = if (forward) EditorFindDirection.FORWARD else EditorFindDirection.BACKWARD
        _uiState.update { it.copy(vimSearchDirection = direction) }
        val current = _uiState.value
        val detail = current.selectedItemDetail
        if (detail != null && !current.editorDraft.isLocked && supportsEditorFind(detail.item.kind)) {
            openEditorFind(includeReplace = false, promptDirection = direction)
        } else {
            closeEditorFind()
            focusWorkspaceSearch()
        }
    }

    private fun handleVimSearchRepeat(reverse: Boolean) {
        val current = _uiState.value
        val detail = current.selectedItemDetail
        if (detail == null || current.editorDraft.isLocked || !supportsEditorFind(detail.item.kind)) {
            return
        }
        val effectiveDirection = if (reverse) {
            current.vimSearchDirection.opposite()
        } else {
            current.vimSearchDirection
        }
        if (current.editorFindQuery.isEmpty()) {
            openEditorFind(includeReplace = false, promptDirection = effectiveDirection)
            return
        }
        when (effectiveDirection) {
            EditorFindDirection.FORWARD -> findNextEditorMatch()
            EditorFindDirection.BACKWARD -> findPreviousEditorMatch()
        }
    }

    private fun focusWorkspaceSearch() {
        _uiState.update { current ->
            val isCompact = current.layoutMode == AdaptiveLayoutMode.COMPACT
            val isExpanded = current.layoutMode == AdaptiveLayoutMode.EXPANDED
            current.copy(
                isSearchFocused = true,
                searchFocusRequestToken = current.searchFocusRequestToken + 1L,
                compactRoute = if (isCompact) CompactRoute.ITEM_LIST else current.compactRoute,
                isGraphVisible = if (isCompact) false else current.isGraphVisible,
                isInspectorVisible = if (isExpanded) current.isInspectorVisible else false,
                focusedPane = if (!isExpanded && current.focusedPane == WorkspacePaneFocus.INSPECTOR) {
                    null
                } else {
                    current.focusedPane
                },
                editorDraft = current.editorDraft.copy(isFocused = false),
            )
        }
    }

    fun selectTheme(themeId: String) {
        if (_uiState.value.isAppLocked) {
            return
        }
        try {
            val resolved = repository.setActiveTheme(themeId)
            val outbox = repository.outboxPendingCount()
            _uiState.update {
                it.copy(
                    activeTheme = resolved,
                    outboxPending = outbox,
                    lastError = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update { it.copy(lastError = err.message ?: "Failed to apply theme") }
        }
    }

    fun previewTheme(resolved: FfiResolvedTheme) {
        if (_uiState.value.isAppLocked) {
            return
        }
        _uiState.update { it.copy(activeTheme = resolved) }
    }

    fun resolveCustomThemeJson(json: String): FfiResolvedTheme {
        return repository.resolveCustomTheme(json)
    }

    fun saveCustomTheme(
        id: String,
        json: String,
        activate: Boolean = true,
    ): FfiResolvedTheme {
        if (_uiState.value.isAppLocked) {
            throw IllegalStateException("Workspace is locked")
        }
        val saved = repository.saveCustomThemeJson(id = id, json = json, activate = activate)
        val customThemes = runCatching { repository.loadCustomThemes() }.getOrDefault(emptyList())
        val outbox = repository.outboxPendingCount()
        _uiState.update { current ->
            current.copy(
                activeTheme = if (activate) saved else current.activeTheme,
                customThemes = customThemes,
                outboxPending = outbox,
                lastError = null,
            )
        }
        return saved
    }

    fun bindKeymapBridge(bridge: AndroidKeymapBridge) {
        val current = _uiState.value
        val mode = if (current.isAppLocked) FfiKeymapMode.DEFAULT else current.keymapMode
        val overrides = if (current.isAppLocked) null else current.keymapOverridesJson
        val locallyApproved = if (current.isAppLocked) false else current.isActiveKeymapOverridesLocallyApproved
        synchronized(keymapBridgesLock) {
            boundKeymapBridges.add(bridge)
        }
        runCatching { bridge.applyConfig(mode, overrides, locallyApproved) }
    }

    fun unbindKeymapBridge(bridge: AndroidKeymapBridge) {
        synchronized(keymapBridgesLock) {
            boundKeymapBridges.remove(bridge)
        }
    }

    private fun notifyKeymapBridges(
        mode: FfiKeymapMode,
        overridesJson: String?,
        locallyApproved: Boolean,
    ) {
        val snapshot = synchronized(keymapBridgesLock) { boundKeymapBridges.toList() }
        for (bridge in snapshot) {
            runCatching { bridge.applyConfig(mode, overridesJson, locallyApproved) }
        }
    }

    fun validateKeymapOverridesJson(json: String): String? {
        return try {
            repository.validateKeymapOverridesJson(json)
            null
        } catch (err: Throwable) {
            unwrapFfiErrorMessage(err)
        }
    }

    fun approvePendingRemoteKeymapOverrides(): PendingRemoteKeymapOverrides? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        val pending = synchronized(keymapApprovalLock) {
            val currentPending = _uiState.value.pendingRemoteKeymapOverrides ?: return null
            try {
                repository.validateRemoteKeymapOverridesJson(currentPending.valueJson, locallyApproved = true)
            } catch (err: Throwable) {
                _uiState.update { it.copy(keymapConfigError = unwrapFfiErrorMessage(err)) }
                return null
            }
            val state = repository.loadKeymapApprovalState()
            val nextState = state.copy(
                approved = KeymapApprovalRecord(
                    revision = currentPending.revision,
                    payloadDigest = currentPending.payloadDigest,
                ),
                rejected = null,
                approvedOverridesJson = currentPending.valueJson,
                activeOverridesLocallyApproved = true,
                pendingLocalSavePayloadDigest = null,
            )
            repository.saveKeymapApprovalState(nextState)
            currentPending
        }
        var appliedMode = FfiKeymapMode.DEFAULT
        _uiState.update { current ->
            appliedMode = current.keymapMode
            current.copy(
                pendingRemoteKeymapOverrides = null,
                keymapOverridesJson = pending.valueJson,
                isActiveKeymapOverridesLocallyApproved = true,
                keymapConfigError = null,
                keymapConfigConflict = null,
                keymapConfigStatusMessage = "Approved remote keymap.overrides (rev ${pending.revision}).",
            )
        }
        notifyKeymapBridges(appliedMode, pending.valueJson, locallyApproved = true)
        return pending
    }

    fun dismissPendingRemoteKeymapOverrides(): PendingRemoteKeymapOverrides? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        var restoredJson: String? = null
        var restoredLocallyApproved = false
        val pending = synchronized(keymapApprovalLock) {
            val currentPending = _uiState.value.pendingRemoteKeymapOverrides ?: return null
            val state = repository.loadKeymapApprovalState()
            val nextState = state.copy(
                rejected = KeymapApprovalRecord(
                    revision = currentPending.revision,
                    payloadDigest = currentPending.payloadDigest,
                ),
            )
            repository.saveKeymapApprovalState(nextState)
            restoredJson = nextState.approvedOverridesJson
            restoredLocallyApproved = nextState.activeOverridesLocallyApproved
            currentPending
        }
        var appliedMode = FfiKeymapMode.DEFAULT
        _uiState.update { current ->
            appliedMode = current.keymapMode
            current.copy(
                pendingRemoteKeymapOverrides = null,
                keymapOverridesJson = restoredJson,
                isActiveKeymapOverridesLocallyApproved = restoredLocallyApproved,
                keymapConfigError = null,
                keymapConfigConflict = null,
                keymapConfigStatusMessage = "Dismissed remote keymap.overrides (rev ${pending.revision}); keeping previous overrides.",
            )
        }
        notifyKeymapBridges(appliedMode, restoredJson, locallyApproved = restoredLocallyApproved)
        return pending
    }

    fun clearKeymapConfigError() {
        _uiState.update {
            it.copy(
                keymapConfigError = null,
                keymapConfigConflict = null,
            )
        }
    }

    fun setKeymapMode(mode: FfiKeymapMode) {
        if (_uiState.value.isAppLocked) {
            return
        }
        try {
            val applied = repository.setKeymapMode(mode)
            val entry = runCatching { repository.getCachedConfig(TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY) }.getOrNull()
            val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(_uiState.value.cachedConfigs)
            val outbox = repository.outboxPendingCount()
            keymapWriteGeneration.incrementAndGet()
            keymapWriteStateVersion.incrementAndGet()
            val currentState = _uiState.value
            val overridesJson = currentState.keymapOverridesJson
            val overridesLocallyApproved = currentState.isActiveKeymapOverridesLocallyApproved
            _uiState.update {
                it.copy(
                    keymapMode = applied,
                    keymapModeEntry = entry,
                    keymapConfigError = null,
                    keymapConfigConflict = null,
                    cachedConfigs = entries,
                    outboxPending = outbox,
                    lastError = null,
                )
            }
            notifyKeymapBridges(applied, overridesJson, locallyApproved = overridesLocallyApproved)
        } catch (err: Throwable) {
            _uiState.update { it.copy(lastError = err.message ?: "Failed to update keymap mode") }
        }
    }

    fun refreshRemoteKeymapConfig(): Job? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        val prep = prepareKeymapConfigRead() ?: return null
        if (!prep.syncConfigured) {
            loadCachedKeymapFallback(
                notice = "Sync not configured — using cached keymap config.",
                readGeneration = prep.readGen,
                writeStateAtStart = prep.writeStateAtStart,
                endpointEpoch = prep.endpointEpoch,
                lockEpoch = prep.lockEpoch,
            )
            return null
        }
        val job = stateScope.launch {
            executeGetRemoteKeymapConfig(prep)
        }
        job.invokeOnCompletion {
            activeKeymapReadJob.compareAndSet(job, null)
            if (keymapReadGeneration.get() == prep.readGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isLoadingKeymapConfig = false) }
            }
        }
        if (!activeKeymapReadJob.compareAndSet(null, job)) {
            job.cancel()
        } else if (job.isCompleted || keymapReadGeneration.get() != prep.readGen) {
            activeKeymapReadJob.compareAndSet(job, null)
            if (keymapReadGeneration.get() != prep.readGen) {
                job.cancel()
            }
        }
        return job
    }

    suspend fun fetchRemoteKeymapConfigNow() {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return
        }
        val prep = prepareKeymapConfigRead() ?: return
        if (!prep.syncConfigured) {
            loadCachedKeymapFallback(
                notice = "Sync not configured — using cached keymap config.",
                readGeneration = prep.readGen,
                writeStateAtStart = prep.writeStateAtStart,
                endpointEpoch = prep.endpointEpoch,
                lockEpoch = prep.lockEpoch,
            )
            return
        }
        try {
            executeGetRemoteKeymapConfig(prep)
        } finally {
            if (keymapReadGeneration.get() == prep.readGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isLoadingKeymapConfig = false) }
            }
        }
    }

    fun saveKeymapMode(
        mode: FfiKeymapMode,
        baseRevision: ULong? = null,
    ): Job? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        if (baseRevision == 0uL) {
            _uiState.update { it.copy(keymapConfigError = "Base revision must be at least 1.") }
            return null
        }
        val prep = prepareKeymapConfigWrite(baseRevision) ?: return null
        val job = stateScope.launch {
            executeSaveKeymapMode(mode, prep)
        }
        job.invokeOnCompletion {
            activeKeymapWriteJob.compareAndSet(job, null)
            if (keymapWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isSavingKeymapConfig = false) }
            }
        }
        if (!activeKeymapWriteJob.compareAndSet(null, job)) {
            job.cancel()
        } else if (job.isCompleted || keymapWriteGeneration.get() != prep.writeGen) {
            activeKeymapWriteJob.compareAndSet(job, null)
            if (keymapWriteGeneration.get() != prep.writeGen) {
                job.cancel()
            }
        }
        return job
    }

    suspend fun saveKeymapModeNow(
        mode: FfiKeymapMode,
        baseRevision: ULong? = null,
    ): FfiKeymapMode? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        if (baseRevision == 0uL) {
            _uiState.update { it.copy(keymapConfigError = "Base revision must be at least 1.") }
            return null
        }
        val prep = prepareKeymapConfigWrite(baseRevision) ?: return null
        return try {
            executeSaveKeymapMode(mode, prep)
        } finally {
            if (keymapWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isSavingKeymapConfig = false) }
            }
        }
    }

    fun saveKeymapOverrides(
        rawJson: String,
        baseRevision: ULong? = null,
    ): Job? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        if (baseRevision == 0uL) {
            _uiState.update { it.copy(keymapConfigError = "Base revision must be at least 1.") }
            return null
        }
        val normalizedJson = normalizeKeymapOverridesInput(rawJson)
        val validationError = validateKeymapOverridesJson(normalizedJson)
        if (validationError != null) {
            _uiState.update {
                it.copy(
                    keymapConfigConflict = null,
                    keymapConfigError = validationError,
                )
            }
            return null
        }
        val prep = prepareKeymapConfigWrite(baseRevision) ?: return null
        val job = stateScope.launch {
            executeSaveKeymapOverrides(normalizedJson, prep)
        }
        job.invokeOnCompletion {
            activeKeymapWriteJob.compareAndSet(job, null)
            if (keymapWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isSavingKeymapConfig = false) }
            }
        }
        if (!activeKeymapWriteJob.compareAndSet(null, job)) {
            job.cancel()
        } else if (job.isCompleted || keymapWriteGeneration.get() != prep.writeGen) {
            activeKeymapWriteJob.compareAndSet(job, null)
            if (keymapWriteGeneration.get() != prep.writeGen) {
                job.cancel()
            }
        }
        return job
    }

    suspend fun saveKeymapOverridesNow(
        rawJson: String,
        baseRevision: ULong? = null,
    ): FfiConfigEntry? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        if (baseRevision == 0uL) {
            _uiState.update { it.copy(keymapConfigError = "Base revision must be at least 1.") }
            return null
        }
        val normalizedJson = normalizeKeymapOverridesInput(rawJson)
        val validationError = validateKeymapOverridesJson(normalizedJson)
        if (validationError != null) {
            _uiState.update {
                it.copy(
                    keymapConfigConflict = null,
                    keymapConfigError = validationError,
                )
            }
            return null
        }
        val prep = prepareKeymapConfigWrite(baseRevision) ?: return null
        return try {
            executeSaveKeymapOverrides(normalizedJson, prep)
        } finally {
            if (keymapWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isSavingKeymapConfig = false) }
            }
        }
    }

    private fun normalizeKeymapOverridesInput(rawJson: String): String {
        val trimmed = rawJson.trim()
        return if (trimmed.isEmpty()) "{\"version\":1}" else trimmed
    }

    fun setLocalPin(pin: String) {
        repository.setLocalPin(pin)
        hasAuthenticatedPinGateThisSession = true
        _uiState.update {
            it.copy(
                pinConfigured = true,
                isAppLocked = false,
                pinFailedAttempts = 0,
                pinLockoutRemainingSeconds = 0,
                lastError = null,
            )
        }
    }

    fun unlockAppWithPin(pin: String): Boolean {
        return try {
            val verified = repository.verifyLocalPin(pin)
            if (!verified) {
                val attempts = repository.pinFailedAttempts()
                val remaining = repository.pinLockoutRemainingSeconds()
                val message = if (remaining > 0) {
                    val unit = if (remaining == 1) "second" else "seconds"
                    "Incorrect PIN. Too many failed attempts. Try again in $remaining $unit."
                } else {
                    "Incorrect PIN ($attempts failed attempt${if (attempts == 1) "" else "s"})."
                }
                _uiState.update {
                    it.copy(
                        pinFailedAttempts = attempts,
                        pinLockoutRemainingSeconds = remaining,
                        lastError = message,
                    )
                }
                false
            } else {
                completeAppUnlock()
                true
            }
        } catch (err: PinLockoutException) {
            _uiState.update {
                it.copy(
                    pinFailedAttempts = repository.pinFailedAttempts(),
                    pinLockoutRemainingSeconds = err.remainingSeconds,
                    lastError = err.message,
                )
            }
            false
        } catch (err: Throwable) {
            _uiState.update { it.copy(lastError = err.message ?: "PIN unlock failed") }
            false
        }
    }

    suspend fun unlockAppWithBiometrics(evaluator: TypicaBiometricEvaluating): Boolean {
        if (!_uiState.value.pinConfigured || !evaluator.canEvaluateBiometrics()) {
            return false
        }
        val passed = evaluator.evaluateBiometrics(
            title = "Unlock Typica",
            subtitle = "Authenticate to access your workspace",
        )
        if (!passed) {
            return false
        }
        repository.resetPinRateLimit()
        completeAppUnlock()
        return true
    }

    fun lockApp() {
        check(_uiState.value.pinConfigured) { "Configure a local PIN before locking the workspace" }
        stopBackgroundWatchLoop()
        synchronized(editorDraftLock) {
            val beforeLock = _uiState.value
            if (!beforeLock.isAppLocked) {
                val activeItemId = beforeLock.selectedItemId
                if (activeItemId != null) {
                    runCatching { repository.setLastOpenItemId(activeItemId) }
                }
                if (beforeLock.editorDraft.isDirty) {
                    val isVaultProtectedDraft =
                        beforeLock.selectedItemDetail?.item?.encryptionMode == FfiEncryptionMode.E2EE_V1
                    val saved = if (vaultRotationInProgress.get()) {
                        false
                    } else {
                        saveCurrentDraft()
                    }
                    if (saved) {
                        pendingUnsavedDraftBeforeLock = null
                        pendingLockSaveError = null
                    } else {
                        val afterFailedSave = _uiState.value
                        pendingUnsavedDraftBeforeLock = if (isVaultProtectedDraft) {
                            null
                        } else {
                            afterFailedSave.editorDraft
                        }
                        pendingLockSaveError = afterFailedSave.lastError
                    }
                } else {
                    pendingUnsavedDraftBeforeLock = null
                    pendingLockSaveError = null
                }
            }
            activeSearchJob.getAndSet(null)?.cancel()
            activeGraphJob.getAndSet(null)?.cancel()
            searchGeneration.incrementAndGet()
            graphGeneration.incrementAndGet()
            appLockEpoch.incrementAndGet()
            repository.invalidateInFlightConfigOperations()
            cancelRemoteItemResolution()
            cancelRevisionsLoad()
            cancelExportPreparation()
            exportWriteGeneration.incrementAndGet()
            completedSafExportRequest = null
            cancelAiOperations()
            cancelConfigAndAiPolicyOperations(resetPolicyToDefault = true)
            hasAuthenticatedPinGateThisSession = false
            lockedSnapshot = null
            val redactedDraft = EditorDraftState(detailSyncToken = nextDetailSyncToken())
            _uiState.update { current ->
                current.copy(
                    folders = emptyList(),
                    tags = emptyList(),
                    items = emptyList(),
                    deletedFolders = emptyList(),
                    deletedTags = emptyList(),
                    selectedFolderId = null,
                    selectedTagName = null,
                    pinnedOnly = false,
                    trashOnly = false,
                    selectedKindFilter = null,
                    selectedItemId = null,
                    selectedItemDetail = null,
                    selectedRevisions = emptyList(),
                    isLoadingRevisions = false,
                    isRestoringRevision = false,
                    revisionError = null,
                    editorDraft = redactedDraft,
                    searchQuery = "",
                    searchHits = emptyList(),
                    remoteSearchHits = emptyMap(),
                    searchModeUsed = null,
                    searchDegraded = false,
                    searchFellBackToLocal = false,
                    searchTotal = 0uL,
                    isSearchingRemote = false,
                    isOpeningRemoteItem = false,
                    searchStatusMessage = null,
                    isGraphVisible = false,
                    graphIncludeVault = false,
                    rawGraphSnapshot = null,
                    graphSnapshot = FfiGraphSnapshot(emptyList(), emptyList()),
                    selectedGraphNodeId = null,
                    isGraphLoading = false,
                    graphFellBackToLocal = false,
                    graphFallbackReason = null,
                    graphError = null,
                    aiIndexStatus = null,
                    lastAiReindexResult = null,
                    isAiStatusLoading = false,
                    isAiReindexing = false,
                    aiExcludedByVault = false,
                    aiStatusOfflineFallback = false,
                    aiStatusMessage = null,
                    aiGlobalPolicy = defaultAiGlobalPolicy(),
                    aiGlobalPolicyIsCachedFallback = false,
                    isLoadingAiGlobalPolicy = false,
                    isUpdatingAiGlobalPolicy = false,
                    aiGlobalPolicyMessage = null,
                    aiGlobalPolicyError = null,
                    aiGlobalPolicyConflict = null,
                    cachedConfigs = emptyList(),
                    inspectedConfigEntry = null,
                    inspectedConfigIsCachedFallback = false,
                    isLoadingConfig = false,
                    isSavingConfig = false,
                    configStatusMessage = null,
                    configError = null,
                    configConflict = null,
                    isConfigSheetVisible = false,
                    isCommandPaletteVisible = false,
                    isThemeStudioVisible = false,
                    isAuthVisible = false,
                    isShareSheetVisible = false,
                    isExportSheetVisible = false,
                    isPreparingExport = false,
                    isWritingExport = false,
                    preparedExport = null,
                    exportStatusMessage = null,
                    exportError = null,
                    exportVaultLockedError = false,
                    pendingExportRequest = null,
                    isInspectorVisible = false,
                    isEditorFindVisible = false,
                    isEditorReplaceVisible = false,
                    editorFindPromptDirection = EditorFindDirection.FORWARD,
                    vimSearchDirection = EditorFindDirection.FORWARD,
                    editorFindMatchRanges = emptyList(),
                    editorFindActiveMatchIndex = null,
                    editorFindMatchCount = 0,
                    isAppLocked = true,
                    pinFailedAttempts = repository.pinFailedAttempts(),
                    pinLockoutRemainingSeconds = repository.pinLockoutRemainingSeconds(),
                    lastError = null,
                    navigationBackStack = emptyList(),
                    navigationForwardStack = emptyList(),
                    openTabItemIds = emptyList(),
                    tabTitlesByItemId = emptyMap(),
                    splitPaneOrientation = SplitPaneOrientation.NONE,
                    activeSplitPaneIndex = 0,
                    secondaryPaneItemId = null,
                    secondaryPaneDetail = null,
                    focusedPane = null,
                    isSearchFocused = false,
                )
            }
            notifyKeymapBridges(FfiKeymapMode.DEFAULT, null, locallyApproved = false)
        }
    }

    fun setupVault(passphrase: String): FfiVaultSetupResult {
        synchronized(editorDraftLock) {
            check(!_uiState.value.isAppLocked) { "Workspace is locked" }
            check(!vaultRotationInProgress.get()) { VAULT_ROTATION_IN_PROGRESS_MESSAGE }
            val result = repository.setupVault(passphrase)
            _uiState.update {
                it.copy(
                    vaultConfigured = true,
                    vaultUnlocked = repository.isVaultUnlocked(),
                    lastError = null,
                )
            }
            return result
        }
    }

    fun importVaultParams(vaultKdfSalt: String, vaultKeyCheck: String) {
        synchronized(editorDraftLock) {
            check(!_uiState.value.isAppLocked) { "Workspace is locked" }
            check(!vaultRotationInProgress.get()) { VAULT_ROTATION_IN_PROGRESS_MESSAGE }
            repository.importVaultParams(vaultKdfSalt, vaultKeyCheck)
            _uiState.update {
                it.copy(
                    vaultConfigured = true,
                    vaultUnlocked = repository.isVaultUnlocked(),
                    lastError = null,
                )
            }
        }
    }

    fun unlockVault(passphrase: String): Boolean {
        synchronized(editorDraftLock) {
            check(!_uiState.value.isAppLocked) { "Workspace is locked" }
            check(!vaultRotationInProgress.get()) { VAULT_ROTATION_IN_PROGRESS_MESSAGE }
            val unlocked = repository.unlockVault(passphrase)
            return applyVaultUnlockResultLocked(unlocked)
        }
    }

    fun unlockVaultWithRecoveryKey(recoveryInput: String): Boolean {
        synchronized(editorDraftLock) {
            check(!_uiState.value.isAppLocked) { "Workspace is locked" }
            check(!vaultRotationInProgress.get()) { VAULT_ROTATION_IN_PROGRESS_MESSAGE }
            val unlocked = repository.unlockVaultWithRecoveryKey(recoveryInput)
            return applyVaultUnlockResultLocked(unlocked)
        }
    }

    suspend fun recoverVaultWithRemoteSync(
        recoveryInput: String,
        newPassphrase: String,
        actor: String = "android",
    ): FfiVaultRotationResult {
        check(!isClosed.get() && !_uiState.value.isAppLocked) { "Workspace is locked" }
        check(!vaultRotationInProgress.get()) { VAULT_ROTATION_IN_PROGRESS_MESSAGE }
        val deferred = stateScope.async {
            check(!isClosed.get() && !_uiState.value.isAppLocked) { "Workspace is locked" }
            var acquiredRotationGuard = false
            try {
                synchronized(editorDraftLock) {
                    check(!isClosed.get() && !_uiState.value.isAppLocked) { "Workspace is locked" }
                    check(!vaultRotationInProgress.get()) { VAULT_ROTATION_IN_PROGRESS_MESSAGE }
                    val currentDraft = _uiState.value.editorDraft
                    if (currentDraft.isDirty && !currentDraft.isLocked) {
                        if (!saveCurrentDraft()) {
                            throw IllegalStateException(
                                _uiState.value.lastError
                                    ?: "Failed to save unsaved edits before rotating Privacy Vault credentials.",
                            )
                        }
                    }
                    check(vaultRotationInProgress.compareAndSet(false, true)) {
                        VAULT_ROTATION_IN_PROGRESS_MESSAGE
                    }
                    acquiredRotationGuard = true
                    _uiState.update { it.copy(isVaultRotating = true) }
                }
                val result = synchronized(syncExecutionLock) {
                    check(!isClosed.get() && !_uiState.value.isAppLocked) { "Workspace is locked" }
                    repository.recoverVaultWithRemoteSync(recoveryInput, newPassphrase, actor)
                }
                synchronized(editorDraftLock) {
                    if (!isClosed.get() && !_uiState.value.isAppLocked) {
                        reconcileDirtyVaultDraftAfterRotationLocked()
                        val outbox = runCatching { repository.outboxPendingCount() }.getOrDefault(result.pendingOutbox)
                        val snap = runCatching { repository.loadColdStartSnapshot().snapshot }.getOrNull()
                        _uiState.update {
                            it.copy(
                                vaultConfigured = true,
                                outboxPending = outbox,
                                lastSyncedSeq = snap?.lastSyncedSeq ?: it.lastSyncedSeq,
                                lastError = null,
                            )
                        }
                        applyVaultUnlockResultLocked(repository.isVaultUnlocked())
                    }
                }
                result
            } finally {
                if (acquiredRotationGuard) {
                    synchronized(editorDraftLock) {
                        vaultRotationInProgress.set(false)
                        _uiState.update { it.copy(isVaultRotating = false) }
                    }
                }
            }
        }
        return deferred.await()
    }

    private fun reconcileDirtyVaultDraftAfterRotationLocked() {
        val current = _uiState.value
        val draft = current.editorDraft
        val activeId = current.selectedItemId ?: return
        if (draft.itemId != activeId || !draft.isDirty || draft.isLocked) {
            return
        }
        val refreshedDetail = runCatching { repository.getItem(activeId) }.getOrNull() ?: return
        if (
            !refreshedDetail.item.decryptionLocked &&
            refreshedDetail.item.encryptionMode == FfiEncryptionMode.E2EE_V1 &&
            draft.cleanTitle == refreshedDetail.item.title &&
            draft.cleanContent == (refreshedDetail.item.contentInline ?: "")
        ) {
            _uiState.update {
                it.copy(
                    selectedItemDetail = refreshedDetail,
                    editorDraft = it.editorDraft.copy(baseRevision = refreshedDetail.item.revision),
                )
            }
        }
    }

    private fun applyVaultUnlockResultLocked(unlocked: Boolean): Boolean {
        val isUnlockedNow = repository.isVaultUnlocked()
        if (unlocked) {
            val current = _uiState.value
            val refresh = refreshItemsAndModeAwareSearch(
                folderId = current.selectedFolderId,
                tagName = current.selectedTagName,
                pinnedOnly = current.pinnedOnly,
                trashOnly = current.trashOnly,
                kind = current.selectedKindFilter,
                searchQuery = current.searchQuery,
                searchMode = current.searchMode,
                currentHits = current.searchHits,
            )
            val refreshedDetail = current.selectedItemId?.let { repository.getItem(it) }
            val draftWasLocked = current.editorDraft.isLocked ||
                current.selectedItemDetail?.item?.decryptionLocked == true
            val canRefreshUnmodifiedVaultItem = !current.editorDraft.isDirty &&
                refreshedDetail?.item?.encryptionMode == FfiEncryptionMode.E2EE_V1
            val shouldReplaceDraft = current.selectedItemId != null && (
                current.editorDraft.itemId != current.selectedItemId ||
                    draftWasLocked ||
                    canRefreshUnmodifiedVaultItem
                )
            val nextDraft = if (shouldReplaceDraft) {
                draftFromDetail(refreshedDetail)
            } else {
                current.editorDraft
            }
            val nextDetail = if (current.editorDraft.isDirty && !current.editorDraft.isLocked && current.selectedItemDetail != null) {
                current.selectedItemDetail
            } else {
                refreshedDetail
            }
            val refreshedSecondary = current.secondaryPaneItemId?.let { runCatching { repository.getItem(it) }.getOrNull() }
            val refreshedTabTitles = current.tabTitlesByItemId.toMutableMap()
            for (tabId in current.openTabItemIds) {
                val tabDetail = runCatching { repository.getItem(tabId) }.getOrNull()
                if (tabDetail != null && !tabDetail.item.decryptionLocked) {
                    refreshedTabTitles[tabId] = tabDetail.item.title
                }
            }
            val refreshExportAfterUnlock = current.isExportSheetVisible && nextDetail != null
            if (refreshExportAfterUnlock) {
                cancelExportPreparation()
            }
            _uiState.update {
                val preserveRemoteHits = refresh.shouldTriggerRemoteSearch &&
                    it.searchMode != SearchMode.LOCAL &&
                    it.searchQuery.isNotBlank()
                val nextHits = if (preserveRemoteHits) it.searchHits else refresh.hits
                it.copy(
                    items = refresh.items,
                    searchHits = nextHits,
                    searchTotal = if (!preserveRemoteHits && it.searchMode == SearchMode.LOCAL && it.searchQuery.isNotBlank()) {
                        nextHits.size.toULong()
                    } else {
                        it.searchTotal
                    },
                    isSearchingRemote = if (preserveRemoteHits) true else it.isSearchingRemote,
                    selectedItemDetail = nextDetail,
                    editorDraft = nextDraft,
                    tabTitlesByItemId = refreshedTabTitles,
                    secondaryPaneDetail = refreshedSecondary ?: it.secondaryPaneDetail,
                    vaultUnlocked = isUnlockedNow,
                    revisionError = null,
                    preparedExport = if (refreshExportAfterUnlock) null else it.preparedExport,
                    exportError = if (refreshExportAfterUnlock) null else it.exportError,
                    exportVaultLockedError = if (refreshExportAfterUnlock) false else it.exportVaultLockedError,
                    lastError = null,
                )
            }
            if (nextDetail != null) {
                launchRevisionsLoad(nextDetail.item.id)
                if (refreshExportAfterUnlock) {
                    retryExportPreparation()
                }
            }
            if (current.isGraphVisible && current.graphSource == GraphSource.LOCAL) {
                loadLocalGraphSync()
            }
            if (refresh.shouldTriggerRemoteSearch) {
                launchSearch()
            }
        } else {
            _uiState.update { it.copy(vaultUnlocked = isUnlockedNow) }
        }
        return unlocked
    }

    fun lockVault(): Boolean {
        synchronized(editorDraftLock) {
            if (rejectIfVaultRotating()) {
                return false
            }
            val beforeLock = _uiState.value
            if (beforeLock.editorDraft.isDirty && !beforeLock.editorDraft.isLocked) {
                if (!saveCurrentDraft()) {
                    return false
                }
            }
            repository.lockVault()
            val isUnlockedNow = repository.isVaultUnlocked()
            val current = _uiState.value
            val refreshedItems = runCatching {
                queryFilteredItems(
                    folderId = current.selectedFolderId,
                    tagName = current.selectedTagName,
                    pinnedOnly = current.pinnedOnly,
                    trashOnly = current.trashOnly,
                    kind = current.selectedKindFilter,
                )
            }.getOrElse {
                current.items.filter { item -> item.encryptionMode != FfiEncryptionMode.E2EE_V1 }
            }
            activeSearchJob.getAndSet(null)?.cancel()
            searchGeneration.incrementAndGet()
            cancelExportPreparation()
            val activeId = current.selectedItemId
            val refreshedDetail = activeId?.let { runCatching { repository.getItem(it) }.getOrNull() }
            val nextDraft = when {
                activeId == null -> EditorDraftState(detailSyncToken = nextDetailSyncToken())
                refreshedDetail == null ||
                    refreshedDetail.item.decryptionLocked ||
                    refreshedDetail.item.encryptionMode == FfiEncryptionMode.E2EE_V1 -> EditorDraftState(
                    itemId = activeId,
                    baseRevision = refreshedDetail?.item?.revision,
                    detailSyncToken = nextDetailSyncToken(),
                    isLocked = true,
                )
                else -> current.editorDraft
            }
            val sanitizedRawGraph = current.rawGraphSnapshot?.let { raw ->
                filterGraphSnapshot(
                    raw = raw,
                    kindFilter = null,
                    query = "",
                    allowVault = false,
                )
            }
            val sanitizedFilteredGraph = filterGraphSnapshot(
                raw = sanitizedRawGraph,
                kindFilter = current.graphKindFilter,
                query = current.graphQuery,
                allowVault = false,
            )
            val keptGraphIds = sanitizedFilteredGraph.nodes.mapTo(mutableSetOf()) { it.id }
            val nextTabTitles = current.tabTitlesByItemId.toMutableMap()
            for (tabId in current.openTabItemIds) {
                if (repository.isItemVaultIsolated(tabId)) {
                    nextTabTitles.remove(tabId)
                }
            }
            val activeSplitLocked = nextDraft.isLocked ||
                (activeId != null && repository.isItemVaultIsolated(activeId) && !isUnlockedNow)
            val secondaryId = current.secondaryPaneItemId
            val secondarySplitLocked = secondaryId != null &&
                repository.isItemVaultIsolated(secondaryId) &&
                !isUnlockedNow
            val collapseSplit = activeSplitLocked || secondarySplitLocked
            val nextSecondaryDetail = if (!collapseSplit && secondaryId != null) {
                runCatching { repository.getItem(secondaryId) }.getOrNull()
            } else {
                null
            }
            _uiState.update {
                it.copy(
                    items = refreshedItems,
                    searchQuery = "",
                    searchHits = emptyList(),
                    remoteSearchHits = emptyMap(),
                    searchModeUsed = null,
                    searchDegraded = false,
                    searchFellBackToLocal = false,
                    searchTotal = 0uL,
                    isSearchingRemote = false,
                    searchStatusMessage = null,
                    graphIncludeVault = false,
                    rawGraphSnapshot = sanitizedRawGraph,
                    graphSnapshot = sanitizedFilteredGraph,
                    selectedGraphNodeId = it.selectedGraphNodeId?.takeIf { id -> id in keptGraphIds },
                    selectedItemDetail = refreshedDetail,
                    selectedRevisions = emptyList(),
                    isLoadingRevisions = refreshedDetail != null,
                    isRestoringRevision = false,
                    revisionError = null,
                    editorDraft = nextDraft,
                    tabTitlesByItemId = nextTabTitles,
                    splitPaneOrientation = if (collapseSplit) SplitPaneOrientation.NONE else it.splitPaneOrientation,
                    activeSplitPaneIndex = if (collapseSplit) 0 else it.activeSplitPaneIndex,
                    secondaryPaneItemId = if (collapseSplit) null else it.secondaryPaneItemId,
                    secondaryPaneDetail = if (collapseSplit) null else nextSecondaryDetail,
                    vaultUnlocked = isUnlockedNow,
                    isExportSheetVisible = if (nextDraft.isLocked) false else it.isExportSheetVisible,
                    isPreparingExport = false,
                    isWritingExport = false,
                    preparedExport = null,
                    exportStatusMessage = null,
                    exportError = null,
                    exportVaultLockedError = false,
                    lastError = null,
                )
            }
            if (refreshedDetail != null) {
                launchRevisionsLoad(refreshedDetail.item.id)
            } else {
                cancelRevisionsLoad()
            }
            if (current.isGraphVisible && current.graphSource == GraphSource.LOCAL) {
                loadLocalGraphSync()
            }
            return true
        }
    }

    fun configureSync(
        baseUrl: String,
        bearerToken: String?,
        deviceId: String? = "android",
    ) {
        val normalizedEndpoint = TypicaRepository.normalizeEndpointCacheKey(baseUrl)
        val previousEndpoint = configuredSyncEndpointKey
            ?: lastConfiguredSyncEndpointKey
            ?: repository.currentActiveEndpointKey()
        val isEndpointSwitch = previousEndpoint != null &&
            normalizedEndpoint != null &&
            previousEndpoint != normalizedEndpoint
        repository.configureSync(baseUrl = baseUrl, bearerToken = bearerToken, deviceId = deviceId)
        configuredSyncEndpointKey = normalizedEndpoint
        if (normalizedEndpoint != null) {
            lastConfiguredSyncEndpointKey = normalizedEndpoint
        }
        if (isEndpointSwitch) {
            syncEndpointEpoch.incrementAndGet()
            cancelConfigAndAiPolicyOperations(resetPolicyToDefault = true)
        }
        _uiState.update {
            if (isEndpointSwitch) {
                it.copy(
                    syncConfigured = true,
                    syncError = null,
                    aiGlobalPolicy = defaultAiGlobalPolicy(),
                    aiGlobalPolicyIsCachedFallback = false,
                    isLoadingAiGlobalPolicy = false,
                    isUpdatingAiGlobalPolicy = false,
                    aiGlobalPolicyMessage = null,
                    aiGlobalPolicyError = null,
                    aiGlobalPolicyConflict = null,
                    cachedConfigs = emptyList(),
                    inspectedConfigEntry = null,
                    inspectedConfigIsCachedFallback = false,
                    isLoadingConfig = false,
                    isSavingConfig = false,
                    configStatusMessage = null,
                    configError = null,
                    configConflict = null,
                    keymapModeEntry = null,
                    keymapOverridesJson = null,
                    keymapOverridesEntry = null,
                    pendingRemoteKeymapOverrides = null,
                    isActiveKeymapOverridesLocallyApproved = false,
                    keymapConfigIsCachedFallback = false,
                    isLoadingKeymapConfig = false,
                    isSavingKeymapConfig = false,
                    keymapConfigStatusMessage = null,
                    keymapConfigError = null,
                    keymapConfigConflict = null,
                )
            } else {
                it.copy(
                    syncConfigured = true,
                    syncError = null,
                )
            }
        }
        if (!_uiState.value.isAppLocked) {
            reloadCachedConfigAndAiPolicy(markCachedFallbackIfConfigured = false)
        }
    }

    fun clearSyncConfiguration() {
        stopBackgroundWatchLoop()
        syncEndpointEpoch.incrementAndGet()
        configuredSyncEndpointKey = null
        repository.clearSyncConfiguration()
        cancelConfigAndAiPolicyOperations(resetPolicyToDefault = true)
        _uiState.update {
            it.copy(
                syncConfigured = false,
                isWatching = false,
                lastWatchReport = null,
                syncError = null,
                aiGlobalPolicy = defaultAiGlobalPolicy(),
                aiGlobalPolicyIsCachedFallback = false,
                isLoadingAiGlobalPolicy = false,
                isUpdatingAiGlobalPolicy = false,
                aiGlobalPolicyMessage = null,
                aiGlobalPolicyError = null,
                aiGlobalPolicyConflict = null,
                cachedConfigs = emptyList(),
                inspectedConfigEntry = null,
                inspectedConfigIsCachedFallback = false,
                isLoadingConfig = false,
                isSavingConfig = false,
                configStatusMessage = null,
                configError = null,
                configConflict = null,
                keymapModeEntry = null,
                keymapOverridesJson = null,
                keymapOverridesEntry = null,
                pendingRemoteKeymapOverrides = null,
                isActiveKeymapOverridesLocallyApproved = false,
                keymapConfigIsCachedFallback = false,
                isLoadingKeymapConfig = false,
                isSavingKeymapConfig = false,
                keymapConfigStatusMessage = null,
                keymapConfigError = null,
                keymapConfigConflict = null,
            )
        }
        if (!_uiState.value.isAppLocked) {
            reloadCachedConfigAndAiPolicy(markCachedFallbackIfConfigured = true)
        }
    }

    fun triggerSyncAsync(): Job? {
        if (isClosed.get() || _uiState.value.isAppLocked || !_uiState.value.syncConfigured) {
            return null
        }
        if (rejectIfVaultRotating()) {
            return null
        }
        val existing = activeSyncJob.get()
        if (existing?.isActive == true) {
            return existing
        }
        val job = stateScope.launch {
            if (!isClosed.get()) {
                runCatching { triggerSyncBlocking() }
            }
        }
        if (!activeSyncJob.compareAndSet(existing, job)) {
            job.cancel()
            return activeSyncJob.get()
        }
        job.invokeOnCompletion {
            activeSyncJob.compareAndSet(job, null)
        }
        return job
    }

    fun triggerSyncBlocking(): FfiSyncReport? {
        if (isClosed.get() || _uiState.value.isAppLocked || !_uiState.value.syncConfigured) {
            return null
        }
        if (rejectIfVaultRotating()) {
            return null
        }
        _uiState.update { it.copy(isSyncing = true, syncError = null) }
        return synchronized(syncExecutionLock) {
            if (isClosed.get() || _uiState.value.isAppLocked || !_uiState.value.syncConfigured || rejectIfVaultRotating()) {
                _uiState.update { it.copy(isSyncing = false) }
                return@synchronized null
            }
            try {
                val report = repository.syncNow()
                if (isClosed.get() || _uiState.value.isAppLocked) {
                    _uiState.update { it.copy(isSyncing = false) }
                    return@synchronized report
                }
                refreshFromStorageInternal(
                    outboxPending = report.outboxPending,
                    lastSyncedSeq = report.lastSyncedSeq,
                    clearSyncing = true,
                )
                report
            } catch (err: Throwable) {
                _uiState.update {
                    it.copy(
                        isSyncing = false,
                        syncError = if (isClosed.get()) null else (err.message ?: "Sync failed"),
                    )
                }
                null
            }
        }
    }

    suspend fun watchSyncOnce(
        maxEvents: ULong? = null,
        timeoutSecs: ULong? = 15uL,
        pullOnly: Boolean = false,
    ): FfiWatchReport? {
        if (isClosed.get() || _uiState.value.isAppLocked || !_uiState.value.syncConfigured || vaultRotationInProgress.get()) {
            return null
        }
        if (watchCycleMutex.isLocked) {
            return null
        }
        return try {
            executeWatchCycle(maxEvents = maxEvents, timeoutSecs = timeoutSecs, pullOnly = pullOnly)
        } catch (err: CancellationException) {
            throw err
        } catch (err: Throwable) {
            val outbox = runCatching { repository.outboxPendingCount() }
                .getOrDefault(_uiState.value.outboxPending)
            _uiState.update {
                it.copy(
                    outboxPending = outbox,
                    syncError = if (isClosed.get() || it.isAppLocked) null else (err.message ?: "Watch sync failed"),
                )
            }
            null
        }
    }

    fun startBackgroundWatchLoop(
        maxEvents: ULong? = 10uL,
        timeoutSecs: ULong? = 15uL,
        pullOnly: Boolean = false,
        reconnectBaseDelayMs: Long = 1_000L,
        reconnectMaxDelayMs: Long = 30_000L,
    ): Job? {
        if (isClosed.get() || _uiState.value.isAppLocked || !_uiState.value.syncConfigured) {
            return null
        }
        val existing = activeWatchJob.get()
        if (existing?.isActive == true) {
            return existing
        }
        val baseDelay = reconnectBaseDelayMs.coerceAtLeast(10L)
        val maxDelay = reconnectMaxDelayMs.coerceAtLeast(baseDelay)
        val job = stateScope.launch {
            var backoffMs = baseDelay
            while (isActive && !isClosed.get() && !_uiState.value.isAppLocked && _uiState.value.syncConfigured) {
                if (vaultRotationInProgress.get()) {
                    delay(baseDelay)
                    continue
                }
                try {
                    val report = executeWatchCycle(
                        maxEvents = maxEvents,
                        timeoutSecs = timeoutSecs,
                        pullOnly = pullOnly,
                    ) ?: continue
                    backoffMs = baseDelay
                    if (report.reconnects > 0uL &&
                        report.eventsReceived == 0uL &&
                        report.pullsRun == 0uL &&
                        report.pushesRun == 0uL
                    ) {
                        delay(baseDelay)
                    }
                } catch (err: CancellationException) {
                    throw err
                } catch (err: Throwable) {
                    if (!isActive || isClosed.get() || _uiState.value.isAppLocked || !_uiState.value.syncConfigured) {
                        break
                    }
                    val outbox = runCatching { repository.outboxPendingCount() }
                        .getOrDefault(_uiState.value.outboxPending)
                    _uiState.update {
                        it.copy(
                            outboxPending = outbox,
                            syncError = err.message ?: "Watch sync failed",
                        )
                    }
                    delay(backoffMs)
                    backoffMs = (backoffMs * 2L).coerceAtMost(maxDelay)
                }
            }
        }
        if (!activeWatchJob.compareAndSet(existing, job)) {
            job.cancel()
            return activeWatchJob.get()
        }
        job.invokeOnCompletion {
            activeWatchJob.compareAndSet(job, null)
            _uiState.update { it.copy(isWatching = false) }
        }
        return job
    }

    fun stopBackgroundWatchLoop() {
        activeWatchJob.getAndSet(null)?.cancel()
        _uiState.update { it.copy(isWatching = false) }
    }

    private suspend fun executeWatchCycle(
        maxEvents: ULong?,
        timeoutSecs: ULong?,
        pullOnly: Boolean,
    ): FfiWatchReport? {
        return watchCycleMutex.withLock {
            if (isClosed.get() || _uiState.value.isAppLocked || !_uiState.value.syncConfigured) {
                throw CancellationException("Watch loop stopped")
            }
            if (vaultRotationInProgress.get()) {
                return@withLock null
            }
            _uiState.update { it.copy(isWatching = true, syncError = null) }
            try {
                val report = watchExecutor?.invoke(maxEvents, timeoutSecs, pullOnly)
                    ?: withContext(ioDispatcher) {
                        repository.watchSyncOnce(
                            maxEvents = maxEvents,
                            timeoutSecs = timeoutSecs,
                            pullOnly = pullOnly,
                        )
                    }
                if (isClosed.get() || _uiState.value.isAppLocked) {
                    return@withLock report
                }
                val outbox = runCatching { repository.outboxPendingCount() }
                    .getOrDefault(_uiState.value.outboxPending)
                _uiState.update {
                    it.copy(
                        lastWatchReport = report,
                        lastSyncedSeq = report.lastSyncedSeq,
                        outboxPending = outbox,
                        syncError = null,
                    )
                }
                if (report.pullsRun > 0uL || report.pushesRun > 0uL || report.eventsReceived > 0uL) {
                    withContext(ioDispatcher) {
                        refreshFromStorageInternal(
                            outboxPending = outbox,
                            lastSyncedSeq = report.lastSyncedSeq,
                            clearSyncing = false,
                        )
                    }
                }
                report
            } finally {
                _uiState.update { it.copy(isWatching = false) }
            }
        }
    }

    private fun refreshFromStorageInternal(
        outboxPending: ULong,
        lastSyncedSeq: ULong,
        clearSyncing: Boolean,
    ) {
        var shouldTriggerRemoteSearch = false
        synchronized(syncExecutionLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                if (clearSyncing) {
                    _uiState.update { it.copy(isSyncing = false) }
                }
                return
            }
            val current = _uiState.value
            val refresh = refreshItemsAndModeAwareSearch(
                folderId = current.selectedFolderId,
                tagName = current.selectedTagName,
                pinnedOnly = current.pinnedOnly,
                trashOnly = current.trashOnly,
                kind = current.selectedKindFilter,
                searchQuery = current.searchQuery,
                searchMode = current.searchMode,
                currentHits = current.searchHits,
            )
            shouldTriggerRemoteSearch = refresh.shouldTriggerRemoteSearch
            val selectedId = current.selectedItemId
            val refreshedDetail = selectedId?.let { runCatching { repository.getItem(it) }.getOrNull() }
            val refreshedDraft = if (
                selectedId != null &&
                !current.editorDraft.isDirty &&
                current.editorDraft.itemId == selectedId
            ) {
                draftFromDetail(refreshedDetail)
            } else {
                null
            }
            val snap = repository.loadColdStartSnapshot().snapshot
            val deletedFolders = if (current.trashOnly) {
                repository.listFolders(includeDeleted = true).filter { it.deletedAt != null }
            } else {
                emptyList()
            }
            val deletedTags = if (current.trashOnly) {
                repository.listTags(includeDeleted = true).filter { it.deletedAt != null }
            } else {
                emptyList()
            }
            val resolvedTheme = repository.resolveConfiguredActiveTheme(snap.theme)
            val customThemes = runCatching { repository.loadCustomThemes() }.getOrDefault(emptyList())
            val cachedConfigs = runCatching { repository.listCachedConfigs() }.getOrDefault(emptyList())
            val cachedPolicy = runCatching { repository.getCachedAiGlobalEnabled() }.getOrNull()
            val preloadedItemDetails = mutableMapOf<String, FfiItemDetail?>()
            if (selectedId != null) {
                preloadedItemDetails[selectedId] = refreshedDetail
            }
            for (tabId in current.openTabItemIds) {
                preloadedItemDetails.getOrPut(tabId) {
                    runCatching { repository.getItem(tabId) }.getOrNull()
                }
            }
            current.secondaryPaneItemId?.let { secondaryId ->
                preloadedItemDetails.getOrPut(secondaryId) {
                    runCatching { repository.getItem(secondaryId) }.getOrNull()
                }
            }
            val resolvedKeymapMode = repository.resolveConfiguredKeymapMode(snap.keymapMode)
            val keymapModeEntry = runCatching { repository.getCachedConfig(TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY) }.getOrNull()
            val keymapOverridesEntry = resolveKeymapOverridesEntryForApproval()
            val evaluatedOverrides = if (_uiState.value.isSavingKeymapConfig) {
                null
            } else {
                evaluateKeymapOverridesEntry(keymapOverridesEntry, isLocalSave = false)
            }
            var appliedKeymapMode = resolvedKeymapMode
            var appliedKeymapOverrides = evaluatedOverrides?.activeOverridesJson
            var appliedLocallyApproved = evaluatedOverrides?.isLocallyApproved ?: false
            beforeRefreshStorageApplyHook?.invoke()
            _uiState.update { latest ->
                if (isClosed.get() || latest.isAppLocked) {
                    return@update if (clearSyncing) latest.copy(isSyncing = false) else latest
                }
                val preserveRemoteHits = shouldTriggerRemoteSearch &&
                    latest.searchMode != SearchMode.LOCAL &&
                    latest.searchQuery.isNotBlank()
                val nextHits = if (preserveRemoteHits) latest.searchHits else refresh.hits
                val canApplyRefreshedNote = refreshedDraft != null &&
                    latest.selectedItemId == selectedId &&
                    !latest.editorDraft.isDirty &&
                    latest.editorDraft.itemId == selectedId &&
                    latest.editorDraft.baseRevision == current.editorDraft.baseRevision &&
                    latest.editorDraft.detailSyncToken == current.editorDraft.detailSyncToken
                val hasConcurrentTabOrSplitChange = latest.vaultUnlocked != current.vaultUnlocked ||
                    latest.trashOnly != current.trashOnly ||
                    latest.selectedItemId != current.selectedItemId ||
                    latest.openTabItemIds != current.openTabItemIds ||
                    latest.tabTitlesByItemId != current.tabTitlesByItemId ||
                    latest.secondaryPaneItemId != current.secondaryPaneItemId ||
                    latest.splitPaneOrientation != current.splitPaneOrientation ||
                    latest.activeSplitPaneIndex != current.activeSplitPaneIndex ||
                    latest.editorDraft.baseRevision != current.editorDraft.baseRevision ||
                    latest.editorDraft.detailSyncToken != current.editorDraft.detailSyncToken
                val resolvedDetails = mutableMapOf<String, FfiItemDetail?>()
                val detailFor: (String) -> FfiItemDetail? = { itemId ->
                    resolvedDetails.getOrPut(itemId) {
                        if (!hasConcurrentTabOrSplitChange && itemId in preloadedItemDetails) {
                            preloadedItemDetails[itemId]
                        } else {
                            runCatching { repository.getItem(itemId) }.getOrNull()
                        }
                    }
                }
                val validOpenTabs = mutableListOf<String>()
                val refreshedTabTitles = latest.tabTitlesByItemId.toMutableMap()
                val prunedTabIds = mutableSetOf<String>()
                for (tabId in latest.openTabItemIds) {
                    val tabDetail = detailFor(tabId)
                    if (isItemSelectable(tabDetail, latest.trashOnly)) {
                        validOpenTabs.add(tabId)
                        if (tabDetail != null && !tabDetail.item.decryptionLocked) {
                            refreshedTabTitles[tabId] = tabDetail.item.title
                        } else {
                            refreshedTabTitles.remove(tabId)
                        }
                    } else {
                        prunedTabIds.add(tabId)
                        refreshedTabTitles.remove(tabId)
                    }
                }
                refreshedTabTitles.keys.retainAll(validOpenTabs.toSet())
                val nextSelectedId = if (canApplyRefreshedNote) refreshedDetail?.item?.id else latest.selectedItemId
                val nextSelectedDetail = nextSelectedId?.let(detailFor)
                val latestSecondaryId = latest.secondaryPaneItemId
                val latestSecondaryDetail = latestSecondaryId?.let(detailFor)
                val activeDisappeared = nextSelectedId != null && !isItemSelectable(nextSelectedDetail, latest.trashOnly)
                val secondaryDisappeared = latestSecondaryId != null && !isItemSelectable(latestSecondaryDetail, latest.trashOnly)
                val collapseSplitOnSync = latest.splitPaneOrientation != SplitPaneOrientation.NONE &&
                    (activeDisappeared || secondaryDisappeared || nextSelectedId == null || latestSecondaryId == null)
                appliedKeymapMode = if (latest.isSavingKeymapConfig) latest.keymapMode else resolvedKeymapMode
                appliedKeymapOverrides = if (latest.isSavingKeymapConfig) {
                    latest.keymapOverridesJson
                } else {
                    evaluatedOverrides?.activeOverridesJson
                }
                appliedLocallyApproved = if (latest.isSavingKeymapConfig) {
                    latest.isActiveKeymapOverridesLocallyApproved
                } else {
                    evaluatedOverrides?.isLocallyApproved ?: false
                }
                val nextPendingRemote = if (latest.isSavingKeymapConfig) {
                    latest.pendingRemoteKeymapOverrides
                } else {
                    evaluatedOverrides?.pendingRemote
                }
                latest.copy(
                    folders = snap.folders,
                    tags = snap.tags,
                    items = refresh.items,
                    deletedFolders = deletedFolders,
                    deletedTags = deletedTags,
                    searchHits = nextHits,
                    searchTotal = if (!preserveRemoteHits && latest.searchMode == SearchMode.LOCAL && latest.searchQuery.isNotBlank()) {
                        nextHits.size.toULong()
                    } else {
                        latest.searchTotal
                    },
                    isSearchingRemote = if (preserveRemoteHits) true else latest.isSearchingRemote,
                    selectedItemId = nextSelectedId,
                    selectedItemDetail = if (canApplyRefreshedNote) refreshedDetail else latest.selectedItemDetail,
                    selectedRevisions = if (selectedId != null && refreshedDetail == null && latest.selectedItemId == selectedId) {
                        emptyList()
                    } else {
                        latest.selectedRevisions
                    },
                    isLoadingRevisions = if (selectedId != null && refreshedDetail == null && latest.selectedItemId == selectedId) {
                        false
                    } else {
                        latest.isLoadingRevisions
                    },
                    revisionError = if (selectedId != null && refreshedDetail == null && latest.selectedItemId == selectedId) {
                        null
                    } else {
                        latest.revisionError
                    },
                    editorDraft = if (canApplyRefreshedNote) refreshedDraft else latest.editorDraft,
                    aiGlobalPolicy = if (!latest.isUpdatingAiGlobalPolicy && cachedPolicy != null) {
                        cachedPolicy
                    } else {
                        latest.aiGlobalPolicy
                    },
                    aiGlobalPolicyIsCachedFallback = if (!latest.isUpdatingAiGlobalPolicy && cachedPolicy != null) {
                        false
                    } else {
                        latest.aiGlobalPolicyIsCachedFallback
                    },
                    cachedConfigs = cachedConfigs,
                    activeTheme = resolvedTheme,
                    customThemes = customThemes,
                    keymapMode = appliedKeymapMode,
                    keymapModeEntry = if (latest.isSavingKeymapConfig) latest.keymapModeEntry else keymapModeEntry,
                    keymapOverridesJson = appliedKeymapOverrides,
                    keymapOverridesEntry = if (latest.isSavingKeymapConfig) latest.keymapOverridesEntry else keymapOverridesEntry,
                    pendingRemoteKeymapOverrides = nextPendingRemote,
                    isActiveKeymapOverridesLocallyApproved = appliedLocallyApproved,
                    keymapConfigIsCachedFallback = if (latest.isSavingKeymapConfig) latest.keymapConfigIsCachedFallback else false,
                    outboxPending = outboxPending,
                    lastSyncedSeq = lastSyncedSeq,
                    isSyncing = if (clearSyncing) false else latest.isSyncing,
                    openTabItemIds = validOpenTabs,
                    tabTitlesByItemId = refreshedTabTitles,
                    navigationBackStack = trimAdjacentTopHistory(
                        filteringHistorySet(latest.navigationBackStack, prunedTabIds),
                        nextSelectedId,
                    ),
                    navigationForwardStack = trimAdjacentTopHistory(
                        filteringHistorySet(latest.navigationForwardStack, prunedTabIds),
                        nextSelectedId,
                    ),
                    splitPaneOrientation = if (collapseSplitOnSync) SplitPaneOrientation.NONE else latest.splitPaneOrientation,
                    activeSplitPaneIndex = if (collapseSplitOnSync) 0 else latest.activeSplitPaneIndex,
                    secondaryPaneItemId = if (collapseSplitOnSync) null else latest.secondaryPaneItemId,
                    secondaryPaneDetail = if (collapseSplitOnSync) null else latestSecondaryDetail,
                    syncError = null,
                )
            }
            if (!isClosed.get() && !_uiState.value.isAppLocked) {
                notifyKeymapBridges(appliedKeymapMode, appliedKeymapOverrides, locallyApproved = appliedLocallyApproved)
            }
            if (selectedId != null && !isClosed.get() && !_uiState.value.isAppLocked) {
                if (refreshedDetail != null && _uiState.value.selectedItemId == selectedId) {
                    launchRevisionsLoad(selectedId)
                } else if (refreshedDetail == null && _uiState.value.selectedItemId == null) {
                    cancelRevisionsLoad()
                }
            }
        }
        if (shouldTriggerRemoteSearch && !isClosed.get() && !_uiState.value.isAppLocked) {
            launchSearch(clearErrorOnSuccess = false)
        }
    }

    fun addTagToSelectedItem(rawTagName: String): Boolean {
        val trimmed = rawTagName.trim()
        if (trimmed.isEmpty()) {
            return false
        }
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return false
            }
            if (rejectIfVaultRotating()) {
                return false
            }
            val detail = _uiState.value.selectedItemDetail ?: return false
            if (detail.item.deletedAt != null) {
                return false
            }
            if (!saveCurrentDraft()) {
                return false
            }
            val latest = repository.getItem(detail.item.id) ?: detail
            if (latest.tags.any { it.name.equals(trimmed, ignoreCase = true) }) {
                return true
            }
            val nextTags = latest.tags.map { it.name } + trimmed
            return applySelectedItemTagsLocked(latest, nextTags)
        }
    }

    fun removeTagFromSelectedItem(tagName: String): Boolean {
        val trimmed = tagName.trim()
        if (trimmed.isEmpty()) {
            return false
        }
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return false
            }
            if (rejectIfVaultRotating()) {
                return false
            }
            val detail = _uiState.value.selectedItemDetail ?: return false
            if (detail.item.deletedAt != null) {
                return false
            }
            if (!saveCurrentDraft()) {
                return false
            }
            val latest = repository.getItem(detail.item.id) ?: detail
            val nextTags = latest.tags.map { it.name }.filterNot { it.equals(trimmed, ignoreCase = true) }
            return applySelectedItemTagsLocked(latest, nextTags)
        }
    }

    fun updateSelectedItemTags(tagNames: List<String>) {
        synchronized(editorDraftLock) {
            if (isClosed.get() || _uiState.value.isAppLocked) {
                return
            }
            if (rejectIfVaultRotating()) {
                return
            }
            val detail = _uiState.value.selectedItemDetail ?: return
            if (detail.item.deletedAt != null) {
                return
            }
            if (!saveCurrentDraft()) {
                return
            }
            val latest = repository.getItem(detail.item.id) ?: detail
            val sanitized = tagNames.mapNotNull { it.trim().takeIf { name -> name.isNotEmpty() } }.distinct()
            applySelectedItemTagsLocked(latest, sanitized)
        }
    }

    private fun applySelectedItemTagsLocked(latest: FfiItemDetail, tagNames: List<String>): Boolean {
        return try {
            val updated = repository.patchItem(
                id = latest.item.id,
                baseRevision = latest.item.revision,
                tagNames = tagNames,
            )
            val refreshedTags = repository.listTags()
            val current = _uiState.value
            val refresh = refreshItemsAndModeAwareSearch(
                folderId = current.selectedFolderId,
                tagName = current.selectedTagName,
                pinnedOnly = current.pinnedOnly,
                trashOnly = current.trashOnly,
                kind = current.selectedKindFilter,
                searchQuery = current.searchQuery,
                searchMode = current.searchMode,
                currentHits = current.searchHits,
            )
            val outbox = repository.outboxPendingCount()
            _uiState.update { state ->
                val preserveRemoteHits = refresh.shouldTriggerRemoteSearch &&
                    state.searchMode != SearchMode.LOCAL &&
                    state.searchQuery.isNotBlank()
                val nextHits = if (preserveRemoteHits) state.searchHits else refresh.hits
                state.copy(
                    tags = refreshedTags,
                    items = refresh.items,
                    searchHits = nextHits,
                    searchTotal = if (!preserveRemoteHits && state.searchMode == SearchMode.LOCAL && state.searchQuery.isNotBlank()) {
                        nextHits.size.toULong()
                    } else {
                        state.searchTotal
                    },
                    isSearchingRemote = if (preserveRemoteHits) true else state.isSearchingRemote,
                    selectedItemDetail = updated,
                    editorDraft = state.editorDraft.copy(baseRevision = updated.item.revision),
                    outboxPending = outbox,
                    tabTitlesByItemId = if (!updated.item.decryptionLocked) {
                        state.tabTitlesByItemId + (updated.item.id to updated.item.title)
                    } else {
                        state.tabTitlesByItemId - updated.item.id
                    },
                    secondaryPaneDetail = if (state.secondaryPaneItemId == updated.item.id) {
                        updated
                    } else {
                        state.secondaryPaneDetail
                    },
                    lastError = null,
                )
            }
            if (refresh.shouldTriggerRemoteSearch) {
                launchSearch()
            }
            launchRevisionsLoad(updated.item.id)
            true
        } catch (err: Throwable) {
            _uiState.update { it.copy(lastError = unwrapFfiErrorMessage(err)) }
            false
        }
    }

    fun getCachedBlob(sha256: String): ByteArray? {
        if (_uiState.value.isAppLocked) {
            return null
        }
        return runCatching { repository.getCachedBlob(sha256) }.getOrNull()
    }

    suspend fun fetchBlobOrThrow(sha256: String, pinned: Boolean = false): ByteArray {
        check(!isClosed.get() && !_uiState.value.isAppLocked) { "Workspace is locked" }
        return withContext(ioDispatcher) {
            repository.fetchBlob(sha256, pinned)
        }
    }

    suspend fun loadBlobThumbnail(sha256: String): BlobThumbnailLoadResult? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        return withContext(ioDispatcher) {
            runCatching { repository.loadBlobThumbnail(sha256) }.getOrNull()
        }
    }

    private fun completeAppUnlock() {
        synchronized(editorDraftLock) {
            hasAuthenticatedPinGateThisSession = true
            val snap = lockedSnapshot ?: repository.loadColdStartSnapshot(50u).snapshot
            lockedSnapshot = null
            val resolvedTheme = repository.resolveConfiguredActiveTheme(snap.theme)
            val customThemes = runCatching { repository.loadCustomThemes() }.getOrDefault(emptyList())
            val cachedConfigs = runCatching { repository.listCachedConfigs() }.getOrDefault(emptyList())
            val cachedPolicy = runCatching { repository.getCachedAiGlobalEnabled() }.getOrDefault(defaultAiGlobalPolicy())
            val resolvedKeymapMode = repository.resolveConfiguredKeymapMode(snap.keymapMode)
            val keymapModeEntry = runCatching { repository.getCachedConfig(TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY) }.getOrNull()
            val keymapOverridesEntry = resolveKeymapOverridesEntryForApproval()
            val evaluatedOverrides = evaluateKeymapOverridesEntry(keymapOverridesEntry, isLocalSave = false)
            val lastDetail = snap.lastOpenItemId?.let { repository.getItem(it) } ?: snap.lastOpenItem
            val savedPendingDraft = pendingUnsavedDraftBeforeLock
            val savedPendingError = pendingLockSaveError
            pendingUnsavedDraftBeforeLock = null
            pendingLockSaveError = null
            val restoredDraft = savedPendingDraft?.takeIf { pending ->
                pending.itemId != null &&
                    pending.itemId == lastDetail?.item?.id &&
                    !lastDetail.item.decryptionLocked &&
                    lastDetail.item.encryptionMode != FfiEncryptionMode.E2EE_V1
            }
            val initialDraft = restoredDraft?.copy(detailSyncToken = nextDetailSyncToken())
                ?: draftFromDetail(lastDetail)
            val restoredError = if (restoredDraft != null) savedPendingError else null
            val restoredPendingExport = retainedPendingExportRequest
            _uiState.update { current ->
                val nextCompactRoute = if (current.layoutMode == AdaptiveLayoutMode.COMPACT && lastDetail != null) {
                    CompactRoute.EDITOR
                } else {
                    current.compactRoute
                }
                val nextSidebarVisible = if (current.layoutMode == AdaptiveLayoutMode.MEDIUM && lastDetail != null) {
                    false
                } else {
                    current.isSidebarVisible
                }
                current.copy(
                    folders = snap.folders,
                    tags = snap.tags,
                    items = snap.recentItems,
                    deletedFolders = emptyList(),
                    deletedTags = emptyList(),
                    trashOnly = false,
                    selectedItemId = snap.lastOpenItemId,
                    selectedItemDetail = lastDetail,
                    selectedRevisions = emptyList(),
                    isLoadingRevisions = lastDetail != null,
                    isRestoringRevision = false,
                    revisionError = null,
                    editorDraft = initialDraft,
                    aiGlobalPolicy = cachedPolicy,
                    aiGlobalPolicyIsCachedFallback = false,
                    cachedConfigs = cachedConfigs,
                    activeTheme = resolvedTheme,
                    customThemes = customThemes,
                    keymapMode = resolvedKeymapMode,
                    keymapModeEntry = keymapModeEntry,
                    keymapOverridesJson = evaluatedOverrides.activeOverridesJson,
                    keymapOverridesEntry = keymapOverridesEntry,
                    pendingRemoteKeymapOverrides = evaluatedOverrides.pendingRemote,
                    isActiveKeymapOverridesLocallyApproved = evaluatedOverrides.isLocallyApproved,
                    keymapConfigIsCachedFallback = false,
                    isSidebarVisible = nextSidebarVisible,
                    outboxPending = runCatching { repository.outboxPendingCount() }.getOrDefault(snap.outboxPending),
                    lastSyncedSeq = snap.lastSyncedSeq,
                    vaultConfigured = snap.vaultConfigured,
                    vaultUnlocked = snap.vaultUnlocked,
                    pinConfigured = snap.pinConfigured,
                    isAppLocked = false,
                    pinFailedAttempts = 0,
                    pinLockoutRemainingSeconds = 0,
                    compactRoute = nextCompactRoute,
                    exportFormat = restoredPendingExport?.format ?: current.exportFormat,
                    pendingExportRequest = restoredPendingExport,
                    openTabItemIds = if (lastDetail != null) listOf(lastDetail.item.id) else emptyList(),
                    tabTitlesByItemId = if (lastDetail != null && !lastDetail.item.decryptionLocked) {
                        mapOf(lastDetail.item.id to lastDetail.item.title)
                    } else {
                        emptyMap()
                    },
                    splitPaneOrientation = SplitPaneOrientation.NONE,
                    activeSplitPaneIndex = 0,
                    secondaryPaneItemId = null,
                    secondaryPaneDetail = null,
                    lastError = restoredError,
                )
            }
            notifyKeymapBridges(
                resolvedKeymapMode,
                evaluatedOverrides.activeOverridesJson,
                locallyApproved = evaluatedOverrides.isLocallyApproved,
            )
            if (lastDetail != null) {
                launchRevisionsLoad(lastDetail.item.id)
            } else {
                cancelRevisionsLoad()
            }
        }
    }

    private data class ModeAwareListRefresh(
        val items: List<FfiItem>,
        val hits: List<FfiSearchHit>,
        val shouldTriggerRemoteSearch: Boolean,
    )

    private fun refreshItemsAndModeAwareSearch(
        folderId: String?,
        tagName: String?,
        pinnedOnly: Boolean,
        trashOnly: Boolean = false,
        kind: FfiItemKind?,
        searchQuery: String,
        searchMode: SearchMode,
        currentHits: List<FfiSearchHit>,
    ): ModeAwareListRefresh {
        return if (trashOnly || searchMode == SearchMode.LOCAL || searchQuery.isBlank()) {
            val (items, hits) = queryFilteredItemsAndSearch(
                folderId = folderId,
                tagName = tagName,
                pinnedOnly = pinnedOnly,
                trashOnly = trashOnly,
                kind = kind,
                searchQuery = searchQuery,
            )
            ModeAwareListRefresh(
                items = items,
                hits = hits,
                shouldTriggerRemoteSearch = false,
            )
        } else {
            val items = queryFilteredItems(
                folderId = folderId,
                tagName = tagName,
                pinnedOnly = pinnedOnly,
                trashOnly = false,
                kind = kind,
            )
            ModeAwareListRefresh(
                items = items,
                hits = currentHits,
                shouldTriggerRemoteSearch = true,
            )
        }
    }

    private fun applyScopeFilter(
        folderId: String?,
        tagName: String?,
        pinnedOnly: Boolean,
        trashOnly: Boolean = false,
        kind: FfiItemKind?,
        navigateToListOnCompact: Boolean,
    ) {
        var shouldTriggerRemoteSearch = false
        _uiState.update { current ->
            try {
                val refresh = refreshItemsAndModeAwareSearch(
                    folderId = folderId,
                    tagName = tagName,
                    pinnedOnly = pinnedOnly,
                    trashOnly = trashOnly,
                    kind = kind,
                    searchQuery = current.searchQuery,
                    searchMode = current.searchMode,
                    currentHits = current.searchHits,
                )
                val deletedFolders = if (trashOnly) {
                    repository.listFolders(includeDeleted = true).filter { it.deletedAt != null }
                } else {
                    emptyList()
                }
                val deletedTags = if (trashOnly) {
                    repository.listTags(includeDeleted = true).filter { it.deletedAt != null }
                } else {
                    emptyList()
                }
                shouldTriggerRemoteSearch = refresh.shouldTriggerRemoteSearch
                val nextRoute = if (navigateToListOnCompact && current.layoutMode == AdaptiveLayoutMode.COMPACT) {
                    CompactRoute.ITEM_LIST
                } else {
                    current.compactRoute
                }
                val validTabs = if (current.trashOnly && !trashOnly) {
                    current.openTabItemIds.filter { tabId ->
                        isItemSelectable(runCatching { repository.getItem(tabId) }.getOrNull(), false)
                    }
                } else {
                    current.openTabItemIds
                }
                val prunedIds = current.openTabItemIds.toSet() - validTabs.toSet()
                val nextSecondaryId = current.secondaryPaneItemId
                val activePruned = current.trashOnly &&
                    !trashOnly &&
                    current.selectedItemId != null &&
                    !isItemSelectable(runCatching { repository.getItem(current.selectedItemId) }.getOrNull(), false)
                val secondaryPruned = current.trashOnly &&
                    !trashOnly &&
                    nextSecondaryId != null &&
                    !isItemSelectable(runCatching { repository.getItem(nextSecondaryId) }.getOrNull(), false)
                val collapseSplit = activePruned || secondaryPruned
                current.copy(
                    selectedFolderId = folderId,
                    selectedTagName = tagName,
                    pinnedOnly = pinnedOnly,
                    trashOnly = trashOnly,
                    selectedKindFilter = kind,
                    items = refresh.items,
                    deletedFolders = deletedFolders,
                    deletedTags = deletedTags,
                    searchHits = refresh.hits,
                    searchTotal = if (!shouldTriggerRemoteSearch && (trashOnly || current.searchMode == SearchMode.LOCAL) && current.searchQuery.isNotBlank()) {
                        refresh.hits.size.toULong()
                    } else {
                        current.searchTotal
                    },
                    isGraphVisible = if (navigateToListOnCompact && current.layoutMode == AdaptiveLayoutMode.COMPACT) false else current.isGraphVisible,
                    isSearchingRemote = shouldTriggerRemoteSearch,
                    listScrollIndex = 0,
                    listScrollOffsetPx = 0,
                    compactRoute = nextRoute,
                    openTabItemIds = validTabs,
                    tabTitlesByItemId = current.tabTitlesByItemId - prunedIds,
                    navigationBackStack = if (prunedIds.isEmpty()) {
                        current.navigationBackStack
                    } else {
                        trimAdjacentTopHistory(
                            filteringHistorySet(current.navigationBackStack, prunedIds),
                            current.selectedItemId,
                        )
                    },
                    navigationForwardStack = if (prunedIds.isEmpty()) {
                        current.navigationForwardStack
                    } else {
                        trimAdjacentTopHistory(
                            filteringHistorySet(current.navigationForwardStack, prunedIds),
                            current.selectedItemId,
                        )
                    },
                    splitPaneOrientation = if (collapseSplit) SplitPaneOrientation.NONE else current.splitPaneOrientation,
                    activeSplitPaneIndex = if (collapseSplit) 0 else current.activeSplitPaneIndex,
                    secondaryPaneItemId = if (collapseSplit) null else current.secondaryPaneItemId,
                    secondaryPaneDetail = if (collapseSplit) null else current.secondaryPaneDetail,
                    lastError = null,
                )
            } catch (err: Throwable) {
                current.copy(lastError = err.message ?: "Failed to filter items")
            }
        }
        if (shouldTriggerRemoteSearch) {
            launchSearch()
        }
    }

    private fun queryFilteredItemsAndSearch(
        folderId: String?,
        tagName: String?,
        pinnedOnly: Boolean,
        trashOnly: Boolean = false,
        kind: FfiItemKind?,
        searchQuery: String,
    ): Pair<List<FfiItem>, List<FfiSearchHit>> {
        val items = queryFilteredItems(
            folderId = folderId,
            tagName = tagName,
            pinnedOnly = pinnedOnly,
            trashOnly = trashOnly,
            kind = kind,
        )
        val trimmed = searchQuery.trim()
        val hits = if (trimmed.isEmpty()) {
            emptyList()
        } else if (trashOnly) {
            searchTrashedItems(items, trimmed)
        } else {
            repository.search(
                query = trimmed,
                kind = kind,
                folderId = folderId,
                tagName = tagName,
                pinnedOnly = pinnedOnly,
            )
        }
        return items to hits
    }

    private fun queryFilteredItems(
        folderId: String?,
        tagName: String?,
        pinnedOnly: Boolean,
        trashOnly: Boolean = false,
        kind: FfiItemKind?,
    ): List<FfiItem> {
        return when {
            trashOnly -> repository.listTrashedItems(kind = kind)
            tagName != null -> repository.listItemsByTag(tagName, kind = kind)
            else -> repository.listItems(
                folderId = folderId,
                kind = kind,
                pinnedOnly = pinnedOnly,
            )
        }
    }

    private fun draftFromDetail(detail: FfiItemDetail?): EditorDraftState {
        val syncToken = nextDetailSyncToken()
        if (detail == null) {
            return EditorDraftState(detailSyncToken = syncToken)
        }
        val isReadOnly = detail.item.deletedAt != null
        if (detail.item.decryptionLocked) {
            return EditorDraftState(
                itemId = detail.item.id,
                baseRevision = detail.item.revision,
                detailSyncToken = syncToken,
                isLocked = true,
                isReadOnly = isReadOnly,
            )
        }
        val title = detail.item.title
        val content = detail.item.contentInline ?: ""
        return EditorDraftState(
            itemId = detail.item.id,
            title = title,
            content = content,
            cleanTitle = title,
            cleanContent = content,
            baseRevision = detail.item.revision,
            detailSyncToken = syncToken,
            isLocked = false,
            isReadOnly = isReadOnly,
        )
    }

    private fun scoreCommand(cmd: FfiCommandDescriptor, query: String): Int? {
        val title = cmd.title.lowercase()
        val id = cmd.id.lowercase()
        val category = cmd.category.lowercase()
        return when {
            id == query || title == query -> 1000
            title.startsWith(query) -> 850
            id.startsWith(query) -> 800
            title.contains(query) -> 650
            id.contains(query) -> 600
            category.contains(query) -> 450
            else -> null
        }
    }

    fun refreshRevisions() {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return
        }
        val itemId = _uiState.value.selectedItemId ?: return
        launchRevisionsLoad(itemId)
    }

    suspend fun refreshRevisionsNow(itemId: String? = _uiState.value.selectedItemId): List<FfiItemRevision>? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        val targetId = itemId?.trim()?.takeIf { it.isNotEmpty() } ?: return null
        val gen = cancelRevisionsLoad()
        if (_uiState.value.selectedItemId == targetId) {
            _uiState.update { it.copy(isLoadingRevisions = true, revisionError = null) }
        }
        val loaded = try {
            withContext(ioDispatcher) {
                revisionsLoader?.invoke(targetId) ?: repository.listItemRevisions(targetId)
            }
        } catch (err: CancellationException) {
            if (!isClosed.get() && revisionsGeneration.get() == gen) {
                _uiState.update { it.copy(isLoadingRevisions = false) }
            }
            throw err
        } catch (err: Throwable) {
            if (!isClosed.get() && !_uiState.value.isAppLocked && revisionsGeneration.get() == gen && _uiState.value.selectedItemId == targetId) {
                _uiState.update {
                    it.copy(
                        isLoadingRevisions = false,
                        revisionError = unwrapFfiErrorMessage(err),
                    )
                }
            }
            return null
        }
        if (!isClosed.get() && !_uiState.value.isAppLocked && revisionsGeneration.get() == gen && _uiState.value.selectedItemId == targetId) {
            _uiState.update { current ->
                if (current.selectedItemId == targetId && revisionsGeneration.get() == gen && !current.isAppLocked) {
                    current.copy(
                        selectedRevisions = loaded,
                        isLoadingRevisions = false,
                        revisionError = null,
                    )
                } else {
                    current
                }
            }
        }
        return loaded
    }

    fun restoreRevision(
        revision: ULong,
        actor: String = "android",
    ): FfiItemDetail? {
        synchronized(editorDraftLock) {
            val current = _uiState.value
            if (isClosed.get() || current.isAppLocked) {
                return null
            }
            if (vaultRotationInProgress.get()) {
                _uiState.update {
                    it.copy(
                        isRestoringRevision = false,
                        revisionError = VAULT_ROTATION_IN_PROGRESS_MESSAGE,
                        lastError = VAULT_ROTATION_IN_PROGRESS_MESSAGE,
                    )
                }
                return null
            }
            val detail = current.selectedItemDetail ?: return null
            val itemId = detail.item.id
            val isVaultItem = detail.item.decryptionLocked || isDetailVaultExcluded(detail)
            if (isVaultItem && !repository.isVaultUnlocked()) {
                val msg = "Unlock Privacy Vault before restoring an E2EE item revision."
                _uiState.update {
                    it.copy(
                        isRestoringRevision = false,
                        revisionError = msg,
                        lastError = msg,
                    )
                }
                return null
            }
            val hadDirtyDraft = current.editorDraft.isDirty
            if (!saveCurrentDraft()) {
                _uiState.update { state ->
                    state.copy(
                        isRestoringRevision = false,
                        revisionError = state.lastError ?: "Failed to save current draft.",
                    )
                }
                return null
            }
            _uiState.update { it.copy(isRestoringRevision = true, revisionError = null, lastError = null) }
            return try {
                val restored = repository.restoreItemRevision(itemId, revision, actor)
                cancelRevisionsLoad()
                val refreshedRevisions = repository.listItemRevisions(itemId)
                val latestState = _uiState.value
                val refresh = refreshItemsAndModeAwareSearch(
                    folderId = latestState.selectedFolderId,
                    tagName = latestState.selectedTagName,
                    pinnedOnly = latestState.pinnedOnly,
                    trashOnly = latestState.trashOnly,
                    kind = latestState.selectedKindFilter,
                    searchQuery = latestState.searchQuery,
                    searchMode = latestState.searchMode,
                    currentHits = latestState.searchHits,
                )
                val refreshedTags = repository.listTags()
                val outbox = repository.outboxPendingCount()
                val nextDraft = draftFromDetail(restored)
                val isVaultExcluded = isDetailVaultExcluded(restored)
                cancelAiOperations()
                _uiState.update { state ->
                    val preserveRemoteHits = refresh.shouldTriggerRemoteSearch &&
                        state.searchMode != SearchMode.LOCAL &&
                        state.searchQuery.isNotBlank()
                    val nextHits = if (preserveRemoteHits) state.searchHits else refresh.hits
                    state.copy(
                        items = refresh.items,
                        searchHits = nextHits,
                        searchTotal = if (!preserveRemoteHits && state.searchMode == SearchMode.LOCAL && state.searchQuery.isNotBlank()) {
                            nextHits.size.toULong()
                        } else {
                            state.searchTotal
                        },
                        isSearchingRemote = if (preserveRemoteHits) true else state.isSearchingRemote,
                        tags = refreshedTags,
                        selectedItemId = restored.item.id,
                        selectedItemDetail = restored,
                        selectedRevisions = refreshedRevisions,
                        isLoadingRevisions = false,
                        isRestoringRevision = false,
                        revisionError = null,
                        editorDraft = nextDraft,
                        outboxPending = outbox,
                        tabTitlesByItemId = if (!restored.item.decryptionLocked) {
                            state.tabTitlesByItemId + (restored.item.id to restored.item.title)
                        } else {
                            state.tabTitlesByItemId - restored.item.id
                        },
                        secondaryPaneDetail = if (state.secondaryPaneItemId == restored.item.id) {
                            restored
                        } else {
                            state.secondaryPaneDetail
                        },
                        aiIndexStatus = null,
                        lastAiReindexResult = null,
                        isAiStatusLoading = state.isInspectorVisible && !isVaultExcluded && state.syncConfigured,
                        isAiReindexing = false,
                        aiExcludedByVault = isVaultExcluded,
                        aiStatusOfflineFallback = state.isInspectorVisible && !isVaultExcluded && !state.syncConfigured,
                        aiStatusMessage = when {
                            isVaultExcluded -> "Privacy Vault (e2ee_v1) items are strictly excluded from AI indexing."
                            state.isInspectorVisible && !state.syncConfigured -> "Offline: connect sync to load AI index status."
                            else -> null
                        },
                        lastError = null,
                    )
                }
                if (latestState.isGraphVisible) {
                    refreshGraphViewAfterMutation()
                }
                if (refresh.shouldTriggerRemoteSearch) {
                    launchSearch()
                }
                if (latestState.isInspectorVisible && !isVaultExcluded && latestState.syncConfigured) {
                    launchAiStatusFetch(restored.item.id)
                }
                restored
            } catch (err: Throwable) {
                val msg = unwrapFfiErrorMessage(err)
                _uiState.update {
                    it.copy(
                        isRestoringRevision = false,
                        revisionError = msg,
                        lastError = msg,
                    )
                }
                if (hadDirtyDraft) {
                    launchRevisionsLoad(itemId)
                }
                null
            }
        }
    }

    private fun launchRevisionsLoad(itemId: String): Job? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        val gen = cancelRevisionsLoad()
        _uiState.update { current ->
            if (current.selectedItemId == itemId) {
                current.copy(isLoadingRevisions = true, revisionError = null)
            } else {
                current
            }
        }
        val job = stateScope.launch {
            try {
                val loaded = revisionsLoader?.invoke(itemId) ?: repository.listItemRevisions(itemId)
                if (!isClosed.get() && !_uiState.value.isAppLocked && revisionsGeneration.get() == gen && _uiState.value.selectedItemId == itemId) {
                    _uiState.update { current ->
                        if (current.selectedItemId == itemId && revisionsGeneration.get() == gen && !current.isAppLocked) {
                            current.copy(
                                selectedRevisions = loaded,
                                isLoadingRevisions = false,
                                revisionError = null,
                            )
                        } else {
                            current
                        }
                    }
                }
            } catch (err: CancellationException) {
                if (!isClosed.get() && revisionsGeneration.get() == gen) {
                    _uiState.update { it.copy(isLoadingRevisions = false) }
                }
                throw err
            } catch (err: Throwable) {
                if (!isClosed.get() && !_uiState.value.isAppLocked && revisionsGeneration.get() == gen && _uiState.value.selectedItemId == itemId) {
                    _uiState.update {
                        it.copy(
                            isLoadingRevisions = false,
                            revisionError = unwrapFfiErrorMessage(err),
                        )
                    }
                }
            }
        }
        job.invokeOnCompletion {
            activeRevisionsJob.compareAndSet(job, null)
        }
        if (!activeRevisionsJob.compareAndSet(null, job)) {
            job.cancel()
        } else if (job.isCompleted || revisionsGeneration.get() != gen) {
            activeRevisionsJob.compareAndSet(job, null)
            if (revisionsGeneration.get() != gen) {
                job.cancel()
            }
        }
        return job
    }

    private fun cancelRevisionsLoad(): Long {
        activeRevisionsJob.getAndSet(null)?.cancel()
        return revisionsGeneration.incrementAndGet()
    }

    override fun close() {
        if (!isClosed.compareAndSet(false, true)) {
            return
        }
        stopBackgroundWatchLoop()
        syncSupervisor.cancel()
        activeSyncJob.getAndSet(null)?.cancel()
        activeSearchJob.getAndSet(null)?.cancel()
        activeGraphJob.getAndSet(null)?.cancel()
        activeItemResolutionJob.getAndSet(null)?.cancel()
        activeAiStatusJob.getAndSet(null)?.cancel()
        activeAiReindexJob.getAndSet(null)?.cancel()
        activeAiGlobalPolicyReadJob.getAndSet(null)?.cancel()
        activeAiGlobalPolicyWriteJob.getAndSet(null)?.cancel()
        activeConfigReadJob.getAndSet(null)?.cancel()
        activeConfigWriteJob.getAndSet(null)?.cancel()
        activeKeymapReadJob.getAndSet(null)?.cancel()
        activeKeymapWriteJob.getAndSet(null)?.cancel()
        activeRevisionsJob.getAndSet(null)?.cancel()
        activeExportJob.getAndSet(null)?.cancel()
        synchronized(editorDraftLock) {
            activeExportWrites.values.forEach { it.deferred.cancel() }
            activeExportWrites.clear()
            completedSafExportRequest = null
        }
        synchronized(keymapBridgesLock) {
            boundKeymapBridges.clear()
        }
        pendingUnsavedDraftBeforeLock = null
        pendingLockSaveError = null
        retainedPendingExportRequest = null
        repository.close()
    }

    private data class PreparedAiPolicyRead(
        val readGen: Long,
        val writeStateAtStart: Long,
        val endpointEpoch: Long,
        val lockEpoch: Long,
        val syncConfigured: Boolean,
    )

    private data class PreparedAiPolicyWrite(
        val writeGen: Long,
        val endpointEpoch: Long,
        val lockEpoch: Long,
        val repoEndpointGen: Long,
        val repoMutationEpoch: Long,
        val syncConfigured: Boolean,
        val effectiveBaseRevision: ULong?,
    )

    private data class PreparedConfigRead(
        val trimmedKey: String,
        val readGen: Long,
        val writeStateAtStart: Long,
        val endpointEpoch: Long,
        val lockEpoch: Long,
        val syncConfigured: Boolean,
    )

    private data class PreparedConfigWrite(
        val trimmedKey: String,
        val writeGen: Long,
        val endpointEpoch: Long,
        val lockEpoch: Long,
        val syncConfigured: Boolean,
        val baseRevision: ULong?,
    )

    private fun prepareAiGlobalPolicyRead(): PreparedAiPolicyRead? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        activeAiGlobalPolicyReadJob.getAndSet(null)?.cancel()
        val readGen = aiGlobalPolicyReadGeneration.incrementAndGet()
        val writeStateAtStart = aiGlobalPolicyWriteStateVersion.get()
        val endpointEpoch = syncEndpointEpoch.get()
        val lockEpoch = appLockEpoch.get()
        val syncConfigured = _uiState.value.syncConfigured
        _uiState.update { current ->
            if (isClosed.get() || current.isAppLocked) {
                return@update current
            }
            val cleared = if (!current.isUpdatingAiGlobalPolicy) {
                current.copy(
                    aiGlobalPolicyError = null,
                    aiGlobalPolicyConflict = null,
                    aiGlobalPolicyMessage = null,
                )
            } else {
                current
            }
            if (syncConfigured) cleared.copy(isLoadingAiGlobalPolicy = true) else cleared
        }
        return PreparedAiPolicyRead(
            readGen = readGen,
            writeStateAtStart = writeStateAtStart,
            endpointEpoch = endpointEpoch,
            lockEpoch = lockEpoch,
            syncConfigured = syncConfigured,
        )
    }

    private suspend fun executeGetAiGlobalEnabled(prep: PreparedAiPolicyRead): FfiAiGlobalPolicy {
        return try {
            val policy = withContext(ioDispatcher) {
                aiGlobalPolicyFetchExecutor?.invoke() ?: repository.getAiGlobalEnabled()
            }
            if (aiGlobalPolicyReadGeneration.get() == prep.readGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isLoadingAiGlobalPolicy = false) }
            }
            if (isClosed.get() ||
                _uiState.value.isAppLocked ||
                aiGlobalPolicyReadGeneration.get() != prep.readGen ||
                aiGlobalPolicyWriteStateVersion.get() != prep.writeStateAtStart ||
                _uiState.value.isUpdatingAiGlobalPolicy ||
                syncEndpointEpoch.get() != prep.endpointEpoch ||
                appLockEpoch.get() != prep.lockEpoch
            ) {
                return if (_uiState.value.isAppLocked) defaultAiGlobalPolicy() else _uiState.value.aiGlobalPolicy
            }
            val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(_uiState.value.cachedConfigs)
            _uiState.update {
                it.copy(
                    aiGlobalPolicy = policy,
                    aiGlobalPolicyIsCachedFallback = false,
                    isLoadingAiGlobalPolicy = false,
                    aiGlobalPolicyError = null,
                    aiGlobalPolicyConflict = null,
                    aiGlobalPolicyMessage = null,
                    cachedConfigs = entries,
                )
            }
            policy
        } catch (err: CancellationException) {
            if (aiGlobalPolicyReadGeneration.get() == prep.readGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isLoadingAiGlobalPolicy = false) }
            }
            throw err
        } catch (err: FfiException.Auth) {
            handleAiPolicyReadError(prep, unwrapFfiErrorMessage(err), isConflict = false)
        } catch (err: FfiException.InvalidInput) {
            handleAiPolicyReadError(prep, unwrapFfiErrorMessage(err), isConflict = false)
        } catch (err: FfiException.Conflict) {
            handleAiPolicyReadError(prep, unwrapFfiErrorMessage(err), isConflict = true)
        } catch (_: Throwable) {
            loadCachedAiPolicyFallback(
                notice = "Remote AI policy unavailable — using cached local policy.",
                readGeneration = prep.readGen,
                writeStateAtStart = prep.writeStateAtStart,
                endpointEpoch = prep.endpointEpoch,
                lockEpoch = prep.lockEpoch,
            )
        }
    }

    private fun handleAiPolicyReadError(
        prep: PreparedAiPolicyRead,
        message: String,
        isConflict: Boolean,
    ): FfiAiGlobalPolicy {
        if (aiGlobalPolicyReadGeneration.get() == prep.readGen &&
            syncEndpointEpoch.get() == prep.endpointEpoch &&
            appLockEpoch.get() == prep.lockEpoch
        ) {
            _uiState.update { it.copy(isLoadingAiGlobalPolicy = false) }
        }
        if (isClosed.get() ||
            _uiState.value.isAppLocked ||
            aiGlobalPolicyReadGeneration.get() != prep.readGen ||
            aiGlobalPolicyWriteStateVersion.get() != prep.writeStateAtStart ||
            _uiState.value.isUpdatingAiGlobalPolicy ||
            syncEndpointEpoch.get() != prep.endpointEpoch ||
            appLockEpoch.get() != prep.lockEpoch
        ) {
            return if (_uiState.value.isAppLocked) defaultAiGlobalPolicy() else _uiState.value.aiGlobalPolicy
        }
        _uiState.update {
            it.copy(
                aiGlobalPolicyConflict = if (isConflict) message else it.aiGlobalPolicyConflict,
                aiGlobalPolicyError = message,
            )
        }
        return _uiState.value.aiGlobalPolicy
    }

    private fun prepareAiGlobalPolicyWrite(baseRevision: ULong?): PreparedAiPolicyWrite? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        activeAiGlobalPolicyWriteJob.getAndSet(null)?.cancel()
        val writeGen = aiGlobalPolicyWriteGeneration.incrementAndGet()
        aiGlobalPolicyWriteStateVersion.incrementAndGet()
        val endpointEpoch = syncEndpointEpoch.get()
        val lockEpoch = appLockEpoch.get()
        val repoEndpointGen = repository.currentConfigEndpointGeneration()
        val repoMutationEpoch = repository.currentConfigMutationEpoch()
        val current = _uiState.value
        val syncConfigured = current.syncConfigured
        val effectiveBaseRevision = baseRevision ?: current.aiGlobalPolicy.revision
        _uiState.update { state ->
            if (isClosed.get() || state.isAppLocked) {
                return@update state
            }
            state.copy(
                isUpdatingAiGlobalPolicy = syncConfigured,
                aiGlobalPolicyError = null,
                aiGlobalPolicyConflict = null,
                aiGlobalPolicyMessage = null,
            )
        }
        return PreparedAiPolicyWrite(
            writeGen = writeGen,
            endpointEpoch = endpointEpoch,
            lockEpoch = lockEpoch,
            repoEndpointGen = repoEndpointGen,
            repoMutationEpoch = repoMutationEpoch,
            syncConfigured = syncConfigured,
            effectiveBaseRevision = effectiveBaseRevision,
        )
    }

    private suspend fun executeSetAiGlobalEnabled(
        enabled: Boolean,
        prep: PreparedAiPolicyWrite,
    ): FfiAiGlobalPolicy? {
        if (!prep.syncConfigured) {
            return try {
                val policy = withContext(ioDispatcher) {
                    repository.setLocalAiGlobalEnabled(
                        enabled = enabled,
                        baseRevision = prep.effectiveBaseRevision,
                        expectedEndpointGeneration = prep.repoEndpointGen,
                        expectedMutationEpoch = prep.repoMutationEpoch,
                    )
                }
                if (isClosed.get() ||
                    _uiState.value.isAppLocked ||
                    aiGlobalPolicyWriteGeneration.get() != prep.writeGen ||
                    syncEndpointEpoch.get() != prep.endpointEpoch ||
                    appLockEpoch.get() != prep.lockEpoch
                ) {
                    return null
                }
                aiGlobalPolicyWriteStateVersion.incrementAndGet()
                val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(_uiState.value.cachedConfigs)
                val outbox = runCatching { repository.outboxPendingCount() }.getOrDefault(_uiState.value.outboxPending)
                _uiState.update {
                    it.copy(
                        aiGlobalPolicy = policy,
                        aiGlobalPolicyIsCachedFallback = true,
                        isUpdatingAiGlobalPolicy = false,
                        aiGlobalPolicyConflict = null,
                        aiGlobalPolicyError = null,
                        aiGlobalPolicyMessage = "Saved AI policy locally (pending sync).",
                        cachedConfigs = entries,
                        outboxPending = outbox,
                    )
                }
                policy
            } catch (err: CancellationException) {
                throw err
            } catch (err: FfiException.Conflict) {
                if (!isClosed.get() &&
                    !_uiState.value.isAppLocked &&
                    aiGlobalPolicyWriteGeneration.get() == prep.writeGen &&
                    syncEndpointEpoch.get() == prep.endpointEpoch &&
                    appLockEpoch.get() == prep.lockEpoch
                ) {
                    aiGlobalPolicyWriteStateVersion.incrementAndGet()
                    val msg = unwrapFfiErrorMessage(err)
                    _uiState.update {
                        it.copy(
                            isUpdatingAiGlobalPolicy = false,
                            aiGlobalPolicyConflict = msg,
                            aiGlobalPolicyError = msg,
                        )
                    }
                }
                null
            } catch (err: Throwable) {
                if (!isClosed.get() &&
                    !_uiState.value.isAppLocked &&
                    aiGlobalPolicyWriteGeneration.get() == prep.writeGen &&
                    syncEndpointEpoch.get() == prep.endpointEpoch &&
                    appLockEpoch.get() == prep.lockEpoch
                ) {
                    aiGlobalPolicyWriteStateVersion.incrementAndGet()
                    _uiState.update {
                        it.copy(
                            isUpdatingAiGlobalPolicy = false,
                            aiGlobalPolicyError = unwrapFfiErrorMessage(err),
                        )
                    }
                }
                null
            }
        }

        return try {
            val policy = withContext(ioDispatcher) {
                aiGlobalPolicyUpdateExecutor?.invoke(enabled, prep.effectiveBaseRevision)
                    ?: repository.setAiGlobalEnabled(enabled, prep.effectiveBaseRevision)
            }
            if (aiGlobalPolicyWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isUpdatingAiGlobalPolicy = false) }
            }
            if (isClosed.get() ||
                _uiState.value.isAppLocked ||
                aiGlobalPolicyWriteGeneration.get() != prep.writeGen ||
                syncEndpointEpoch.get() != prep.endpointEpoch ||
                appLockEpoch.get() != prep.lockEpoch
            ) {
                return null
            }
            aiGlobalPolicyWriteStateVersion.incrementAndGet()
            val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(_uiState.value.cachedConfigs)
            val outbox = runCatching { repository.outboxPendingCount() }.getOrDefault(_uiState.value.outboxPending)
            _uiState.update {
                it.copy(
                    aiGlobalPolicy = policy,
                    aiGlobalPolicyIsCachedFallback = false,
                    isUpdatingAiGlobalPolicy = false,
                    aiGlobalPolicyConflict = null,
                    aiGlobalPolicyError = null,
                    aiGlobalPolicyMessage = if (policy.enabled) {
                        "Global AI indexing enabled."
                    } else {
                        "Global AI indexing disabled by workspace policy."
                    },
                    cachedConfigs = entries,
                    outboxPending = outbox,
                )
            }
            policy
        } catch (err: CancellationException) {
            if (aiGlobalPolicyWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isUpdatingAiGlobalPolicy = false) }
            }
            throw err
        } catch (err: FfiException.Conflict) {
            if (aiGlobalPolicyWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isUpdatingAiGlobalPolicy = false) }
            }
            if (!isClosed.get() &&
                !_uiState.value.isAppLocked &&
                aiGlobalPolicyWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                aiGlobalPolicyWriteStateVersion.incrementAndGet()
                val msg = unwrapFfiErrorMessage(err)
                _uiState.update {
                    it.copy(
                        aiGlobalPolicyConflict = msg,
                        aiGlobalPolicyError = msg,
                    )
                }
            }
            null
        } catch (err: Throwable) {
            if (aiGlobalPolicyWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isUpdatingAiGlobalPolicy = false) }
            }
            if (!isClosed.get() &&
                !_uiState.value.isAppLocked &&
                aiGlobalPolicyWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                aiGlobalPolicyWriteStateVersion.incrementAndGet()
                _uiState.update {
                    it.copy(aiGlobalPolicyError = unwrapFfiErrorMessage(err))
                }
            }
            null
        }
    }

    private fun prepareConfigRead(key: String): PreparedConfigRead? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        val trimmed = key.trim()
        if (trimmed.isEmpty() || trimmed.length > TypicaRepository.MAX_CONFIG_KEY_LENGTH) {
            _uiState.update {
                it.copy(configError = "Config key must be between 1 and ${TypicaRepository.MAX_CONFIG_KEY_LENGTH} characters.")
            }
            return null
        }
        activeConfigReadJob.getAndSet(null)?.cancel()
        val readGen = configReadGeneration.incrementAndGet()
        val writeStateAtStart = configWriteStateVersion.get()
        val endpointEpoch = syncEndpointEpoch.get()
        val lockEpoch = appLockEpoch.get()
        val syncConfigured = _uiState.value.syncConfigured
        _uiState.update { current ->
            if (isClosed.get() || current.isAppLocked) {
                return@update current
            }
            val cleared = if (!current.isSavingConfig) {
                current.copy(
                    configError = null,
                    configConflict = null,
                    configStatusMessage = null,
                )
            } else {
                current
            }
            if (syncConfigured) cleared.copy(isLoadingConfig = true) else cleared
        }
        return PreparedConfigRead(
            trimmedKey = trimmed,
            readGen = readGen,
            writeStateAtStart = writeStateAtStart,
            endpointEpoch = endpointEpoch,
            lockEpoch = lockEpoch,
            syncConfigured = syncConfigured,
        )
    }

    private suspend fun executeGetRemoteConfig(prep: PreparedConfigRead): FfiConfigEntry? {
        val aiWriteStateAtStart = aiGlobalPolicyWriteStateVersion.get()
        return try {
            val entry = withContext(ioDispatcher) {
                remoteConfigFetchExecutor?.invoke(prep.trimmedKey)
                    ?: repository.getRemoteConfig(prep.trimmedKey)
            }
            if (configReadGeneration.get() == prep.readGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isLoadingConfig = false) }
            }
            if (isClosed.get() ||
                _uiState.value.isAppLocked ||
                configReadGeneration.get() != prep.readGen ||
                configWriteStateVersion.get() != prep.writeStateAtStart ||
                _uiState.value.isSavingConfig ||
                syncEndpointEpoch.get() != prep.endpointEpoch ||
                appLockEpoch.get() != prep.lockEpoch
            ) {
                return null
            }
            val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(_uiState.value.cachedConfigs)
            val syncPolicy = prep.trimmedKey == TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY &&
                aiGlobalPolicyWriteStateVersion.get() == aiWriteStateAtStart &&
                !_uiState.value.isUpdatingAiGlobalPolicy
            val nextPolicy = if (syncPolicy) {
                runCatching { repository.getCachedAiGlobalEnabled() }.getOrNull()
            } else {
                null
            }
            val isKeymapKey = prep.trimmedKey == TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY ||
                prep.trimmedKey == TypicaRepository.KEYMAP_MODE_CONFIG_KEY ||
                prep.trimmedKey == TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY
            val nextKeymapMode = if (isKeymapKey && !_uiState.value.isSavingKeymapConfig) {
                if ((prep.trimmedKey == TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY ||
                        prep.trimmedKey == TypicaRepository.KEYMAP_MODE_CONFIG_KEY) &&
                    entry != null
                ) {
                    repository.parseKeymapModeJson(entry.valueJson)
                        ?: repository.resolveConfiguredKeymapMode(_uiState.value.keymapMode)
                } else {
                    repository.resolveConfiguredKeymapMode(_uiState.value.keymapMode)
                }
            } else {
                null
            }
            val evaluatedRemoteOverrides = if (
                prep.trimmedKey == TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY &&
                !_uiState.value.isSavingKeymapConfig
            ) {
                val candidate = entry ?: resolveKeymapOverridesEntryForApproval()
                evaluateKeymapOverridesEntry(candidate, isLocalSave = false)
            } else {
                null
            }
            var notifyMode: FfiKeymapMode? = null
            var notifyOverrides: String? = null
            var notifyLocallyApproved = false
            _uiState.update { current ->
                if (isKeymapKey && !current.isSavingKeymapConfig) {
                    notifyMode = nextKeymapMode ?: current.keymapMode
                    if (evaluatedRemoteOverrides != null) {
                        notifyOverrides = evaluatedRemoteOverrides.activeOverridesJson
                        notifyLocallyApproved = evaluatedRemoteOverrides.isLocallyApproved
                    } else {
                        notifyOverrides = current.keymapOverridesJson
                        notifyLocallyApproved = current.isActiveKeymapOverridesLocallyApproved
                    }
                }
                current.copy(
                    isLoadingConfig = false,
                    inspectedConfigEntry = entry,
                    inspectedConfigIsCachedFallback = false,
                    configError = null,
                    configConflict = null,
                    configStatusMessage = if (entry == null) {
                        "Config key '${prep.trimmedKey}' is not set on server."
                    } else {
                        "Loaded '${prep.trimmedKey}' (rev ${entry.revision})."
                    },
                    cachedConfigs = entries,
                    aiGlobalPolicy = nextPolicy ?: current.aiGlobalPolicy,
                    aiGlobalPolicyIsCachedFallback = if (nextPolicy != null) false else current.aiGlobalPolicyIsCachedFallback,
                    keymapMode = notifyMode ?: current.keymapMode,
                    keymapModeEntry = if (prep.trimmedKey == TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY && !current.isSavingKeymapConfig) {
                        entry
                    } else {
                        current.keymapModeEntry
                    },
                    keymapOverridesJson = if (isKeymapKey && !current.isSavingKeymapConfig) notifyOverrides else current.keymapOverridesJson,
                    keymapOverridesEntry = if (prep.trimmedKey == TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY && !current.isSavingKeymapConfig) {
                        entry
                    } else {
                        current.keymapOverridesEntry
                    },
                    pendingRemoteKeymapOverrides = if (evaluatedRemoteOverrides != null && !current.isSavingKeymapConfig) {
                        evaluatedRemoteOverrides.pendingRemote
                    } else {
                        current.pendingRemoteKeymapOverrides
                    },
                    isActiveKeymapOverridesLocallyApproved = if (isKeymapKey && !current.isSavingKeymapConfig) {
                        notifyLocallyApproved
                    } else {
                        current.isActiveKeymapOverridesLocallyApproved
                    },
                )
            }
            if (notifyMode != null) {
                notifyKeymapBridges(notifyMode!!, notifyOverrides, locallyApproved = notifyLocallyApproved)
            }
            entry
        } catch (err: CancellationException) {
            if (configReadGeneration.get() == prep.readGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isLoadingConfig = false) }
            }
            throw err
        } catch (err: FfiException.Auth) {
            handleConfigReadError(prep, unwrapFfiErrorMessage(err), isConflict = false)
        } catch (err: FfiException.InvalidInput) {
            handleConfigReadError(prep, unwrapFfiErrorMessage(err), isConflict = false)
        } catch (err: FfiException.Conflict) {
            handleConfigReadError(prep, unwrapFfiErrorMessage(err), isConflict = true)
        } catch (_: Throwable) {
            loadCachedConfigFallback(
                key = prep.trimmedKey,
                noticePrefix = "Remote config unavailable",
                readGeneration = prep.readGen,
                writeStateAtStart = prep.writeStateAtStart,
                endpointEpoch = prep.endpointEpoch,
                lockEpoch = prep.lockEpoch,
            )
        }
    }

    private fun handleConfigReadError(
        prep: PreparedConfigRead,
        message: String,
        isConflict: Boolean,
    ): FfiConfigEntry? {
        if (configReadGeneration.get() == prep.readGen &&
            syncEndpointEpoch.get() == prep.endpointEpoch &&
            appLockEpoch.get() == prep.lockEpoch
        ) {
            _uiState.update { it.copy(isLoadingConfig = false) }
        }
        if (isClosed.get() ||
            _uiState.value.isAppLocked ||
            configReadGeneration.get() != prep.readGen ||
            configWriteStateVersion.get() != prep.writeStateAtStart ||
            _uiState.value.isSavingConfig ||
            syncEndpointEpoch.get() != prep.endpointEpoch ||
            appLockEpoch.get() != prep.lockEpoch
        ) {
            return null
        }
        _uiState.update {
            it.copy(
                configConflict = if (isConflict) message else it.configConflict,
                configError = message,
            )
        }
        return null
    }

    private fun prepareConfigWrite(
        key: String,
        baseRevision: ULong?,
    ): PreparedConfigWrite? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        val trimmed = key.trim()
        if (trimmed.isEmpty() || trimmed.length > TypicaRepository.MAX_CONFIG_KEY_LENGTH) {
            _uiState.update {
                it.copy(configError = "Config key must be between 1 and ${TypicaRepository.MAX_CONFIG_KEY_LENGTH} characters.")
            }
            return null
        }
        activeConfigWriteJob.getAndSet(null)?.cancel()
        val writeGen = configWriteGeneration.incrementAndGet()
        configWriteStateVersion.incrementAndGet()
        val endpointEpoch = syncEndpointEpoch.get()
        val lockEpoch = appLockEpoch.get()
        val syncConfigured = _uiState.value.syncConfigured
        _uiState.update { current ->
            if (isClosed.get() || current.isAppLocked) {
                return@update current
            }
            current.copy(
                isSavingConfig = syncConfigured,
                configError = null,
                configConflict = null,
                configStatusMessage = null,
            )
        }
        return PreparedConfigWrite(
            trimmedKey = trimmed,
            writeGen = writeGen,
            endpointEpoch = endpointEpoch,
            lockEpoch = lockEpoch,
            syncConfigured = syncConfigured,
            baseRevision = baseRevision,
        )
    }

    private suspend fun executePutRemoteConfig(
        valueJson: String,
        prep: PreparedConfigWrite,
    ): FfiConfigEntry? {
        return try {
            val entry = withContext(ioDispatcher) {
                remoteConfigPutExecutor?.invoke(prep.trimmedKey, valueJson, prep.baseRevision)
                    ?: repository.putRemoteConfig(prep.trimmedKey, valueJson, prep.baseRevision)
            }
            if (configWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isSavingConfig = false) }
            }
            if (isClosed.get() ||
                _uiState.value.isAppLocked ||
                configWriteGeneration.get() != prep.writeGen ||
                syncEndpointEpoch.get() != prep.endpointEpoch ||
                appLockEpoch.get() != prep.lockEpoch
            ) {
                return null
            }
            configWriteStateVersion.incrementAndGet()
            val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(_uiState.value.cachedConfigs)
            val outbox = runCatching { repository.outboxPendingCount() }.getOrDefault(_uiState.value.outboxPending)
            val isPolicyKey = entry.key == TypicaRepository.AI_GLOBAL_ENABLED_CONFIG_KEY
            val updatedPolicy = if (isPolicyKey) {
                aiGlobalPolicyWriteStateVersion.incrementAndGet()
                runCatching { repository.getCachedAiGlobalEnabled() }.getOrNull()
            } else {
                null
            }
            val isKeymapKey = entry.key == TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY ||
                entry.key == TypicaRepository.KEYMAP_MODE_CONFIG_KEY ||
                entry.key == TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY
            var notifyMode: FfiKeymapMode? = null
            var notifyOverrides: String? = null
            var notifyLocallyApproved = false
            val evaluatedPutOverrides = if (entry.key == TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY) {
                val isMatchedLocalOverridesSave =
                    prep.trimmedKey == TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY &&
                        doesReturnedKeymapOverridesMatchSubmitted(
                            submittedJson = valueJson,
                            returnedValueJson = entry.valueJson,
                        )
                evaluateKeymapOverridesEntry(entry, isLocalSave = isMatchedLocalOverridesSave)
            } else {
                null
            }
            if (isKeymapKey) {
                keymapWriteStateVersion.incrementAndGet()
            }
            _uiState.update { current ->
                val resolvedMode = when (entry.key) {
                    TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY, TypicaRepository.KEYMAP_MODE_CONFIG_KEY ->
                        repository.parseKeymapModeJson(entry.valueJson) ?: current.keymapMode
                    else -> current.keymapMode
                }
                val resolvedOverrides = if (evaluatedPutOverrides != null) {
                    evaluatedPutOverrides.activeOverridesJson
                } else {
                    current.keymapOverridesJson
                }
                val resolvedLocallyApproved = if (evaluatedPutOverrides != null) {
                    evaluatedPutOverrides.isLocallyApproved
                } else {
                    current.isActiveKeymapOverridesLocallyApproved
                }
                if (isKeymapKey) {
                    notifyMode = resolvedMode
                    notifyOverrides = resolvedOverrides
                    notifyLocallyApproved = resolvedLocallyApproved
                }
                current.copy(
                    isSavingConfig = false,
                    inspectedConfigEntry = entry,
                    inspectedConfigIsCachedFallback = false,
                    configConflict = null,
                    configError = null,
                    configStatusMessage = if (evaluatedPutOverrides?.pendingRemote != null) {
                        "Saved '${entry.key}' (rev ${entry.revision}); remote keymap.overrides requires local approval."
                    } else {
                        "Saved '${entry.key}' (rev ${entry.revision})."
                    },
                    cachedConfigs = entries,
                    outboxPending = outbox,
                    aiGlobalPolicy = updatedPolicy ?: current.aiGlobalPolicy,
                    aiGlobalPolicyIsCachedFallback = if (isPolicyKey) false else current.aiGlobalPolicyIsCachedFallback,
                    aiGlobalPolicyConflict = if (isPolicyKey) null else current.aiGlobalPolicyConflict,
                    aiGlobalPolicyError = if (isPolicyKey) null else current.aiGlobalPolicyError,
                    keymapMode = if (isKeymapKey) resolvedMode else current.keymapMode,
                    keymapModeEntry = if (entry.key == TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY) entry else current.keymapModeEntry,
                    keymapOverridesJson = if (isKeymapKey) resolvedOverrides else current.keymapOverridesJson,
                    keymapOverridesEntry = if (entry.key == TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY) entry else current.keymapOverridesEntry,
                    pendingRemoteKeymapOverrides = if (evaluatedPutOverrides != null) {
                        evaluatedPutOverrides.pendingRemote
                    } else {
                        current.pendingRemoteKeymapOverrides
                    },
                    isActiveKeymapOverridesLocallyApproved = if (isKeymapKey) {
                        resolvedLocallyApproved
                    } else {
                        current.isActiveKeymapOverridesLocallyApproved
                    },
                    keymapConfigStatusMessage = if (evaluatedPutOverrides?.pendingRemote != null) {
                        "Remote keymap.overrides (rev ${entry.revision}) requires local approval."
                    } else {
                        current.keymapConfigStatusMessage
                    },
                    keymapConfigConflict = if (isKeymapKey) null else current.keymapConfigConflict,
                    keymapConfigError = if (isKeymapKey) null else current.keymapConfigError,
                )
            }
            if (notifyMode != null) {
                notifyKeymapBridges(notifyMode!!, notifyOverrides, locallyApproved = notifyLocallyApproved)
            }
            entry
        } catch (err: CancellationException) {
            if (configWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isSavingConfig = false) }
            }
            throw err
        } catch (err: FfiException.Conflict) {
            if (configWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isSavingConfig = false) }
            }
            if (!isClosed.get() &&
                !_uiState.value.isAppLocked &&
                configWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                configWriteStateVersion.incrementAndGet()
                val msg = unwrapFfiErrorMessage(err)
                _uiState.update {
                    it.copy(
                        configConflict = msg,
                        configError = msg,
                    )
                }
            }
            null
        } catch (err: Throwable) {
            if (configWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isSavingConfig = false) }
            }
            if (!isClosed.get() &&
                !_uiState.value.isAppLocked &&
                configWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                configWriteStateVersion.incrementAndGet()
                _uiState.update {
                    it.copy(configError = unwrapFfiErrorMessage(err))
                }
            }
            null
        }
    }

    private fun loadCachedAiPolicyFallback(
        notice: String,
        readGeneration: Long,
        writeStateAtStart: Long,
        endpointEpoch: Long,
        lockEpoch: Long,
    ): FfiAiGlobalPolicy {
        if (aiGlobalPolicyReadGeneration.get() == readGeneration &&
            syncEndpointEpoch.get() == endpointEpoch &&
            appLockEpoch.get() == lockEpoch
        ) {
            _uiState.update { it.copy(isLoadingAiGlobalPolicy = false) }
        }
        if (isClosed.get() ||
            _uiState.value.isAppLocked ||
            aiGlobalPolicyReadGeneration.get() != readGeneration ||
            aiGlobalPolicyWriteStateVersion.get() != writeStateAtStart ||
            _uiState.value.isUpdatingAiGlobalPolicy ||
            syncEndpointEpoch.get() != endpointEpoch ||
            appLockEpoch.get() != lockEpoch
        ) {
            return if (_uiState.value.isAppLocked) defaultAiGlobalPolicy() else _uiState.value.aiGlobalPolicy
        }
        val cached = runCatching { repository.getCachedAiGlobalEnabled() }.getOrDefault(defaultAiGlobalPolicy())
        val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(_uiState.value.cachedConfigs)
        _uiState.update {
            it.copy(
                aiGlobalPolicy = cached,
                aiGlobalPolicyIsCachedFallback = true,
                isLoadingAiGlobalPolicy = false,
                aiGlobalPolicyError = null,
                aiGlobalPolicyConflict = null,
                aiGlobalPolicyMessage = notice,
                cachedConfigs = entries,
            )
        }
        return cached
    }

    private fun loadCachedConfigFallback(
        key: String,
        noticePrefix: String,
        readGeneration: Long,
        writeStateAtStart: Long,
        endpointEpoch: Long,
        lockEpoch: Long,
    ): FfiConfigEntry? {
        if (configReadGeneration.get() == readGeneration &&
            syncEndpointEpoch.get() == endpointEpoch &&
            appLockEpoch.get() == lockEpoch
        ) {
            _uiState.update { it.copy(isLoadingConfig = false) }
        }
        if (isClosed.get() ||
            _uiState.value.isAppLocked ||
            configReadGeneration.get() != readGeneration ||
            configWriteStateVersion.get() != writeStateAtStart ||
            _uiState.value.isSavingConfig ||
            syncEndpointEpoch.get() != endpointEpoch ||
            appLockEpoch.get() != lockEpoch
        ) {
            return null
        }
        val cached = runCatching { repository.getCachedConfig(key) }.getOrNull()
        val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(_uiState.value.cachedConfigs)
        _uiState.update {
            it.copy(
                isLoadingConfig = false,
                inspectedConfigEntry = cached,
                inspectedConfigIsCachedFallback = true,
                configError = null,
                configConflict = null,
                configStatusMessage = if (cached == null) {
                    "$noticePrefix — no cached config for '$key'."
                } else {
                    "$noticePrefix — showing cached config for '$key'."
                },
                cachedConfigs = entries,
            )
        }
        return cached
    }

    private fun reloadCachedConfigAndAiPolicy(markCachedFallbackIfConfigured: Boolean) {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return
        }
        val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(emptyList())
        val policy = runCatching { repository.getCachedAiGlobalEnabled() }.getOrDefault(defaultAiGlobalPolicy())
        val modeEntry = runCatching { repository.getCachedConfig(TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY) }.getOrNull()
        val overridesEntry = resolveKeymapOverridesEntryForApproval()
        val resolvedMode = repository.resolveConfiguredKeymapMode(_uiState.value.keymapMode)
        val evaluatedOverrides = if (_uiState.value.isSavingKeymapConfig) {
            null
        } else {
            evaluateKeymapOverridesEntry(overridesEntry, isLocalSave = false)
        }
        val outbox = runCatching { repository.outboxPendingCount() }.getOrDefault(_uiState.value.outboxPending)
        var notifyMode: FfiKeymapMode? = null
        var notifyOverrides: String? = null
        var notifyLocallyApproved = false
        _uiState.update { current ->
            if (isClosed.get() || current.isAppLocked) {
                return@update current
            }
            val nextPolicy = if (current.isUpdatingAiGlobalPolicy) current.aiGlobalPolicy else policy
            val nextMode = if (current.isSavingKeymapConfig) current.keymapMode else resolvedMode
            val nextOverrides = if (current.isSavingKeymapConfig) {
                current.keymapOverridesJson
            } else {
                evaluatedOverrides?.activeOverridesJson
            }
            val nextLocallyApproved = if (current.isSavingKeymapConfig) {
                current.isActiveKeymapOverridesLocallyApproved
            } else {
                evaluatedOverrides?.isLocallyApproved ?: false
            }
            val nextPendingRemote = if (current.isSavingKeymapConfig) {
                current.pendingRemoteKeymapOverrides
            } else {
                evaluatedOverrides?.pendingRemote
            }
            notifyMode = nextMode
            notifyOverrides = nextOverrides
            notifyLocallyApproved = nextLocallyApproved
            current.copy(
                aiGlobalPolicy = nextPolicy,
                aiGlobalPolicyIsCachedFallback = if (markCachedFallbackIfConfigured) {
                    nextPolicy.configured
                } else {
                    current.aiGlobalPolicyIsCachedFallback
                },
                keymapMode = nextMode,
                keymapModeEntry = if (current.isSavingKeymapConfig) current.keymapModeEntry else modeEntry,
                keymapOverridesJson = nextOverrides,
                keymapOverridesEntry = if (current.isSavingKeymapConfig) current.keymapOverridesEntry else overridesEntry,
                pendingRemoteKeymapOverrides = nextPendingRemote,
                isActiveKeymapOverridesLocallyApproved = nextLocallyApproved,
                keymapConfigIsCachedFallback = if (markCachedFallbackIfConfigured) {
                    modeEntry != null || overridesEntry != null
                } else {
                    current.keymapConfigIsCachedFallback
                },
                cachedConfigs = entries,
                outboxPending = outbox,
            )
        }
        if (notifyMode != null) {
            notifyKeymapBridges(notifyMode!!, notifyOverrides, locallyApproved = notifyLocallyApproved)
        }
    }

    private fun cancelConfigAndAiPolicyOperations(resetPolicyToDefault: Boolean) {
        aiGlobalPolicyReadGeneration.incrementAndGet()
        aiGlobalPolicyWriteGeneration.incrementAndGet()
        aiGlobalPolicyWriteStateVersion.incrementAndGet()
        configReadGeneration.incrementAndGet()
        configWriteGeneration.incrementAndGet()
        configWriteStateVersion.incrementAndGet()
        keymapReadGeneration.incrementAndGet()
        keymapWriteGeneration.incrementAndGet()
        keymapWriteStateVersion.incrementAndGet()
        activeAiGlobalPolicyReadJob.getAndSet(null)?.cancel()
        activeAiGlobalPolicyWriteJob.getAndSet(null)?.cancel()
        activeConfigReadJob.getAndSet(null)?.cancel()
        activeConfigWriteJob.getAndSet(null)?.cancel()
        activeKeymapReadJob.getAndSet(null)?.cancel()
        activeKeymapWriteJob.getAndSet(null)?.cancel()
        if (resetPolicyToDefault) {
            _uiState.update {
                it.copy(
                    aiGlobalPolicy = defaultAiGlobalPolicy(),
                    aiGlobalPolicyIsCachedFallback = false,
                    isLoadingAiGlobalPolicy = false,
                    isUpdatingAiGlobalPolicy = false,
                    aiGlobalPolicyMessage = null,
                    aiGlobalPolicyError = null,
                    aiGlobalPolicyConflict = null,
                    cachedConfigs = emptyList(),
                    inspectedConfigEntry = null,
                    inspectedConfigIsCachedFallback = false,
                    isLoadingConfig = false,
                    isSavingConfig = false,
                    configStatusMessage = null,
                    configError = null,
                    configConflict = null,
                    keymapModeEntry = null,
                    keymapOverridesJson = null,
                    keymapOverridesEntry = null,
                    pendingRemoteKeymapOverrides = null,
                    isActiveKeymapOverridesLocallyApproved = false,
                    keymapConfigIsCachedFallback = false,
                    isLoadingKeymapConfig = false,
                    isSavingKeymapConfig = false,
                    keymapConfigStatusMessage = null,
                    keymapConfigError = null,
                    keymapConfigConflict = null,
                )
            }
        }
    }

    private data class PreparedKeymapRead(
        val readGen: Long,
        val writeStateAtStart: Long,
        val endpointEpoch: Long,
        val lockEpoch: Long,
        val syncConfigured: Boolean,
    )

    private data class PreparedKeymapWrite(
        val writeGen: Long,
        val endpointEpoch: Long,
        val lockEpoch: Long,
        val syncConfigured: Boolean,
        val baseRevision: ULong?,
    )

    private fun prepareKeymapConfigRead(): PreparedKeymapRead? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        activeKeymapReadJob.getAndSet(null)?.cancel()
        val readGen = keymapReadGeneration.incrementAndGet()
        val writeStateAtStart = keymapWriteStateVersion.get()
        val endpointEpoch = syncEndpointEpoch.get()
        val lockEpoch = appLockEpoch.get()
        val syncConfigured = _uiState.value.syncConfigured
        _uiState.update { current ->
            if (isClosed.get() || current.isAppLocked) {
                return@update current
            }
            val cleared = if (!current.isSavingKeymapConfig) {
                current.copy(
                    keymapConfigError = null,
                    keymapConfigConflict = null,
                    keymapConfigStatusMessage = null,
                )
            } else {
                current
            }
            if (syncConfigured) cleared.copy(isLoadingKeymapConfig = true) else cleared
        }
        return PreparedKeymapRead(
            readGen = readGen,
            writeStateAtStart = writeStateAtStart,
            endpointEpoch = endpointEpoch,
            lockEpoch = lockEpoch,
            syncConfigured = syncConfigured,
        )
    }

    private suspend fun executeGetRemoteKeymapConfig(prep: PreparedKeymapRead) {
        try {
            val remoteMode = withContext(ioDispatcher) {
                remoteConfigFetchExecutor?.invoke(TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY)
                    ?: repository.getRemoteConfig(TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY)
            }
            val remoteOverrides = withContext(ioDispatcher) {
                remoteConfigFetchExecutor?.invoke(TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY)
                    ?: repository.getRemoteConfig(TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY)
            }
            if (keymapReadGeneration.get() == prep.readGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isLoadingKeymapConfig = false) }
            }
            if (isClosed.get() ||
                _uiState.value.isAppLocked ||
                keymapReadGeneration.get() != prep.readGen ||
                keymapWriteStateVersion.get() != prep.writeStateAtStart ||
                _uiState.value.isSavingKeymapConfig ||
                syncEndpointEpoch.get() != prep.endpointEpoch ||
                appLockEpoch.get() != prep.lockEpoch
            ) {
                return
            }
            val cachedModeEntry = remoteMode
                ?: runCatching { repository.getCachedConfig(TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY) }.getOrNull()
            val cachedOverridesEntry = remoteOverrides ?: resolveKeymapOverridesEntryForApproval()
            val resolvedMode = remoteMode?.let { repository.parseKeymapModeJson(it.valueJson) }
                ?: repository.resolveConfiguredKeymapMode(_uiState.value.keymapMode)
            val evaluatedOverrides = evaluateKeymapOverridesEntry(cachedOverridesEntry, isLocalSave = false)
            val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(_uiState.value.cachedConfigs)
            val pending = evaluatedOverrides.pendingRemote
            _uiState.update {
                it.copy(
                    keymapMode = resolvedMode,
                    keymapModeEntry = cachedModeEntry,
                    keymapOverridesJson = evaluatedOverrides.activeOverridesJson,
                    keymapOverridesEntry = cachedOverridesEntry,
                    pendingRemoteKeymapOverrides = pending,
                    isActiveKeymapOverridesLocallyApproved = evaluatedOverrides.isLocallyApproved,
                    keymapConfigIsCachedFallback = false,
                    isLoadingKeymapConfig = false,
                    keymapConfigError = null,
                    keymapConfigConflict = null,
                    keymapConfigStatusMessage = if (pending != null) {
                        "Remote keymap.overrides (rev ${pending.revision}) requires local approval."
                    } else {
                        "Synced keymap config."
                    },
                    cachedConfigs = entries,
                )
            }
            notifyKeymapBridges(
                resolvedMode,
                evaluatedOverrides.activeOverridesJson,
                locallyApproved = evaluatedOverrides.isLocallyApproved,
            )
        } catch (err: CancellationException) {
            if (keymapReadGeneration.get() == prep.readGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isLoadingKeymapConfig = false) }
            }
            throw err
        } catch (err: FfiException.Auth) {
            handleKeymapReadError(prep, unwrapFfiErrorMessage(err), isConflict = false)
        } catch (err: FfiException.InvalidInput) {
            handleKeymapReadError(prep, unwrapFfiErrorMessage(err), isConflict = false)
        } catch (err: FfiException.Conflict) {
            handleKeymapReadError(prep, unwrapFfiErrorMessage(err), isConflict = true)
        } catch (_: Throwable) {
            loadCachedKeymapFallback(
                notice = "Remote keymap config unavailable — using cached local config.",
                readGeneration = prep.readGen,
                writeStateAtStart = prep.writeStateAtStart,
                endpointEpoch = prep.endpointEpoch,
                lockEpoch = prep.lockEpoch,
            )
        }
    }

    private fun handleKeymapReadError(
        prep: PreparedKeymapRead,
        message: String,
        isConflict: Boolean,
    ) {
        if (keymapReadGeneration.get() == prep.readGen &&
            syncEndpointEpoch.get() == prep.endpointEpoch &&
            appLockEpoch.get() == prep.lockEpoch
        ) {
            _uiState.update { it.copy(isLoadingKeymapConfig = false) }
        }
        if (isClosed.get() ||
            _uiState.value.isAppLocked ||
            keymapReadGeneration.get() != prep.readGen ||
            keymapWriteStateVersion.get() != prep.writeStateAtStart ||
            _uiState.value.isSavingKeymapConfig ||
            syncEndpointEpoch.get() != prep.endpointEpoch ||
            appLockEpoch.get() != prep.lockEpoch
        ) {
            return
        }
        _uiState.update {
            it.copy(
                keymapConfigConflict = if (isConflict) message else it.keymapConfigConflict,
                keymapConfigError = message,
            )
        }
    }

    private fun loadCachedKeymapFallback(
        notice: String,
        readGeneration: Long,
        writeStateAtStart: Long,
        endpointEpoch: Long,
        lockEpoch: Long,
    ) {
        if (keymapReadGeneration.get() == readGeneration &&
            syncEndpointEpoch.get() == endpointEpoch &&
            appLockEpoch.get() == lockEpoch
        ) {
            _uiState.update { it.copy(isLoadingKeymapConfig = false) }
        }
        if (isClosed.get() ||
            _uiState.value.isAppLocked ||
            keymapReadGeneration.get() != readGeneration ||
            keymapWriteStateVersion.get() != writeStateAtStart ||
            _uiState.value.isSavingKeymapConfig ||
            syncEndpointEpoch.get() != endpointEpoch ||
            appLockEpoch.get() != lockEpoch
        ) {
            return
        }
        val modeEntry = runCatching { repository.getCachedConfig(TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY) }.getOrNull()
        val overridesEntry = resolveKeymapOverridesEntryForApproval()
        val resolvedMode = repository.resolveConfiguredKeymapMode(_uiState.value.keymapMode)
        val evaluatedOverrides = evaluateKeymapOverridesEntry(overridesEntry, isLocalSave = false)
        val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(_uiState.value.cachedConfigs)
        _uiState.update {
            it.copy(
                keymapMode = resolvedMode,
                keymapModeEntry = modeEntry,
                keymapOverridesJson = evaluatedOverrides.activeOverridesJson,
                keymapOverridesEntry = overridesEntry,
                pendingRemoteKeymapOverrides = evaluatedOverrides.pendingRemote,
                isActiveKeymapOverridesLocallyApproved = evaluatedOverrides.isLocallyApproved,
                keymapConfigIsCachedFallback = true,
                isLoadingKeymapConfig = false,
                keymapConfigError = null,
                keymapConfigConflict = null,
                keymapConfigStatusMessage = notice,
                cachedConfigs = entries,
            )
        }
        notifyKeymapBridges(
            resolvedMode,
            evaluatedOverrides.activeOverridesJson,
            locallyApproved = evaluatedOverrides.isLocallyApproved,
        )
    }

    private fun prepareKeymapConfigWrite(baseRevision: ULong?): PreparedKeymapWrite? {
        if (isClosed.get() || _uiState.value.isAppLocked) {
            return null
        }
        activeKeymapWriteJob.getAndSet(null)?.cancel()
        val writeGen = keymapWriteGeneration.incrementAndGet()
        keymapWriteStateVersion.incrementAndGet()
        val endpointEpoch = syncEndpointEpoch.get()
        val lockEpoch = appLockEpoch.get()
        val syncConfigured = _uiState.value.syncConfigured
        _uiState.update { current ->
            if (isClosed.get() || current.isAppLocked) {
                return@update current
            }
            current.copy(
                isSavingKeymapConfig = syncConfigured,
                keymapConfigError = null,
                keymapConfigConflict = null,
                keymapConfigStatusMessage = null,
            )
        }
        return PreparedKeymapWrite(
            writeGen = writeGen,
            endpointEpoch = endpointEpoch,
            lockEpoch = lockEpoch,
            syncConfigured = syncConfigured,
            baseRevision = baseRevision,
        )
    }

    private suspend fun executeSaveKeymapMode(
        mode: FfiKeymapMode,
        prep: PreparedKeymapWrite,
    ): FfiKeymapMode? {
        val encoded = repository.encodeKeymapModeJson(mode)
        if (!prep.syncConfigured) {
            return try {
                val effectiveBase = prep.baseRevision ?: _uiState.value.keymapModeEntry?.revision
                val updatedEntry = withContext(ioDispatcher) {
                    repository.setConfig(TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY, encoded, effectiveBase)
                    repository.setConfig(TypicaRepository.KEYMAP_MODE_CONFIG_KEY, encoded, null)
                    repository.getCachedConfig(TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY)
                }
                if (isClosed.get() ||
                    _uiState.value.isAppLocked ||
                    keymapWriteGeneration.get() != prep.writeGen ||
                    syncEndpointEpoch.get() != prep.endpointEpoch ||
                    appLockEpoch.get() != prep.lockEpoch
                ) {
                    return null
                }
                keymapWriteStateVersion.incrementAndGet()
                val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(_uiState.value.cachedConfigs)
                val outbox = runCatching { repository.outboxPendingCount() }.getOrDefault(_uiState.value.outboxPending)
                val currentState = _uiState.value
                val currentOverrides = currentState.keymapOverridesJson
                val currentLocallyApproved = currentState.isActiveKeymapOverridesLocallyApproved
                _uiState.update {
                    it.copy(
                        keymapMode = mode,
                        keymapModeEntry = updatedEntry,
                        keymapConfigIsCachedFallback = true,
                        isSavingKeymapConfig = false,
                        keymapConfigConflict = null,
                        keymapConfigError = null,
                        keymapConfigStatusMessage = "Saved keymap.mode locally (pending sync).",
                        cachedConfigs = entries,
                        outboxPending = outbox,
                    )
                }
                notifyKeymapBridges(mode, currentOverrides, locallyApproved = currentLocallyApproved)
                mode
            } catch (err: CancellationException) {
                throw err
            } catch (err: FfiException.Conflict) {
                handleKeymapWriteConflict(prep, unwrapFfiErrorMessage(err))
                null
            } catch (err: Throwable) {
                handleKeymapWriteError(prep, unwrapFfiErrorMessage(err))
                null
            }
        }

        val effectiveBaseRevision = prep.baseRevision
            ?: _uiState.value.keymapModeEntry?.revision
            ?: runCatching { repository.getCachedConfig(TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY)?.revision }.getOrNull()
        return try {
            val entry = withContext(ioDispatcher) {
                remoteConfigPutExecutor?.invoke(
                    TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY,
                    encoded,
                    effectiveBaseRevision,
                ) ?: repository.putRemoteConfig(
                    TypicaRepository.KEYMAP_MODE_REMOTE_CONFIG_KEY,
                    encoded,
                    effectiveBaseRevision,
                )
            }
            if (keymapWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isSavingKeymapConfig = false) }
            }
            if (isClosed.get() ||
                _uiState.value.isAppLocked ||
                keymapWriteGeneration.get() != prep.writeGen ||
                syncEndpointEpoch.get() != prep.endpointEpoch ||
                appLockEpoch.get() != prep.lockEpoch
            ) {
                return null
            }
            keymapWriteStateVersion.incrementAndGet()
            val appliedMode = repository.parseKeymapModeJson(entry.valueJson) ?: mode
            val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(_uiState.value.cachedConfigs)
            val outbox = runCatching { repository.outboxPendingCount() }.getOrDefault(_uiState.value.outboxPending)
            val currentState = _uiState.value
            val currentOverrides = currentState.keymapOverridesJson
            val currentLocallyApproved = currentState.isActiveKeymapOverridesLocallyApproved
            _uiState.update {
                it.copy(
                    keymapMode = appliedMode,
                    keymapModeEntry = entry,
                    keymapConfigIsCachedFallback = false,
                    isSavingKeymapConfig = false,
                    keymapConfigConflict = null,
                    keymapConfigError = null,
                    keymapConfigStatusMessage = "Saved keymap.mode (rev ${entry.revision}).",
                    cachedConfigs = entries,
                    outboxPending = outbox,
                )
            }
            notifyKeymapBridges(appliedMode, currentOverrides, locallyApproved = currentLocallyApproved)
            appliedMode
        } catch (err: CancellationException) {
            if (keymapWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isSavingKeymapConfig = false) }
            }
            throw err
        } catch (err: FfiException.Conflict) {
            handleKeymapWriteConflict(prep, unwrapFfiErrorMessage(err))
            null
        } catch (err: Throwable) {
            handleKeymapWriteError(prep, unwrapFfiErrorMessage(err))
            null
        }
    }

    private suspend fun executeSaveKeymapOverrides(
        normalizedJson: String,
        prep: PreparedKeymapWrite,
    ): FfiConfigEntry? {
        if (!prep.syncConfigured) {
            return try {
                val effectiveBase = prep.baseRevision ?: _uiState.value.keymapOverridesEntry?.revision
                val savedEntry = withContext(ioDispatcher) {
                    repository.setConfig(TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY, normalizedJson, effectiveBase)
                    repository.getCachedConfig(TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY)
                }
                if (isClosed.get() ||
                    _uiState.value.isAppLocked ||
                    keymapWriteGeneration.get() != prep.writeGen ||
                    syncEndpointEpoch.get() != prep.endpointEpoch ||
                    appLockEpoch.get() != prep.lockEpoch
                ) {
                    return null
                }
                keymapWriteStateVersion.incrementAndGet()
                val localEntry = savedEntry ?: FfiConfigEntry(
                    key = TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY,
                    valueJson = normalizedJson,
                    revision = (_uiState.value.keymapOverridesEntry?.revision ?: 0uL) + 1uL,
                    updatedAt = System.currentTimeMillis(),
                )
                val evaluatedOverrides = evaluateKeymapOverridesEntry(localEntry, isLocalSave = true)
                val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(_uiState.value.cachedConfigs)
                val outbox = runCatching { repository.outboxPendingCount() }.getOrDefault(_uiState.value.outboxPending)
                val currentMode = _uiState.value.keymapMode
                _uiState.update {
                    it.copy(
                        keymapOverridesEntry = localEntry,
                        keymapOverridesJson = evaluatedOverrides.activeOverridesJson,
                        pendingRemoteKeymapOverrides = evaluatedOverrides.pendingRemote,
                        isActiveKeymapOverridesLocallyApproved = evaluatedOverrides.isLocallyApproved,
                        keymapConfigIsCachedFallback = true,
                        isSavingKeymapConfig = false,
                        keymapConfigConflict = null,
                        keymapConfigError = null,
                        keymapConfigStatusMessage = "Saved keymap.overrides locally (pending sync).",
                        cachedConfigs = entries,
                        outboxPending = outbox,
                    )
                }
                notifyKeymapBridges(
                    currentMode,
                    evaluatedOverrides.activeOverridesJson,
                    locallyApproved = evaluatedOverrides.isLocallyApproved,
                )
                localEntry
            } catch (err: CancellationException) {
                throw err
            } catch (err: FfiException.Conflict) {
                handleKeymapWriteConflict(prep, unwrapFfiErrorMessage(err))
                null
            } catch (err: Throwable) {
                handleKeymapWriteError(prep, unwrapFfiErrorMessage(err))
                null
            }
        }

        val effectiveBaseRevision = prep.baseRevision
            ?: _uiState.value.keymapOverridesEntry?.revision
            ?: runCatching { repository.getCachedConfig(TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY)?.revision }.getOrNull()
        return try {
            val entry = withContext(ioDispatcher) {
                remoteConfigPutExecutor?.invoke(
                    TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY,
                    normalizedJson,
                    effectiveBaseRevision,
                ) ?: repository.putRemoteConfig(
                    TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY,
                    normalizedJson,
                    effectiveBaseRevision,
                )
            }
            if (keymapWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isSavingKeymapConfig = false) }
            }
            if (isClosed.get() ||
                _uiState.value.isAppLocked ||
                keymapWriteGeneration.get() != prep.writeGen ||
                syncEndpointEpoch.get() != prep.endpointEpoch ||
                appLockEpoch.get() != prep.lockEpoch
            ) {
                return null
            }
            keymapWriteStateVersion.incrementAndGet()
            val matchesSubmittedPayload = doesReturnedKeymapOverridesMatchSubmitted(
                submittedJson = normalizedJson,
                returnedValueJson = entry.valueJson,
            )
            val evaluatedOverrides = evaluateKeymapOverridesEntry(
                entry,
                isLocalSave = matchesSubmittedPayload,
            )
            val entries = runCatching { repository.listCachedConfigs() }.getOrDefault(_uiState.value.cachedConfigs)
            val outbox = runCatching { repository.outboxPendingCount() }.getOrDefault(_uiState.value.outboxPending)
            val currentMode = _uiState.value.keymapMode
            val statusMessage = when {
                evaluatedOverrides.pendingRemote != null ->
                    "Remote keymap.overrides (rev ${entry.revision}) requires local approval."
                !matchesSubmittedPayload ->
                    "Remote keymap.overrides (rev ${entry.revision}) differed from submitted payload."
                else ->
                    "Saved keymap.overrides (rev ${entry.revision})."
            }
            _uiState.update {
                it.copy(
                    keymapOverridesEntry = entry,
                    keymapOverridesJson = evaluatedOverrides.activeOverridesJson,
                    pendingRemoteKeymapOverrides = evaluatedOverrides.pendingRemote,
                    isActiveKeymapOverridesLocallyApproved = evaluatedOverrides.isLocallyApproved,
                    keymapConfigIsCachedFallback = false,
                    isSavingKeymapConfig = false,
                    keymapConfigConflict = null,
                    keymapConfigError = null,
                    keymapConfigStatusMessage = statusMessage,
                    cachedConfigs = entries,
                    outboxPending = outbox,
                )
            }
            notifyKeymapBridges(
                currentMode,
                evaluatedOverrides.activeOverridesJson,
                locallyApproved = evaluatedOverrides.isLocallyApproved,
            )
            entry
        } catch (err: CancellationException) {
            if (keymapWriteGeneration.get() == prep.writeGen &&
                syncEndpointEpoch.get() == prep.endpointEpoch &&
                appLockEpoch.get() == prep.lockEpoch
            ) {
                _uiState.update { it.copy(isSavingKeymapConfig = false) }
            }
            throw err
        } catch (err: FfiException.Conflict) {
            handleKeymapWriteConflict(prep, unwrapFfiErrorMessage(err))
            null
        } catch (err: Throwable) {
            handleKeymapWriteError(prep, unwrapFfiErrorMessage(err))
            null
        }
    }

    private fun handleKeymapWriteConflict(
        prep: PreparedKeymapWrite,
        message: String,
    ) {
        if (keymapWriteGeneration.get() == prep.writeGen &&
            syncEndpointEpoch.get() == prep.endpointEpoch &&
            appLockEpoch.get() == prep.lockEpoch
        ) {
            _uiState.update { it.copy(isSavingKeymapConfig = false) }
        }
        if (!isClosed.get() &&
            !_uiState.value.isAppLocked &&
            keymapWriteGeneration.get() == prep.writeGen &&
            syncEndpointEpoch.get() == prep.endpointEpoch &&
            appLockEpoch.get() == prep.lockEpoch
        ) {
            keymapWriteStateVersion.incrementAndGet()
            _uiState.update {
                it.copy(
                    keymapConfigConflict = message,
                    keymapConfigError = message,
                )
            }
        }
    }

    private fun handleKeymapWriteError(
        prep: PreparedKeymapWrite,
        message: String,
    ) {
        if (keymapWriteGeneration.get() == prep.writeGen &&
            syncEndpointEpoch.get() == prep.endpointEpoch &&
            appLockEpoch.get() == prep.lockEpoch
        ) {
            _uiState.update { it.copy(isSavingKeymapConfig = false) }
        }
        if (!isClosed.get() &&
            !_uiState.value.isAppLocked &&
            keymapWriteGeneration.get() == prep.writeGen &&
            syncEndpointEpoch.get() == prep.endpointEpoch &&
            appLockEpoch.get() == prep.lockEpoch
        ) {
            keymapWriteStateVersion.incrementAndGet()
            _uiState.update {
                it.copy(keymapConfigError = message)
            }
        }
    }

    private fun resolveKeymapOverridesEntryForApproval(): FfiConfigEntry? {
        val cached = runCatching { repository.getCachedConfig(TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY) }.getOrNull()
        if (cached != null) {
            return cached
        }
        val raw = runCatching { repository.getConfig(TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY) }.getOrNull()
            ?.trim()
            ?.takeIf { it.isNotEmpty() && it != "null" }
            ?: return null
        return FfiConfigEntry(
            key = TypicaRepository.KEYMAP_OVERRIDES_CONFIG_KEY,
            valueJson = raw,
            revision = 0uL,
            updatedAt = 0L,
        )
    }

    private fun doesReturnedKeymapOverridesMatchSubmitted(
        submittedJson: String,
        returnedValueJson: String,
    ): Boolean {
        val submittedTrimmed = submittedJson.trim()
        val returnedTrimmed = returnedValueJson.trim()
        if (submittedTrimmed.isEmpty() ||
            submittedTrimmed == "null" ||
            returnedTrimmed.isEmpty() ||
            returnedTrimmed == "null"
        ) {
            return false
        }
        if (validateKeymapOverridesJson(submittedTrimmed) != null ||
            validateKeymapOverridesJson(returnedTrimmed) != null
        ) {
            return false
        }
        return TypicaRepository.canonicalKeymapPayloadDigest(returnedTrimmed) ==
            TypicaRepository.canonicalKeymapPayloadDigest(submittedTrimmed)
    }

    private fun evaluateKeymapOverridesEntry(
        entry: FfiConfigEntry?,
        isLocalSave: Boolean,
    ): EvaluatedKeymapOverrides {
        synchronized(keymapApprovalLock) {
            val state = repository.loadKeymapApprovalState()
            if (entry == null) {
                repository.saveKeymapApprovalState(
                    state.copy(
                        approvedOverridesJson = null,
                        activeOverridesLocallyApproved = false,
                        pendingLocalSavePayloadDigest = null,
                    )
                )
                return EvaluatedKeymapOverrides(
                    activeOverridesJson = null,
                    isLocallyApproved = false,
                    pendingRemote = null,
                )
            }

            val trimmed = entry.valueJson.trim()
            if (trimmed.isEmpty() || trimmed == "null") {
                repository.saveKeymapApprovalState(
                    state.copy(
                        approvedOverridesJson = null,
                        activeOverridesLocallyApproved = false,
                        pendingLocalSavePayloadDigest = null,
                    )
                )
                return EvaluatedKeymapOverrides(
                    activeOverridesJson = null,
                    isLocallyApproved = false,
                    pendingRemote = null,
                )
            }

            if (validateKeymapOverridesJson(trimmed) != null) {
                return EvaluatedKeymapOverrides(
                    activeOverridesJson = state.approvedOverridesJson,
                    isLocallyApproved = state.activeOverridesLocallyApproved,
                    pendingRemote = null,
                )
            }

            val digest = TypicaRepository.canonicalKeymapPayloadDigest(trimmed)
            val record = KeymapApprovalRecord(revision = entry.revision, payloadDigest = digest)

            if (isLocalSave) {
                val pendingDigest = if (_uiState.value.syncConfigured) null else digest
                repository.saveKeymapApprovalState(
                    state.copy(
                        approved = record,
                        rejected = null,
                        approvedOverridesJson = trimmed,
                        activeOverridesLocallyApproved = true,
                        pendingLocalSavePayloadDigest = pendingDigest,
                    )
                )
                return EvaluatedKeymapOverrides(
                    activeOverridesJson = trimmed,
                    isLocallyApproved = true,
                    pendingRemote = null,
                )
            }

            if (state.pendingLocalSavePayloadDigest == digest) {
                val pendingOutbox = runCatching { repository.outboxPendingCount() }.getOrDefault(1uL)
                val nextPendingDigest = if (pendingOutbox == 0uL) null else state.pendingLocalSavePayloadDigest
                repository.saveKeymapApprovalState(
                    state.copy(
                        approved = record,
                        rejected = null,
                        approvedOverridesJson = trimmed,
                        activeOverridesLocallyApproved = true,
                        pendingLocalSavePayloadDigest = nextPendingDigest,
                    )
                )
                return EvaluatedKeymapOverrides(
                    activeOverridesJson = trimmed,
                    isLocallyApproved = true,
                    pendingRemote = null,
                )
            }

            val sensitiveCommands = runCatching {
                repository.listSensitiveRemoteKeymapCommands(trimmed)
            }.getOrDefault(emptyList())
            val isRemoteValidUnapproved = runCatching {
                repository.validateRemoteKeymapOverridesJson(trimmed, locallyApproved = false)
            }.isSuccess

            if (isRemoteValidUnapproved && sensitiveCommands.isEmpty()) {
                repository.saveKeymapApprovalState(
                    state.copy(
                        approvedOverridesJson = trimmed,
                        activeOverridesLocallyApproved = false,
                        pendingLocalSavePayloadDigest = null,
                    )
                )
                return EvaluatedKeymapOverrides(
                    activeOverridesJson = trimmed,
                    isLocallyApproved = false,
                    pendingRemote = null,
                )
            }

            if (state.approved == record) {
                val isApprovedValid = runCatching {
                    repository.validateRemoteKeymapOverridesJson(trimmed, locallyApproved = true)
                }.isSuccess
                if (isApprovedValid) {
                    repository.saveKeymapApprovalState(
                        state.copy(
                            approvedOverridesJson = trimmed,
                            activeOverridesLocallyApproved = true,
                        )
                    )
                    return EvaluatedKeymapOverrides(
                        activeOverridesJson = trimmed,
                        isLocallyApproved = true,
                        pendingRemote = null,
                    )
                }
                return EvaluatedKeymapOverrides(
                    activeOverridesJson = state.approvedOverridesJson,
                    isLocallyApproved = state.activeOverridesLocallyApproved,
                    pendingRemote = null,
                )
            }

            if (state.rejected == record) {
                return EvaluatedKeymapOverrides(
                    activeOverridesJson = state.approvedOverridesJson,
                    isLocallyApproved = state.activeOverridesLocallyApproved,
                    pendingRemote = null,
                )
            }

            return EvaluatedKeymapOverrides(
                activeOverridesJson = state.approvedOverridesJson,
                isLocallyApproved = state.activeOverridesLocallyApproved,
                pendingRemote = PendingRemoteKeymapOverrides(
                    valueJson = trimmed,
                    revision = entry.revision,
                    updatedAt = entry.updatedAt,
                    payloadDigest = digest,
                    sensitiveCommands = sensitiveCommands,
                ),
            )
        }
    }

    companion object {
        private const val VAULT_ROTATION_IN_PROGRESS_MESSAGE = "Privacy Vault rotation is in progress."
        private const val MAX_PENDING_EDITOR_EDITS = 64
    }
}

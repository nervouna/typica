package io.damao.typica.state

import io.damao.typica.data.TypicaRepository
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import uniffi.typica_ffi.FfiCommandDescriptor
import uniffi.typica_ffi.FfiFolder
import uniffi.typica_ffi.FfiItem
import uniffi.typica_ffi.FfiItemDetail
import uniffi.typica_ffi.FfiItemKind
import uniffi.typica_ffi.FfiKeymapMode
import uniffi.typica_ffi.FfiResolvedTheme
import uniffi.typica_ffi.FfiSearchHit
import uniffi.typica_ffi.FfiTag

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
) {
    val isDirty: Boolean
        get() = itemId != null && !isLocked && (title != cleanTitle || content != cleanContent)
}

data class WorkspaceUiState(
    val folders: List<FfiFolder> = emptyList(),
    val tags: List<FfiTag> = emptyList(),
    val items: List<FfiItem> = emptyList(),
    val selectedFolderId: String? = null,
    val selectedTagName: String? = null,
    val pinnedOnly: Boolean = false,
    val selectedKindFilter: FfiItemKind? = null,
    val selectedItemId: String? = null,
    val selectedItemDetail: FfiItemDetail? = null,
    val editorDraft: EditorDraftState = EditorDraftState(),
    val listScrollIndex: Int = 0,
    val listScrollOffsetPx: Int = 0,
    val searchQuery: String = "",
    val searchHits: List<FfiSearchHit> = emptyList(),
    val activeTheme: FfiResolvedTheme? = null,
    val themePresets: List<FfiResolvedTheme> = emptyList(),
    val keymapMode: FfiKeymapMode = FfiKeymapMode.DEFAULT,
    val commands: List<FfiCommandDescriptor> = emptyList(),
    val isSidebarVisible: Boolean = true,
    val isInspectorVisible: Boolean = false,
    val isCommandPaletteVisible: Boolean = false,
    val commandPaletteQuery: String = "",
    val isSearchFocused: Boolean = false,
    val windowGeometry: WindowGeometry = WindowGeometry(),
    val layoutMode: AdaptiveLayoutMode = AdaptiveLayoutMode.COMPACT,
    val compactRoute: CompactRoute = CompactRoute.ITEM_LIST,
    val coldStartLatencyMs: Double? = null,
    val outboxPending: ULong = 0uL,
    val vaultConfigured: Boolean = false,
    val vaultUnlocked: Boolean = false,
    val pinConfigured: Boolean = false,
    val lastDispatchedCommandId: String? = null,
    val lastError: String? = null,
)

class TypicaWorkspaceState(
    private val repository: TypicaRepository,
) : AutoCloseable {

    private val _uiState = MutableStateFlow(WorkspaceUiState())
    val uiState: StateFlow<WorkspaceUiState> = _uiState.asStateFlow()
    private var detailSyncCounter: Long = 0L

    private fun nextDetailSyncToken(): Long {
        detailSyncCounter += 1L
        return detailSyncCounter
    }

    fun bootstrapColdStart(recentLimit: UInt = 50u) {
        val loaded = repository.loadColdStartSnapshot(recentLimit)
        val snap = loaded.snapshot
        val presets = repository.listThemePresets()
        val commands = repository.listCommands()
        val lastDetail = snap.lastOpenItem
        val initialDraft = draftFromDetail(lastDetail)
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
                selectedItemId = snap.lastOpenItemId,
                selectedItemDetail = lastDetail,
                editorDraft = initialDraft,
                activeTheme = snap.theme,
                themePresets = presets,
                keymapMode = snap.keymapMode,
                commands = commands,
                isSidebarVisible = nextSidebarVisible,
                coldStartLatencyMs = loaded.elapsedMs,
                outboxPending = snap.outboxPending,
                vaultConfigured = snap.vaultConfigured,
                vaultUnlocked = snap.vaultUnlocked,
                pinConfigured = snap.pinConfigured,
                compactRoute = nextCompactRoute,
                lastError = null,
            )
        }
    }

    fun updateWindowGeometry(geometry: WindowGeometry) {
        _uiState.update { current ->
            val nextMode = AdaptiveLayoutResolver.resolve(geometry)
            val nextCompactRoute = AdaptiveLayoutResolver.resolveCompactRoute(
                previousMode = current.layoutMode,
                nextMode = nextMode,
                currentRoute = current.compactRoute,
                selectedItemId = current.selectedItemId,
                selectedFolderId = current.selectedFolderId,
            )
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
        _uiState.update { it.copy(compactRoute = route) }
    }

    fun selectFolder(folderId: String?) {
        applyScopeFilter(
            folderId = folderId,
            tagName = null,
            pinnedOnly = false,
            kind = _uiState.value.selectedKindFilter,
            navigateToListOnCompact = true,
        )
    }

    fun selectTag(tagName: String?) {
        applyScopeFilter(
            folderId = null,
            tagName = tagName,
            pinnedOnly = false,
            kind = _uiState.value.selectedKindFilter,
            navigateToListOnCompact = true,
        )
    }

    fun selectPinnedOnly() {
        applyScopeFilter(
            folderId = null,
            tagName = null,
            pinnedOnly = true,
            kind = _uiState.value.selectedKindFilter,
            navigateToListOnCompact = true,
        )
    }

    fun selectKindFilter(kind: FfiItemKind?) {
        val current = _uiState.value
        applyScopeFilter(
            folderId = current.selectedFolderId,
            tagName = current.selectedTagName,
            pinnedOnly = current.pinnedOnly,
            kind = kind,
            navigateToListOnCompact = false,
        )
    }

    fun selectItem(itemId: String?) {
        if (itemId == _uiState.value.selectedItemId) {
            if (itemId != null) {
                _uiState.update { current ->
                    when (current.layoutMode) {
                        AdaptiveLayoutMode.COMPACT -> current.copy(compactRoute = CompactRoute.EDITOR)
                        AdaptiveLayoutMode.MEDIUM -> current.copy(isSidebarVisible = false)
                        AdaptiveLayoutMode.EXPANDED -> current
                    }
                }
            }
            return
        }
        if (!saveCurrentDraft()) {
            return
        }
        try {
            repository.setLastOpenItemId(itemId)
            val detail = itemId?.let { repository.getItem(it) }
            val nextDraft = draftFromDetail(detail)
            _uiState.update { current ->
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
                current.copy(
                    selectedItemId = detail?.item?.id,
                    selectedItemDetail = detail,
                    editorDraft = nextDraft,
                    compactRoute = nextRoute,
                    isSidebarVisible = nextSidebarVisible,
                    lastError = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update { it.copy(lastError = err.message ?: "Failed to open item") }
        }
    }

    fun createFolder(name: String, parentId: String? = null, isVault: Boolean = false): FfiFolder? {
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
            _uiState.update { it.copy(lastError = err.message ?: "Failed to create folder") }
            null
        }
    }

    fun createNote(
        title: String = "Untitled Note",
        content: String = "",
        kind: FfiItemKind = FfiItemKind.MARKDOWN,
        folderId: String? = _uiState.value.selectedFolderId,
        tagNames: List<String> = emptyList(),
        pinned: Boolean = false,
    ): FfiItemDetail? {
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
            )
            repository.setLastOpenItemId(created.item.id)
            val current = _uiState.value
            val (refreshedItems, refreshedHits) = queryFilteredItemsAndSearch(
                folderId = current.selectedFolderId,
                tagName = current.selectedTagName,
                pinnedOnly = current.pinnedOnly,
                kind = current.selectedKindFilter,
                searchQuery = current.searchQuery,
            )
            val refreshedTags = repository.listTags()
            val outbox = repository.outboxPendingCount()
            val nextDraft = draftFromDetail(created)
            _uiState.update { state ->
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
                state.copy(
                    items = refreshedItems,
                    searchHits = refreshedHits,
                    tags = refreshedTags,
                    selectedItemId = created.item.id,
                    selectedItemDetail = created,
                    editorDraft = nextDraft,
                    outboxPending = outbox,
                    compactRoute = nextRoute,
                    isSidebarVisible = nextSidebarVisible,
                    lastError = null,
                )
            }
            created
        } catch (err: Throwable) {
            _uiState.update { it.copy(lastError = err.message ?: "Failed to create note") }
            null
        }
    }

    fun updateEditorTitle(title: String) {
        _uiState.update { current ->
            if (current.editorDraft.isLocked || current.editorDraft.itemId == null) {
                return@update current
            }
            current.copy(editorDraft = current.editorDraft.copy(title = title))
        }
    }

    fun updateEditorContent(
        content: String,
        selectionStart: Int,
        selectionEnd: Int,
        compositionStart: Int? = null,
        compositionEnd: Int? = null,
    ) {
        _uiState.update { current ->
            if (current.editorDraft.isLocked || current.editorDraft.itemId == null) {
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
            current.copy(
                editorDraft = current.editorDraft.copy(
                    content = content,
                    selectionStart = selectionStart.coerceIn(0, maxLen),
                    selectionEnd = selectionEnd.coerceIn(0, maxLen),
                    compositionStart = nextCompStart,
                    compositionEnd = nextCompEnd,
                )
            )
        }
    }

    fun updateEditorSelection(start: Int, end: Int) {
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

    fun updateEditorScroll(offsetPx: Int) {
        _uiState.update { current ->
            current.copy(
                editorDraft = current.editorDraft.copy(
                    scrollOffsetPx = offsetPx.coerceAtLeast(0),
                )
            )
        }
    }

    fun updateEditorFocus(focused: Boolean) {
        _uiState.update { current ->
            current.copy(
                editorDraft = current.editorDraft.copy(isFocused = focused)
            )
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
        val current = _uiState.value
        val draft = current.editorDraft
        val itemId = draft.itemId ?: return true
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
            val (refreshedItems, refreshedHits) = queryFilteredItemsAndSearch(
                folderId = current.selectedFolderId,
                tagName = current.selectedTagName,
                pinnedOnly = current.pinnedOnly,
                kind = current.selectedKindFilter,
                searchQuery = current.searchQuery,
            )
            val outbox = repository.outboxPendingCount()
            _uiState.update { state ->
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
                    items = refreshedItems,
                    searchHits = refreshedHits,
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
                    ),
                    outboxPending = outbox,
                    lastError = null,
                )
            }
            true
        } catch (err: Throwable) {
            _uiState.update { it.copy(lastError = err.message ?: "Failed to save note") }
            false
        }
    }

    fun togglePinSelectedItem() {
        val detail = _uiState.value.selectedItemDetail ?: return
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
            val (refreshedItems, refreshedHits) = queryFilteredItemsAndSearch(
                folderId = current.selectedFolderId,
                tagName = current.selectedTagName,
                pinnedOnly = current.pinnedOnly,
                kind = current.selectedKindFilter,
                searchQuery = current.searchQuery,
            )
            val outbox = repository.outboxPendingCount()
            _uiState.update {
                it.copy(
                    items = refreshedItems,
                    searchHits = refreshedHits,
                    selectedItemDetail = updated,
                    editorDraft = it.editorDraft.copy(baseRevision = updated.item.revision),
                    outboxPending = outbox,
                    lastError = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update { it.copy(lastError = err.message ?: "Failed to update pin") }
        }
    }

    fun deleteSelectedItem() {
        val itemId = _uiState.value.selectedItemId ?: return
        try {
            repository.deleteItem(itemId)
            repository.setLastOpenItemId(null)
            val current = _uiState.value
            val (refreshedItems, refreshedHits) = queryFilteredItemsAndSearch(
                folderId = current.selectedFolderId,
                tagName = current.selectedTagName,
                pinnedOnly = current.pinnedOnly,
                kind = current.selectedKindFilter,
                searchQuery = current.searchQuery,
            )
            val outbox = repository.outboxPendingCount()
            _uiState.update { state ->
                val nextRoute = if (state.layoutMode == AdaptiveLayoutMode.COMPACT) {
                    CompactRoute.ITEM_LIST
                } else {
                    state.compactRoute
                }
                state.copy(
                    items = refreshedItems,
                    searchHits = refreshedHits,
                    selectedItemId = null,
                    selectedItemDetail = null,
                    editorDraft = EditorDraftState(detailSyncToken = nextDetailSyncToken()),
                    outboxPending = outbox,
                    compactRoute = nextRoute,
                    lastError = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update { it.copy(lastError = err.message ?: "Failed to delete item") }
        }
    }

    fun updateSearchQuery(query: String) {
        val trimmed = query.trim()
        if (trimmed.isEmpty()) {
            _uiState.update { it.copy(searchQuery = query, searchHits = emptyList(), lastError = null) }
            return
        }
        try {
            val current = _uiState.value
            val hits = repository.search(
                query = trimmed,
                kind = current.selectedKindFilter,
                folderId = current.selectedFolderId,
                tagName = current.selectedTagName,
                pinnedOnly = current.pinnedOnly,
            )
            _uiState.update { it.copy(searchQuery = query, searchHits = hits, lastError = null) }
        } catch (err: Throwable) {
            _uiState.update { it.copy(searchQuery = query, lastError = err.message ?: "Search failed") }
        }
    }

    fun toggleSidebar() {
        _uiState.update { it.copy(isSidebarVisible = !it.isSidebarVisible) }
    }

    fun toggleInspector() {
        _uiState.update { it.copy(isInspectorVisible = !it.isInspectorVisible) }
    }

    fun openCommandPalette() {
        _uiState.update { it.copy(isCommandPaletteVisible = true, commandPaletteQuery = "") }
    }

    fun closeCommandPalette() {
        _uiState.update { it.copy(isCommandPaletteVisible = false) }
    }

    fun updateCommandPaletteQuery(query: String) {
        _uiState.update { it.copy(commandPaletteQuery = query) }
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
        _uiState.update { it.copy(lastDispatchedCommandId = commandId) }
        when (commandId) {
            "nav.command_palette", "emacs.execute_extended_command" -> {
                openCommandPalette()
                return
            }
            "nav.toggle_sidebar" -> toggleSidebar()
            "nav.toggle_inspector" -> toggleInspector()
            "nav.quick_open", "nav.search", "editor.find" -> {
                _uiState.update { it.copy(isSearchFocused = true) }
            }
            "item.new" -> createNote()
            "item.save", "emacs.save_buffer" -> saveCurrentDraft()
            "item.pin_toggle" -> togglePinSelectedItem()
            "item.delete" -> deleteSelectedItem()
        }
        closeCommandPalette()
    }

    fun selectTheme(themeId: String) {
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

    fun setKeymapMode(mode: FfiKeymapMode) {
        try {
            val applied = repository.setKeymapMode(mode)
            val outbox = repository.outboxPendingCount()
            _uiState.update {
                it.copy(
                    keymapMode = applied,
                    outboxPending = outbox,
                    lastError = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update { it.copy(lastError = err.message ?: "Failed to update keymap mode") }
        }
    }

    fun updateSelectedItemTags(tagNames: List<String>) {
        val detail = _uiState.value.selectedItemDetail ?: return
        if (!saveCurrentDraft()) {
            return
        }
        val latest = repository.getItem(detail.item.id) ?: detail
        try {
            val updated = repository.patchItem(
                id = latest.item.id,
                baseRevision = latest.item.revision,
                tagNames = tagNames,
            )
            val refreshedTags = repository.listTags()
            val outbox = repository.outboxPendingCount()
            _uiState.update {
                it.copy(
                    tags = refreshedTags,
                    selectedItemDetail = updated,
                    editorDraft = it.editorDraft.copy(baseRevision = updated.item.revision),
                    outboxPending = outbox,
                    lastError = null,
                )
            }
        } catch (err: Throwable) {
            _uiState.update { it.copy(lastError = err.message ?: "Failed to update tags") }
        }
    }

    fun getCachedBlob(sha256: String): ByteArray? {
        return runCatching { repository.getCachedBlob(sha256) }.getOrNull()
    }

    private fun applyScopeFilter(
        folderId: String?,
        tagName: String?,
        pinnedOnly: Boolean,
        kind: FfiItemKind?,
        navigateToListOnCompact: Boolean,
    ) {
        _uiState.update { current ->
            try {
                val (filtered, hits) = queryFilteredItemsAndSearch(
                    folderId = folderId,
                    tagName = tagName,
                    pinnedOnly = pinnedOnly,
                    kind = kind,
                    searchQuery = current.searchQuery,
                )
                val nextRoute = if (navigateToListOnCompact && current.layoutMode == AdaptiveLayoutMode.COMPACT) {
                    CompactRoute.ITEM_LIST
                } else {
                    current.compactRoute
                }
                current.copy(
                    selectedFolderId = folderId,
                    selectedTagName = tagName,
                    pinnedOnly = pinnedOnly,
                    selectedKindFilter = kind,
                    items = filtered,
                    searchHits = hits,
                    listScrollIndex = 0,
                    listScrollOffsetPx = 0,
                    compactRoute = nextRoute,
                    lastError = null,
                )
            } catch (err: Throwable) {
                current.copy(lastError = err.message ?: "Failed to filter items")
            }
        }
    }

    private fun queryFilteredItemsAndSearch(
        folderId: String?,
        tagName: String?,
        pinnedOnly: Boolean,
        kind: FfiItemKind?,
        searchQuery: String,
    ): Pair<List<FfiItem>, List<FfiSearchHit>> {
        val items = queryFilteredItems(
            folderId = folderId,
            tagName = tagName,
            pinnedOnly = pinnedOnly,
            kind = kind,
        )
        val trimmed = searchQuery.trim()
        val hits = if (trimmed.isEmpty()) {
            emptyList()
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
        kind: FfiItemKind?,
    ): List<FfiItem> {
        val base = if (tagName != null) {
            repository.listItemsByTag(tagName, kind = kind)
        } else {
            repository.listItems(
                folderId = folderId,
                kind = kind,
                pinnedOnly = pinnedOnly,
            )
        }
        return base
    }

    private fun draftFromDetail(detail: FfiItemDetail?): EditorDraftState {
        val syncToken = nextDetailSyncToken()
        if (detail == null) {
            return EditorDraftState(detailSyncToken = syncToken)
        }
        if (detail.item.decryptionLocked) {
            return EditorDraftState(
                itemId = detail.item.id,
                baseRevision = detail.item.revision,
                detailSyncToken = syncToken,
                isLocked = true,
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

    override fun close() {
        repository.close()
    }
}

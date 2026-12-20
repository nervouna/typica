package io.damao.typica.ui.viewers

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import io.damao.typica.data.BlobThumbnailLoadResult
import io.damao.typica.state.EditorPresentationMode
import io.damao.typica.state.WorkspaceUiState
import io.damao.typica.ui.editor.TypicaMarkdownImeEditor
import uniffi.typica_ffi.FfiItemKind
import uniffi.typica_ffi.FfiKeymapMode

@Composable
fun TypicaViewerRouter(
    state: WorkspaceUiState,
    cachedBlobLoader: (String) -> ByteArray?,
    onKeymapModeChange: (FfiKeymapMode) -> Unit,
    onContentChange: (String, Int, Int, Int?, Int?) -> Unit,
    onSelectionChange: (Int, Int) -> Unit,
    onScrollChanged: (Int) -> Unit,
    onFocusChanged: (Boolean) -> Unit,
    onExecuteCommand: (String) -> Unit,
    onUpdateTags: (List<String>) -> Unit,
    onOpenLinkedItem: (String) -> Unit,
    modifier: Modifier = Modifier,
    thumbnailLoader: suspend (String) -> BlobThumbnailLoadResult? = { null },
    remoteBlobFetcher: (suspend (String, Boolean) -> ByteArray)? = null,
    onPresentationModeChange: (EditorPresentationMode) -> Unit = {},
    editorFocusRequestToken: Long = 0L,
) {
    val detail = state.selectedItemDetail ?: return
    val item = detail.item
    val draft = state.editorDraft
    val isReadOnly = item.deletedAt != null || draft.isReadOnly
    val replaceContent: (String) -> Unit = { updated ->
        if (!isReadOnly) {
            onContentChange(updated, updated.length, updated.length, null, null)
        }
    }
    val replaceContentWithSelection: (String, Int, Int) -> Unit = { updated, selStart, selEnd ->
        if (!isReadOnly) {
            onContentChange(updated, selStart, selEnd, null, null)
        }
    }
    val guardedUpdateTags: (List<String>) -> Unit = { tags ->
        if (!isReadOnly) {
            onUpdateTags(tags)
        }
    }

    when (item.kind) {
        FfiItemKind.MARKDOWN, FfiItemKind.PLAINTEXT -> {
            TypicaMarkdownImeEditor(
                draft = if (isReadOnly && !draft.isReadOnly) draft.copy(isReadOnly = true) else draft,
                isMarkdown = item.kind == FfiItemKind.MARKDOWN,
                keymapMode = state.keymapMode,
                theme = state.activeTheme,
                onKeymapModeChange = onKeymapModeChange,
                onContentChange = onContentChange,
                onSelectionChange = onSelectionChange,
                onScrollChanged = onScrollChanged,
                onFocusChanged = onFocusChanged,
                onExecuteCommand = onExecuteCommand,
                modifier = modifier,
                keymapOverridesJson = state.keymapOverridesJson,
                keymapOverridesLocallyApproved = state.isActiveKeymapOverridesLocallyApproved,
                presentationMode = state.editorPresentationMode,
                onPresentationModeChange = onPresentationModeChange,
                findMatches = state.editorFindMatchRanges,
                activeFindMatchIndex = state.editorFindActiveMatchIndex,
                findRevealToken = state.editorFindRevealToken,
                editorFocusRequestToken = editorFocusRequestToken,
                keyboardQuitToken = state.emacsKeyboardQuitToken,
            )
        }
        FfiItemKind.JSON -> {
            JsonViewerPane(
                itemId = item.id,
                sourceText = draft.content,
                onSourceChange = replaceContent,
                readOnly = isReadOnly,
                modifier = modifier,
                presentationMode = state.editorPresentationMode,
                presentationSyncToken = state.editorPresentationToken,
                findMatches = state.editorFindMatchRanges,
                activeFindMatchIndex = state.editorFindActiveMatchIndex,
                findRevealToken = state.editorFindRevealToken,
                draftSelectionStart = draft.selectionStart,
                draftSelectionEnd = draft.selectionEnd,
                onSelectionChange = onSelectionChange,
                onSourceChangeWithSelection = replaceContentWithSelection,
            )
        }
        FfiItemKind.JSONL -> {
            JsonlViewerPane(
                itemId = item.id,
                sourceText = draft.content,
                onSourceChange = replaceContent,
                readOnly = isReadOnly,
                modifier = modifier,
                presentationMode = state.editorPresentationMode,
                presentationSyncToken = state.editorPresentationToken,
                findMatches = state.editorFindMatchRanges,
                activeFindMatchIndex = state.editorFindActiveMatchIndex,
                findRevealToken = state.editorFindRevealToken,
                draftSelectionStart = draft.selectionStart,
                draftSelectionEnd = draft.selectionEnd,
                onSelectionChange = onSelectionChange,
                onSourceChangeWithSelection = replaceContentWithSelection,
            )
        }
        FfiItemKind.XML -> {
            XmlViewerPane(
                itemId = item.id,
                mimeType = item.mimeType,
                sourceText = draft.content,
                onSourceChange = replaceContent,
                readOnly = isReadOnly,
                modifier = modifier,
                presentationMode = state.editorPresentationMode,
                presentationSyncToken = state.editorPresentationToken,
                findMatches = state.editorFindMatchRanges,
                activeFindMatchIndex = state.editorFindActiveMatchIndex,
                findRevealToken = state.editorFindRevealToken,
                draftSelectionStart = draft.selectionStart,
                draftSelectionEnd = draft.selectionEnd,
                onSelectionChange = onSelectionChange,
                onSourceChangeWithSelection = replaceContentWithSelection,
            )
        }
        FfiItemKind.HTML -> {
            HtmlViewerPane(
                itemId = item.id,
                sourceText = draft.content,
                onSourceChange = replaceContent,
                readOnly = isReadOnly,
                modifier = modifier,
                presentationMode = state.editorPresentationMode,
                presentationSyncToken = state.editorPresentationToken,
                findMatches = state.editorFindMatchRanges,
                activeFindMatchIndex = state.editorFindActiveMatchIndex,
                findRevealToken = state.editorFindRevealToken,
                draftSelectionStart = draft.selectionStart,
                draftSelectionEnd = draft.selectionEnd,
                onSelectionChange = onSelectionChange,
                onSourceChangeWithSelection = replaceContentWithSelection,
            )
        }
        FfiItemKind.LINK -> {
            LinkViewerPane(
                itemId = item.id,
                sourceText = draft.content,
                itemTags = detail.tags.map { it.name },
                onSourceChange = replaceContent,
                onUpdateTags = guardedUpdateTags,
                onOpenLinkedItem = onOpenLinkedItem,
                readOnly = isReadOnly,
                modifier = modifier,
                presentationMode = state.editorPresentationMode,
                presentationSyncToken = state.editorPresentationToken,
                findMatches = state.editorFindMatchRanges,
                activeFindMatchIndex = state.editorFindActiveMatchIndex,
                findRevealToken = state.editorFindRevealToken,
                draftSelectionStart = draft.selectionStart,
                draftSelectionEnd = draft.selectionEnd,
                onSelectionChange = onSelectionChange,
                onSourceChangeWithSelection = replaceContentWithSelection,
            )
        }
        FfiItemKind.IMAGE -> {
            val bytes = item.blobSha256?.let(cachedBlobLoader)
            ImageViewerPane(
                item = item,
                sourceText = draft.content,
                cachedBlobBytes = bytes,
                onSourceChange = replaceContent,
                readOnly = isReadOnly,
                modifier = modifier,
                thumbnailLoader = thumbnailLoader,
                remoteBlobFetcher = remoteBlobFetcher,
            )
        }
        FfiItemKind.AUDIO, FfiItemKind.VIDEO -> {
            val bytes = item.blobSha256?.let(cachedBlobLoader)
            MediaViewerPane(
                item = item,
                sourceText = draft.content,
                cachedBlobBytes = bytes,
                onSourceChange = replaceContent,
                readOnly = isReadOnly,
                modifier = modifier,
                thumbnailLoader = thumbnailLoader,
                remoteBlobFetcher = remoteBlobFetcher,
            )
        }
        FfiItemKind.FILE -> {
            val bytes = item.blobSha256?.let(cachedBlobLoader)
            FileViewerPane(
                item = item,
                sourceText = draft.content,
                cachedBlobBytes = bytes,
                onSourceChange = replaceContent,
                readOnly = isReadOnly,
                modifier = modifier,
                remoteBlobFetcher = remoteBlobFetcher,
            )
        }
    }
}

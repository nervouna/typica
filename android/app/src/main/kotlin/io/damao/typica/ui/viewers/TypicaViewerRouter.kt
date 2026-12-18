package io.damao.typica.ui.viewers

import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import io.damao.typica.data.BlobThumbnailLoadResult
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
) {
    val detail = state.selectedItemDetail ?: return
    val item = detail.item
    val draft = state.editorDraft
    val replaceContent: (String) -> Unit = { updated ->
        onContentChange(updated, updated.length, updated.length, null, null)
    }

    when (item.kind) {
        FfiItemKind.MARKDOWN, FfiItemKind.PLAINTEXT -> {
            TypicaMarkdownImeEditor(
                draft = draft,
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
            )
        }
        FfiItemKind.JSON -> {
            JsonViewerPane(
                itemId = item.id,
                sourceText = draft.content,
                onSourceChange = replaceContent,
                modifier = modifier,
            )
        }
        FfiItemKind.JSONL -> {
            JsonlViewerPane(
                itemId = item.id,
                sourceText = draft.content,
                onSourceChange = replaceContent,
                modifier = modifier,
            )
        }
        FfiItemKind.XML -> {
            XmlViewerPane(
                itemId = item.id,
                mimeType = item.mimeType,
                sourceText = draft.content,
                onSourceChange = replaceContent,
                modifier = modifier,
            )
        }
        FfiItemKind.HTML -> {
            HtmlViewerPane(
                itemId = item.id,
                sourceText = draft.content,
                onSourceChange = replaceContent,
                modifier = modifier,
            )
        }
        FfiItemKind.LINK -> {
            LinkViewerPane(
                itemId = item.id,
                sourceText = draft.content,
                itemTags = detail.tags.map { it.name },
                onSourceChange = replaceContent,
                onUpdateTags = onUpdateTags,
                onOpenLinkedItem = onOpenLinkedItem,
                modifier = modifier,
            )
        }
        FfiItemKind.IMAGE -> {
            val bytes = item.blobSha256?.let(cachedBlobLoader)
            ImageViewerPane(
                item = item,
                sourceText = draft.content,
                cachedBlobBytes = bytes,
                onSourceChange = replaceContent,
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
                modifier = modifier,
                remoteBlobFetcher = remoteBlobFetcher,
            )
        }
    }
}

package io.damao.typica.ui.viewers

import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AssistChip
import androidx.compose.material3.Button
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.damao.typica.state.EditorFindMatch
import io.damao.typica.state.EditorPresentationMode
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.viewers.HtmlSandboxPolicy
import io.damao.typica.viewers.LinkViewerMode
import io.damao.typica.viewers.LinkViewerModel
import io.damao.typica.viewers.StructuredViewerFindSupport

@Composable
fun LinkViewerPane(
    itemId: String,
    sourceText: String,
    itemTags: List<String>,
    onSourceChange: (String) -> Unit,
    onUpdateTags: (List<String>) -> Unit,
    onOpenLinkedItem: (String) -> Unit,
    readOnly: Boolean = false,
    modifier: Modifier = Modifier,
    presentationMode: EditorPresentationMode = EditorPresentationMode.LIVE_PREVIEW,
    presentationSyncToken: Long = 0L,
    findMatches: List<EditorFindMatch> = emptyList(),
    activeFindMatchIndex: Int? = null,
    findRevealToken: Long = 0L,
    draftSelectionStart: Int = 0,
    draftSelectionEnd: Int = 0,
    onSelectionChange: (Int, Int) -> Unit = { _, _ -> },
    onSourceChangeWithSelection: ((String, Int, Int) -> Unit)? = null,
) {
    val colors = LocalTypicaColors.current
    val context = LocalContext.current
    val model = remember(itemId) { LinkViewerModel() }
    var mode by remember(itemId) { mutableStateOf(LinkViewerMode.CARD) }
    var lastAppliedPresentationToken by remember(itemId) { mutableStateOf(presentationSyncToken) }
    var lastAppliedFindRevealToken by remember(itemId) { mutableLongStateOf(0L) }
    var urlText by remember(itemId) { mutableStateOf("") }
    var siteName by remember(itemId) { mutableStateOf("") }
    var description by remember(itemId) { mutableStateOf("") }
    var notes by remember(itemId) { mutableStateOf("") }
    var newTagInput by remember(itemId) { mutableStateOf("") }
    var version by remember(itemId) { mutableIntStateOf(0) }

    LaunchedEffect(itemId, presentationSyncToken) {
        if (presentationSyncToken != lastAppliedPresentationToken) {
            lastAppliedPresentationToken = presentationSyncToken
            val next = when (presentationMode) {
                EditorPresentationMode.LIVE_PREVIEW -> LinkViewerMode.CARD
                EditorPresentationMode.SOURCE -> LinkViewerMode.RAW
                EditorPresentationMode.SPLIT -> LinkViewerMode.READER_SNAPSHOT
            }
            mode = next
            model.mode = next
        }
    }

    LaunchedEffect(itemId, findRevealToken) {
        if (findRevealToken != lastAppliedFindRevealToken) {
            lastAppliedFindRevealToken = findRevealToken
            val hasActiveMatch = StructuredViewerFindSupport.shouldAutoSwitchToSource(
                matches = findMatches,
                activeMatchIndex = activeFindMatchIndex,
            )
            val next = StructuredViewerFindSupport.resolveLinkModeForFind(mode, hasActiveMatch)
            if (next != mode) {
                mode = next
                model.mode = next
            }
        }
    }

    LaunchedEffect(itemId, sourceText, itemTags) {
        model.load(sourceText, itemTags)
        urlText = model.urlString
        siteName = model.siteName
        description = model.descriptionText
        notes = model.notesText
        version += 1
    }

    fun syncModelToSource() {
        model.urlString = urlText
        model.siteName = siteName
        model.descriptionText = description
        model.notesText = notes
        onSourceChange(model.serializedContentInline())
        version += 1
    }

    Column(
        modifier = modifier.fillMaxSize(),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            LinkViewerMode.entries.forEach { m ->
                FilterChip(
                    selected = mode == m,
                    onClick = {
                        mode = m
                        model.mode = m
                    },
                    label = { Text(m.title) },
                )
            }
            model.openableUrl?.let { openUrl ->
                OutlinedButton(onClick = {
                    val intent = Intent(Intent.ACTION_VIEW, Uri.parse(openUrl))
                    context.startActivity(intent)
                }) {
                    Text("Open URL")
                }
            }
        }

        when (mode) {
            LinkViewerMode.CARD -> {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f)
                        .verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Surface(
                        color = colors.bgSecondary,
                        shape = RoundedCornerShape(10.dp),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Column(
                            modifier = Modifier.padding(12.dp),
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            Text(
                                text = siteName.ifBlank { "Web Link" },
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.SemiBold,
                                color = colors.fgPrimary,
                            )
                            OutlinedTextField(
                                value = urlText,
                                onValueChange = {
                                    if (!readOnly) {
                                        urlText = it
                                        syncModelToSource()
                                    }
                                },
                                readOnly = readOnly,
                                label = { Text("URL") },
                                singleLine = true,
                                modifier = Modifier.fillMaxWidth(),
                            )
                            OutlinedTextField(
                                value = description,
                                onValueChange = {
                                    if (!readOnly) {
                                        description = it
                                        syncModelToSource()
                                    }
                                },
                                readOnly = readOnly,
                                label = { Text("Summary") },
                                modifier = Modifier.fillMaxWidth(),
                            )
                        }
                    }

                    if (!readOnly) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            OutlinedTextField(
                                value = newTagInput,
                                onValueChange = { newTagInput = it },
                                label = { Text("Add tag") },
                                singleLine = true,
                                modifier = Modifier.weight(1f),
                            )
                            Button(
                                enabled = newTagInput.trim().isNotEmpty(),
                                onClick = {
                                    val trimmed = newTagInput.trim()
                                    if (trimmed.isNotEmpty()) {
                                        model.addTag(trimmed)
                                        newTagInput = ""
                                        onUpdateTags(model.tags)
                                        version += 1
                                    }
                                },
                            ) {
                                Text("Add")
                            }
                        }
                    }

                    if (model.tags.isNotEmpty()) {
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            model.tags.forEach { tag ->
                                AssistChip(
                                    enabled = !readOnly,
                                    onClick = {
                                        if (!readOnly) {
                                            model.removeTag(tag)
                                            onUpdateTags(model.tags)
                                            version += 1
                                        }
                                    },
                                    label = { Text(if (readOnly) "#$tag" else "#$tag ×") },
                                )
                            }
                        }
                    }

                    OutlinedTextField(
                        value = notes,
                        onValueChange = {
                            if (!readOnly) {
                                notes = it
                                syncModelToSource()
                            }
                        },
                        readOnly = readOnly,
                        label = { Text("Notes") },
                        modifier = Modifier.fillMaxWidth(),
                    )

                    if (model.extractedLinks.isNotEmpty()) {
                        Text(
                            text = "Linked Items",
                            style = MaterialTheme.typography.labelSmall,
                            color = colors.fgMuted,
                        )
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            model.extractedLinks.forEach { link ->
                                Text(
                                    text = "[[${link.targetId}]]",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = colors.accent,
                                    modifier = Modifier
                                        .background(colors.bgSelection, RoundedCornerShape(6.dp))
                                        .clickable { onOpenLinkedItem(link.targetId) }
                                        .padding(horizontal = 8.dp, vertical = 4.dp),
                                )
                            }
                        }
                    }
                }
            }
            LinkViewerMode.READER_SNAPSHOT -> {
                val snapHtml = model.snapshotHtml
                val snapMd = model.snapshotMarkdown
                when {
                    !snapHtml.isNullOrBlank() -> {
                        SandboxedHtmlWebView(
                            htmlDocument = snapHtml,
                            policy = HtmlSandboxPolicy(javaScriptEnabled = false, allowExternalNavigation = false),
                            modifier = Modifier
                                .fillMaxWidth()
                                .weight(1f),
                        )
                    }
                    !snapMd.isNullOrBlank() -> {
                        Text(
                            text = snapMd,
                            style = MaterialTheme.typography.bodyMedium,
                            color = colors.fgPrimary,
                            modifier = Modifier
                                .fillMaxWidth()
                                .weight(1f)
                                .background(colors.bgSecondary, RoundedCornerShape(10.dp))
                                .verticalScroll(rememberScrollState())
                                .padding(12.dp),
                        )
                    }
                    else -> {
                        Text(
                            text = "No offline reader snapshot saved yet.",
                            style = MaterialTheme.typography.bodyMedium,
                            color = colors.fgMuted,
                            modifier = Modifier.padding(16.dp),
                        )
                    }
                }
            }
            LinkViewerMode.RAW -> {
                StructuredSourceFindEditor(
                    itemId = itemId,
                    sourceText = sourceText,
                    onSourceChange = onSourceChange,
                    readOnly = readOnly,
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f),
                    findMatches = findMatches,
                    activeFindMatchIndex = activeFindMatchIndex,
                    findRevealToken = findRevealToken,
                    draftSelectionStart = draftSelectionStart,
                    draftSelectionEnd = draftSelectionEnd,
                    onSelectionChange = onSelectionChange,
                    onSourceChangeWithSelection = onSourceChangeWithSelection,
                )
            }
        }
    }
}

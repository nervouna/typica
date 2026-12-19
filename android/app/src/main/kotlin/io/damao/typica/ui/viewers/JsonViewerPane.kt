package io.damao.typica.ui.viewers

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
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
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import io.damao.typica.state.EditorFindMatch
import io.damao.typica.state.EditorPresentationMode
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.viewers.JsonTreeNode
import io.damao.typica.viewers.JsonValueKind
import io.damao.typica.viewers.JsonViewerModel
import io.damao.typica.viewers.StructuredViewerFindSupport
import io.damao.typica.viewers.StructuredViewerMode

private data class FlatJsonRow(
    val node: JsonTreeNode,
    val depth: Int,
)

@Composable
fun JsonViewerPane(
    itemId: String,
    sourceText: String,
    onSourceChange: (String) -> Unit,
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
    val model = remember(itemId) { JsonViewerModel() }
    var mode by remember(itemId) { mutableStateOf(StructuredViewerMode.TREE) }
    var lastAppliedPresentationToken by remember(itemId) { mutableStateOf(presentationSyncToken) }
    var lastAppliedFindRevealToken by remember(itemId) { mutableLongStateOf(0L) }
    var query by remember(itemId) { mutableStateOf(model.jsonPathQuery) }
    var version by remember(itemId) { mutableIntStateOf(0) }

    LaunchedEffect(itemId, presentationSyncToken) {
        if (presentationSyncToken != lastAppliedPresentationToken) {
            lastAppliedPresentationToken = presentationSyncToken
            val next = when (presentationMode) {
                EditorPresentationMode.LIVE_PREVIEW -> StructuredViewerMode.TREE
                EditorPresentationMode.SOURCE -> StructuredViewerMode.SOURCE
                EditorPresentationMode.SPLIT -> StructuredViewerMode.SPLIT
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
            val next = StructuredViewerFindSupport.resolveJsonModeForFind(mode, hasActiveMatch)
            if (next != mode) {
                mode = next
                model.mode = next
            }
        }
    }

    LaunchedEffect(itemId, sourceText) {
        model.load(sourceText)
        version += 1
    }

    val flatRows = remember(version, model.expandedNodeIds) {
        val out = mutableListOf<FlatJsonRow>()
        fun walk(nodes: List<JsonTreeNode>, depth: Int) {
            for (node in nodes) {
                out.add(FlatJsonRow(node, depth))
                if (node.children.isNotEmpty() && node.id in model.expandedNodeIds) {
                    walk(node.children, depth + 1)
                }
            }
        }
        walk(model.treeNodes, 0)
        out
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
            StructuredViewerMode.entries.forEach { m ->
                FilterChip(
                    selected = mode == m,
                    onClick = {
                        mode = m
                        model.mode = m
                    },
                    label = { Text(m.title) },
                )
            }
            OutlinedButton(
                enabled = !readOnly,
                onClick = {
                    model.formatSource(sourceText, pretty = true)?.let { onSourceChange(it) }
                    version += 1
                },
            ) {
                Text("Pretty")
            }
            OutlinedButton(
                enabled = !readOnly,
                onClick = {
                    model.formatSource(sourceText, pretty = false)?.let { onSourceChange(it) }
                    version += 1
                },
            ) {
                Text("Compact")
            }
            OutlinedButton(onClick = {
                model.expandAll()
                version += 1
            }) {
                Text("Expand")
            }
            OutlinedButton(onClick = {
                model.collapseAll()
                version += 1
            }) {
                Text("Collapse")
            }
        }

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            OutlinedTextField(
                value = query,
                onValueChange = {
                    query = it
                    model.jsonPathQuery = it
                },
                label = { Text("JSONPath") },
                singleLine = true,
                modifier = Modifier.weight(1f),
            )
            Button(onClick = {
                model.jsonPathQuery = query
                model.evaluateQuery(sourceText)
                version += 1
            }) {
                Text("Query")
            }
        }

        model.validationError?.let { err ->
            Text(
                text = err,
                color = colors.error,
                style = MaterialTheme.typography.bodySmall,
            )
        }

        model.jsonPathError?.let { err ->
            Text(
                text = err,
                color = colors.error,
                style = MaterialTheme.typography.bodySmall,
            )
        }

        if (model.jsonPathResult.isNotBlank() && query.trim() != "$") {
            Text(
                text = model.jsonPathResult,
                fontFamily = FontFamily.Monospace,
                style = MaterialTheme.typography.bodySmall,
                color = colors.fgSecondary,
                modifier = Modifier
                    .fillMaxWidth()
                    .background(colors.bgSecondary, RoundedCornerShape(8.dp))
                    .padding(8.dp)
                    .horizontalScroll(rememberScrollState()),
            )
        }

        when (mode) {
            StructuredViewerMode.TREE -> {
                JsonTreeList(
                    rows = flatRows,
                    expandedIds = model.expandedNodeIds,
                    onToggle = { id ->
                        model.toggleNode(id)
                        version += 1
                    },
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f),
                )
            }
            StructuredViewerMode.SOURCE -> {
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
            StructuredViewerMode.SPLIT -> {
                JsonTreeList(
                    rows = flatRows,
                    expandedIds = model.expandedNodeIds,
                    onToggle = { id ->
                        model.toggleNode(id)
                        version += 1
                    },
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f),
                )
                Spacer(modifier = Modifier.height(4.dp))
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

@Composable
private fun JsonTreeList(
    rows: List<FlatJsonRow>,
    expandedIds: Set<String>,
    onToggle: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalTypicaColors.current
    LazyColumn(
        modifier = modifier
            .background(colors.bgSecondary, RoundedCornerShape(10.dp))
            .padding(8.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        items(rows, key = { it.node.id }) { row ->
            val node = row.node
            val expandable = node.children.isNotEmpty()
            val expanded = node.id in expandedIds
            val prefix = when {
                !expandable -> "  "
                expanded -> "▾ "
                else -> "▸ "
            }
            val valueColor = when (node.valueKind) {
                JsonValueKind.STRING -> colors.accent
                JsonValueKind.NUMBER, JsonValueKind.BOOL -> colors.fgPrimary
                JsonValueKind.NULL -> colors.fgMuted
                JsonValueKind.OBJECT, JsonValueKind.ARRAY -> colors.fgSecondary
            }
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable(enabled = expandable) { onToggle(node.id) }
                    .padding(start = (row.depth * 14).dp, top = 2.dp, bottom = 2.dp),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text(
                    text = "$prefix${node.key}:",
                    fontFamily = FontFamily.Monospace,
                    fontWeight = FontWeight.Medium,
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.fgPrimary,
                )
                Text(
                    text = node.summary,
                    fontFamily = FontFamily.Monospace,
                    style = MaterialTheme.typography.bodySmall,
                    color = valueColor,
                )
            }
        }
    }
}

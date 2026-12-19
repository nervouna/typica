package io.damao.typica.ui.viewers

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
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
import io.damao.typica.viewers.HtmlSandboxPolicy
import io.damao.typica.viewers.StructuredViewerFindSupport
import io.damao.typica.viewers.XmlTreeNode
import io.damao.typica.viewers.XmlViewerMode
import io.damao.typica.viewers.XmlViewerModel

private data class FlatXmlRow(
    val node: XmlTreeNode,
    val depth: Int,
)

@Composable
fun XmlViewerPane(
    itemId: String,
    mimeType: String,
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
    val model = remember(itemId) { XmlViewerModel() }
    var mode by remember(itemId) { mutableStateOf(XmlViewerMode.TREE) }
    var lastAppliedPresentationToken by remember(itemId) { mutableStateOf(presentationSyncToken) }
    var lastAppliedFindRevealToken by remember(itemId) { mutableLongStateOf(0L) }
    var xpathQuery by remember(itemId) { mutableStateOf(model.xpathQuery) }
    var version by remember(itemId) { mutableIntStateOf(0) }

    LaunchedEffect(itemId, presentationSyncToken) {
        if (presentationSyncToken != lastAppliedPresentationToken) {
            lastAppliedPresentationToken = presentationSyncToken
            val next = when (presentationMode) {
                EditorPresentationMode.LIVE_PREVIEW -> if (model.isSvg) XmlViewerMode.SVG_PREVIEW else XmlViewerMode.TREE
                EditorPresentationMode.SOURCE -> XmlViewerMode.SOURCE
                EditorPresentationMode.SPLIT -> XmlViewerMode.TREE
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
            val next = StructuredViewerFindSupport.resolveXmlModeForFind(mode, hasActiveMatch)
            if (next != mode) {
                mode = next
                model.mode = next
            }
        }
    }

    LaunchedEffect(itemId, sourceText, mimeType) {
        model.load(sourceText, mimeType)
        if (!model.isSvg && mode == XmlViewerMode.SVG_PREVIEW) {
            mode = XmlViewerMode.TREE
        }
        version += 1
    }

    val flatRows = remember(version, model.expandedNodeIds) {
        val out = mutableListOf<FlatXmlRow>()
        fun walk(node: XmlTreeNode, depth: Int) {
            out.add(FlatXmlRow(node, depth))
            if (node.children.isNotEmpty() && node.id in model.expandedNodeIds) {
                node.children.forEach { walk(it, depth + 1) }
            }
        }
        model.rootNode?.let { walk(it, 0) }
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
            XmlViewerMode.entries
                .filter { it != XmlViewerMode.SVG_PREVIEW || model.isSvg }
                .forEach { m ->
                    FilterChip(
                        selected = mode == m,
                        onClick = {
                            mode = m
                            model.mode = m
                        },
                        label = { Text(m.title) },
                    )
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
                value = xpathQuery,
                onValueChange = {
                    xpathQuery = it
                    model.xpathQuery = it
                },
                label = { Text("XPath") },
                singleLine = true,
                modifier = Modifier.weight(1f),
            )
            Button(onClick = {
                model.xpathQuery = xpathQuery
                model.evaluateXPath(sourceText)
                version += 1
            }) {
                Text("Query")
            }
        }

        model.parseError?.let { err ->
            Text(text = err, color = colors.error, style = MaterialTheme.typography.bodySmall)
        }
        model.xpathError?.let { err ->
            Text(text = err, color = colors.error, style = MaterialTheme.typography.bodySmall)
        }

        when (mode) {
            XmlViewerMode.TREE -> {
                LazyColumn(
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f)
                        .background(colors.bgSecondary, RoundedCornerShape(10.dp))
                        .padding(8.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    items(flatRows, key = { it.node.id }) { row ->
                        val node = row.node
                        val expandable = node.children.isNotEmpty()
                        val expanded = node.id in model.expandedNodeIds
                        val prefix = when {
                            !expandable -> "  "
                            expanded -> "▾ "
                            else -> "▸ "
                        }
                        val attrSummary = if (node.attributes.isEmpty()) {
                            ""
                        } else {
                            node.attributes.entries.joinToString(" ") { "${it.key}=\"${it.value}\"" }
                        }
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clickable(enabled = expandable) {
                                    model.toggleNode(node.id)
                                    version += 1
                                }
                                .padding(start = (row.depth * 14).dp, top = 2.dp, bottom = 2.dp),
                        ) {
                            Text(
                                text = "$prefix<${node.tag}${if (attrSummary.isNotEmpty()) " $attrSummary" else ""}>",
                                fontFamily = FontFamily.Monospace,
                                fontWeight = FontWeight.Medium,
                                style = MaterialTheme.typography.bodySmall,
                                color = colors.fgPrimary,
                            )
                            if (node.text.isNotEmpty()) {
                                Text(
                                    text = node.text,
                                    fontFamily = FontFamily.Monospace,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = colors.accent,
                                    modifier = Modifier.padding(start = 14.dp),
                                )
                            }
                        }
                    }
                }
            }
            XmlViewerMode.SOURCE -> {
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
            XmlViewerMode.SVG_PREVIEW -> {
                SandboxedHtmlWebView(
                    htmlDocument = model.svgPreviewDocument(sourceText),
                    policy = HtmlSandboxPolicy(javaScriptEnabled = false, allowExternalNavigation = false),
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f),
                )
            }
        }
    }
}

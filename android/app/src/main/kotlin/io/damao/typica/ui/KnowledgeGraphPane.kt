package io.damao.typica.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.CloudOff
import androidx.compose.material.icons.filled.Hub
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.automirrored.filled.OpenInNew
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Search
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import io.damao.typica.data.GraphSource
import io.damao.typica.state.WorkspaceUiState
import io.damao.typica.ui.theme.LocalTypicaColors
import uniffi.typica_ffi.FfiFolder
import uniffi.typica_ffi.FfiGraphEdge
import uniffi.typica_ffi.FfiGraphNode
import uniffi.typica_ffi.FfiItemKind
import uniffi.typica_ffi.FfiLinkType
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.min
import kotlin.math.sin

@Composable
fun KnowledgeGraphPane(
    state: WorkspaceUiState,
    onSelectSource: (GraphSource) -> Unit,
    onSelectFolderFilter: (String?) -> Unit,
    onSelectKindFilter: (FfiItemKind?) -> Unit,
    onQueryChange: (String) -> Unit,
    onToggleIncludeVault: (Boolean) -> Unit,
    onSelectNode: (String?) -> Unit,
    onOpenNodeInEditor: (String) -> Unit,
    onRefresh: () -> Unit,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalTypicaColors.current
    val snapshot = state.graphSnapshot
    val nodes = snapshot.nodes
    val edges = snapshot.edges
    val nodesById = remember(nodes) { nodes.associateBy { it.id } }
    val selectedNode = state.selectedGraphNodeId?.let { nodesById[it] }
    val vaultFolderIds = remember(state.folders) { computeVaultFolderIds(state.folders) }
    val visibleFolders = remember(state.folders, state.graphSource, state.graphIncludeVault, state.vaultUnlocked) {
        val allowVaultFolders = state.graphSource == GraphSource.LOCAL && state.graphIncludeVault && state.vaultUnlocked
        state.folders.filter { folder ->
            allowVaultFolders || folder.id !in vaultFolderIds
        }
    }
    var canvasSize by remember { mutableStateOf(IntSize.Zero) }
    val canvasNodes = remember(nodes) { nodes.take(36) }
    val nodePositions = remember(canvasNodes, canvasSize) {
        computeCircularNodeLayout(canvasNodes, canvasSize)
    }

    Column(
        modifier = modifier
            .fillMaxHeight()
            .background(colors.bgPrimary)
            .padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(Icons.Default.Hub, contentDescription = null, tint = colors.accent)
                Column {
                    Text(
                        text = "Knowledge Graph",
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        color = colors.fgPrimary,
                    )
                    Text(
                        text = "${nodes.size} nodes · ${edges.size} links · ${state.graphSource.label}",
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.fgMuted,
                    )
                }
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                if (state.isGraphLoading) {
                    CircularProgressIndicator(
                        modifier = Modifier
                            .padding(end = 8.dp)
                            .size(18.dp),
                        strokeWidth = 2.dp,
                    )
                }
                IconButton(onClick = onRefresh, enabled = !state.isGraphLoading) {
                    Icon(Icons.Default.Refresh, contentDescription = "Refresh Graph", tint = colors.fgPrimary)
                }
                IconButton(onClick = onClose) {
                    Icon(Icons.Default.Close, contentDescription = "Close Graph", tint = colors.fgPrimary)
                }
            }
        }

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            GraphSource.entries.forEach { source ->
                FilterChip(
                    selected = state.graphSource == source,
                    onClick = { onSelectSource(source) },
                    label = { Text(source.label) },
                )
            }
            Spacer(modifier = Modifier.weight(1f))
            val canIncludeVault = state.graphSource == GraphSource.LOCAL && state.vaultUnlocked
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Icon(
                    imageVector = Icons.Default.Lock,
                    contentDescription = null,
                    tint = if (canIncludeVault) colors.accent else colors.fgMuted,
                    modifier = Modifier.size(16.dp),
                )
                Text(
                    text = "Vault",
                    style = MaterialTheme.typography.labelMedium,
                    color = if (canIncludeVault) colors.fgPrimary else colors.fgMuted,
                )
                Switch(
                    checked = canIncludeVault && state.graphIncludeVault,
                    onCheckedChange = onToggleIncludeVault,
                    enabled = canIncludeVault,
                )
            }
        }

        if (state.graphSource == GraphSource.REMOTE) {
            Surface(
                color = colors.bgSecondary,
                shape = RoundedCornerShape(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(
                        imageVector = if (state.graphFellBackToLocal) Icons.Default.CloudOff else Icons.Default.Lock,
                        contentDescription = null,
                        tint = if (state.graphFellBackToLocal) colors.warning else colors.accent,
                        modifier = Modifier.size(16.dp),
                    )
                    Text(
                        text = if (state.graphFellBackToLocal) {
                            state.graphFallbackReason ?: "Offline fallback: showing local SQLite graph (e2ee_v1 excluded)."
                        } else {
                            "Remote graph strictly excludes Privacy Vault (e2ee_v1) items."
                        },
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.fgSecondary,
                    )
                }
            }
        } else if (state.graphFellBackToLocal && state.graphFallbackReason != null) {
            Surface(
                color = colors.bgSecondary,
                shape = RoundedCornerShape(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(
                        imageVector = Icons.Default.CloudOff,
                        contentDescription = null,
                        tint = colors.warning,
                        modifier = Modifier.size(16.dp),
                    )
                    Text(
                        text = state.graphFallbackReason,
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.fgSecondary,
                    )
                }
            }
        }

        state.graphError?.let { error ->
            Text(
                text = error,
                style = MaterialTheme.typography.bodySmall,
                color = colors.error,
            )
        }

        OutlinedTextField(
            value = state.graphQuery,
            onValueChange = onQueryChange,
            leadingIcon = { Icon(Icons.Default.Search, contentDescription = "Filter graph") },
            trailingIcon = {
                if (state.graphQuery.isNotEmpty()) {
                    IconButton(onClick = { onQueryChange("") }) {
                        Icon(Icons.Default.Close, contentDescription = "Clear graph filter")
                    }
                }
            },
            placeholder = { Text("Filter graph nodes by title or ID") },
            singleLine = true,
            modifier = Modifier.fillMaxWidth(),
        )

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            FilterChip(
                selected = state.graphFolderId == null,
                onClick = { onSelectFolderFilter(null) },
                label = { Text("All Folders") },
            )
            visibleFolders.forEach { folder ->
                FilterChip(
                    selected = state.graphFolderId == folder.id,
                    onClick = {
                        onSelectFolderFilter(if (state.graphFolderId == folder.id) null else folder.id)
                    },
                    label = { Text(if (folder.isVault) "[Vault] ${folder.name}" else folder.name) },
                )
            }
        }

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            FilterChip(
                selected = state.graphKindFilter == null,
                onClick = { onSelectKindFilter(null) },
                label = { Text("All Kinds") },
            )
            FfiItemKind.entries.forEach { kind ->
                FilterChip(
                    selected = state.graphKindFilter == kind,
                    onClick = {
                        onSelectKindFilter(if (state.graphKindFilter == kind) null else kind)
                    },
                    label = { Text(kind.name.lowercase()) },
                )
            }
        }

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(210.dp)
                .clip(RoundedCornerShape(12.dp))
                .background(colors.bgSecondary)
                .border(1.dp, colors.border, RoundedCornerShape(12.dp))
                .onSizeChanged { canvasSize = it }
                .pointerInput(nodePositions) {
                    detectTapGestures { tap ->
                        val hit = nodePositions.entries.minByOrNull { (_, pos) ->
                            hypot((tap.x - pos.x).toDouble(), (tap.y - pos.y).toDouble())
                        }
                        if (hit != null) {
                            val dist = hypot((tap.x - hit.value.x).toDouble(), (tap.y - hit.value.y).toDouble())
                            if (dist <= 36.0) {
                                onSelectNode(hit.key)
                            } else {
                                onSelectNode(null)
                            }
                        }
                    }
                },
        ) {
            if (nodes.isEmpty()) {
                Box(modifier = Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    Text(
                        text = "No matching graph nodes",
                        style = MaterialTheme.typography.bodyMedium,
                        color = colors.fgMuted,
                    )
                }
            } else {
                Canvas(modifier = Modifier.fillMaxSize()) {
                    val dashEffect = PathEffect.dashPathEffect(floatArrayOf(10f, 8f), 0f)
                    edges.forEach { edge ->
                        val start = nodePositions[edge.source] ?: return@forEach
                        val end = nodePositions[edge.target] ?: return@forEach
                        val isConnectedToSelected = state.selectedGraphNodeId != null &&
                            (edge.source == state.selectedGraphNodeId || edge.target == state.selectedGraphNodeId)
                        val strokeColor = when {
                            isConnectedToSelected -> colors.accent
                            edge.linkType == FfiLinkType.EMBED -> colors.warning.copy(alpha = 0.7f)
                            else -> colors.border
                        }
                        drawLine(
                            color = strokeColor,
                            start = start,
                            end = end,
                            strokeWidth = if (isConnectedToSelected) 3.5f else 1.8f,
                            pathEffect = if (edge.linkType == FfiLinkType.EMBED) dashEffect else null,
                        )
                    }
                    canvasNodes.forEach { node ->
                        val pos = nodePositions[node.id] ?: return@forEach
                        val isSelected = node.id == state.selectedGraphNodeId
                        val fillColor = when {
                            isSelected -> colors.accent
                            node.fromVault -> colors.warning
                            node.pinned -> colors.success
                            else -> colors.fgSecondary
                        }
                        drawCircle(
                            color = fillColor,
                            radius = if (isSelected) 13f else 9f,
                            center = pos,
                        )
                    }
                }
                if (nodes.size > canvasNodes.size) {
                    Text(
                        text = "Showing ${canvasNodes.size} of ${nodes.size} nodes on canvas",
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.fgMuted,
                        modifier = Modifier
                            .align(Alignment.BottomEnd)
                            .padding(8.dp),
                    )
                }
            }
        }

        if (selectedNode != null) {
            val incoming = edges.filter { it.target == selectedNode.id }
            val outgoing = edges.filter { it.source == selectedNode.id }
            Surface(
                color = colors.bgSelection,
                shape = RoundedCornerShape(10.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .border(1.dp, colors.accent, RoundedCornerShape(10.dp)),
            ) {
                Column(
                    modifier = Modifier.padding(10.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = selectedNode.title.ifBlank { selectedNode.id },
                                style = MaterialTheme.typography.bodyMedium,
                                fontWeight = FontWeight.SemiBold,
                                color = colors.fgPrimary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(
                                text = "${selectedNode.kind.name.lowercase()} · ${incoming.size} in · ${outgoing.size} out" +
                                    if (selectedNode.fromVault) " · Vault" else "",
                                style = MaterialTheme.typography.labelSmall,
                                color = colors.fgSecondary,
                            )
                        }
                        Button(
                            onClick = { onOpenNodeInEditor(selectedNode.id) },
                            enabled = !state.isGraphLoading,
                        ) {
                            Icon(
                                imageVector = Icons.AutoMirrored.Filled.OpenInNew,
                                contentDescription = null,
                                modifier = Modifier.size(16.dp),
                            )
                            Text(" Open")
                        }
                    }
                    if (outgoing.isNotEmpty() || incoming.isNotEmpty()) {
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            outgoing.forEach { edge ->
                                val neighbor = nodesById[edge.target]
                                OutlinedButton(onClick = { onSelectNode(edge.target) }) {
                                    Text("-> ${neighbor?.title?.ifBlank { edge.target } ?: edge.target}")
                                }
                            }
                            incoming.forEach { edge ->
                                val neighbor = nodesById[edge.source]
                                OutlinedButton(onClick = { onSelectNode(edge.source) }) {
                                    Text("<- ${neighbor?.title?.ifBlank { edge.source } ?: edge.source}")
                                }
                            }
                        }
                    }
                }
            }
        }

        HorizontalDivider(color = colors.border)

        LazyColumn(
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            items(nodes, key = { it.id }) { node ->
                val isSelected = node.id == state.selectedGraphNodeId
                val linkCount = edges.count { it.source == node.id || it.target == node.id }
                GraphNodeRow(
                    node = node,
                    linkCount = linkCount,
                    selected = isSelected,
                    openEnabled = !state.isGraphLoading,
                    onSelect = { onSelectNode(node.id) },
                    onOpen = { onOpenNodeInEditor(node.id) },
                )
            }
            if (edges.isNotEmpty()) {
                item(key = "edges-header") {
                    Text(
                        text = "Links (${edges.size})",
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.fgMuted,
                        modifier = Modifier.padding(top = 6.dp),
                    )
                }
                items(edges, key = { "${it.source}->${it.target}:${it.linkType.name}" }) { edge ->
                    GraphEdgeRow(
                        edge = edge,
                        sourceTitle = nodesById[edge.source]?.title?.ifBlank { edge.source } ?: edge.source,
                        targetTitle = nodesById[edge.target]?.title?.ifBlank { edge.target } ?: edge.target,
                        onSelectTarget = { onSelectNode(edge.target) },
                    )
                }
            }
        }
    }
}

@Composable
private fun GraphNodeRow(
    node: FfiGraphNode,
    linkCount: Int,
    selected: Boolean,
    openEnabled: Boolean,
    onSelect: () -> Unit,
    onOpen: () -> Unit,
) {
    val colors = LocalTypicaColors.current
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(8.dp))
            .background(if (selected) colors.bgSelection else colors.bgSecondary)
            .border(
                width = 1.dp,
                color = if (selected) colors.accent else colors.border,
                shape = RoundedCornerShape(8.dp),
            )
            .clickable(onClick = onSelect)
            .padding(horizontal = 10.dp, vertical = 8.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(modifier = Modifier.weight(1f)) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text(
                    text = node.title.ifBlank { node.id },
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = FontWeight.Medium,
                    color = colors.fgPrimary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                if (node.fromVault) {
                    Icon(
                        imageVector = Icons.Default.Lock,
                        contentDescription = "Vault Item",
                        tint = colors.warning,
                        modifier = Modifier.size(14.dp),
                    )
                }
            }
            Text(
                text = "${node.kind.name.lowercase()} · $linkCount links",
                style = MaterialTheme.typography.labelSmall,
                color = colors.fgMuted,
            )
        }
        IconButton(onClick = onOpen, enabled = openEnabled) {
            Icon(Icons.AutoMirrored.Filled.OpenInNew, contentDescription = "Open Item", tint = colors.accent)
        }
    }
}

@Composable
private fun GraphEdgeRow(
    edge: FfiGraphEdge,
    sourceTitle: String,
    targetTitle: String,
    onSelectTarget: () -> Unit,
) {
    val colors = LocalTypicaColors.current
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(8.dp))
            .background(colors.bgSecondary)
            .clickable(onClick = onSelectTarget)
            .padding(horizontal = 10.dp, vertical = 6.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Text(
            text = "$sourceTitle -> $targetTitle (${edge.linkType.name.lowercase()})",
            style = MaterialTheme.typography.bodySmall,
            color = colors.fgPrimary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        edge.contextSnippet?.takeIf { it.isNotBlank() }?.let { snippet ->
            Text(
                text = snippet,
                style = MaterialTheme.typography.labelSmall,
                color = colors.fgMuted,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

private fun computeCircularNodeLayout(
    nodes: List<FfiGraphNode>,
    canvasSize: IntSize,
): Map<String, Offset> {
    if (nodes.isEmpty() || canvasSize.width <= 0 || canvasSize.height <= 0) {
        return emptyMap()
    }
    val cx = canvasSize.width / 2f
    val cy = canvasSize.height / 2f
    if (nodes.size == 1) {
        return mapOf(nodes.first().id to Offset(cx, cy))
    }
    val radius = min(canvasSize.width, canvasSize.height) * 0.36f
    val step = (2.0 * PI) / nodes.size
    return buildMap(nodes.size) {
        nodes.forEachIndexed { index, node ->
            val angle = index * step - (PI / 2.0)
            val x = cx + (radius * cos(angle)).toFloat()
            val y = cy + (radius * sin(angle)).toFloat()
            put(node.id, Offset(x, y))
        }
    }
}

private fun computeVaultFolderIds(folders: List<FfiFolder>): Set<String> {
    val byId = folders.associateBy { it.id }
    val vaultIds = mutableSetOf<String>()
    for (folder in folders) {
        val visited = mutableSetOf<String>()
        var current: FfiFolder? = folder
        while (current != null && visited.add(current.id)) {
            if (current.isVault) {
                vaultIds.add(folder.id)
                break
            }
            current = current.parentId?.let { byId[it] }
        }
    }
    return vaultIds
}

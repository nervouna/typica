package io.damao.typica.ui.viewers

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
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
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.damao.typica.state.EditorFindMatch
import io.damao.typica.state.EditorPresentationMode
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.viewers.JsonlFilterOperator
import io.damao.typica.viewers.JsonlViewerMode
import io.damao.typica.viewers.JsonlViewerModel
import io.damao.typica.viewers.StructuredViewerFindSupport

@Composable
fun JsonlViewerPane(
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
    val model = remember(itemId) { JsonlViewerModel() }
    var mode by remember(itemId) { mutableStateOf(JsonlViewerMode.TABLE) }
    var lastAppliedPresentationToken by remember(itemId) { mutableStateOf(presentationSyncToken) }
    var lastAppliedFindRevealToken by remember(itemId) { mutableLongStateOf(0L) }
    var filterField by remember(itemId) { mutableStateOf("") }
    var filterOp by remember(itemId) { mutableStateOf(JsonlFilterOperator.EQ) }
    var filterValue by remember(itemId) { mutableStateOf("") }
    var version by remember(itemId) { mutableIntStateOf(0) }

    LaunchedEffect(itemId, presentationSyncToken) {
        if (presentationSyncToken != lastAppliedPresentationToken) {
            lastAppliedPresentationToken = presentationSyncToken
            val next = when (presentationMode) {
                EditorPresentationMode.LIVE_PREVIEW, EditorPresentationMode.SPLIT -> JsonlViewerMode.TABLE
                EditorPresentationMode.SOURCE -> JsonlViewerMode.SOURCE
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
            val next = StructuredViewerFindSupport.resolveJsonlModeForFind(mode, hasActiveMatch)
            if (next != mode) {
                mode = next
                model.mode = next
            }
        }
    }

    LaunchedEffect(itemId, sourceText) {
        model.loadInline(sourceText)
        version += 1
    }

    val columns = remember(version) { model.displayedColumns }
    val rows = remember(version) { model.rows }
    val horizontalScroll = rememberScrollState()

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
            JsonlViewerMode.entries.forEach { m ->
                FilterChip(
                    selected = mode == m,
                    onClick = {
                        mode = m
                        model.mode = m
                    },
                    label = { Text(m.title) },
                )
            }
            Text(
                text = "${model.matchedRows}/${model.totalLines} rows · Page ${model.currentPage}/${model.totalPages}",
                style = MaterialTheme.typography.labelSmall,
                color = colors.fgMuted,
            )
            OutlinedButton(
                enabled = model.canGoPrevious,
                onClick = {
                    model.previousPage()
                    version += 1
                },
            ) {
                Text("Prev")
            }
            OutlinedButton(
                enabled = model.canGoNext,
                onClick = {
                    model.nextPage()
                    version += 1
                },
            ) {
                Text("Next")
            }
        }

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            OutlinedTextField(
                value = filterField,
                onValueChange = { filterField = it },
                label = { Text("Field") },
                singleLine = true,
                modifier = Modifier.weight(1f),
            )
            OutlinedTextField(
                value = filterValue,
                onValueChange = { filterValue = it },
                label = { Text("Value") },
                singleLine = true,
                modifier = Modifier.weight(1f),
            )
            Button(onClick = {
                model.applyFilter(filterField, filterOp, filterValue)
                version += 1
            }) {
                Text("Filter")
            }
            OutlinedButton(onClick = {
                filterField = ""
                filterValue = ""
                model.clearFilter()
                version += 1
            }) {
                Text("Clear")
            }
        }

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            JsonlFilterOperator.entries.forEach { op ->
                FilterChip(
                    selected = filterOp == op,
                    onClick = { filterOp = op },
                    label = { Text(op.symbol) },
                )
            }
        }

        model.errorMessage?.let { err ->
            Text(text = err, color = colors.error, style = MaterialTheme.typography.bodySmall)
        }

        if (mode == JsonlViewerMode.SOURCE) {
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
        } else {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f)
                    .background(colors.bgSecondary, RoundedCornerShape(10.dp))
                    .padding(8.dp),
            ) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(horizontalScroll)
                        .padding(vertical = 4.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        text = "#",
                        style = MaterialTheme.typography.labelSmall,
                        fontWeight = FontWeight.Bold,
                        color = colors.fgMuted,
                        modifier = Modifier.width(44.dp),
                    )
                    columns.forEach { col ->
                        Text(
                            text = col,
                            style = MaterialTheme.typography.labelSmall,
                            fontWeight = FontWeight.Bold,
                            color = colors.fgPrimary,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.width(130.dp),
                        )
                    }
                }
                HorizontalDivider(color = colors.border)
                LazyColumn(
                    modifier = Modifier.fillMaxSize(),
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    items(rows, key = { it.rowIndex }) { row ->
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .horizontalScroll(horizontalScroll)
                                .padding(vertical = 4.dp),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Text(
                                text = "${row.rowIndex}",
                                fontFamily = FontFamily.Monospace,
                                style = MaterialTheme.typography.bodySmall,
                                color = colors.fgMuted,
                                modifier = Modifier.width(44.dp),
                            )
                            columns.forEach { col ->
                                Text(
                                    text = row.cells[col] ?: "",
                                    fontFamily = FontFamily.Monospace,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = colors.fgSecondary,
                                    maxLines = 2,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier.width(130.dp),
                                )
                            }
                        }
                        HorizontalDivider(color = colors.border.copy(alpha = 0.5f))
                    }
                }
            }
        }
    }
}

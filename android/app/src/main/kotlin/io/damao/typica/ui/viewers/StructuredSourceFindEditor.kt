package io.damao.typica.ui.viewers

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.OffsetMapping
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.input.TransformedText
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import io.damao.typica.state.EditorFindMatch
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.viewers.StructuredViewerFindSupport

@Composable
internal fun StructuredSourceFindEditor(
    itemId: String,
    sourceText: String,
    onSourceChange: (String) -> Unit,
    readOnly: Boolean,
    modifier: Modifier = Modifier,
    findMatches: List<EditorFindMatch> = emptyList(),
    activeFindMatchIndex: Int? = null,
    findRevealToken: Long = 0L,
    draftSelectionStart: Int = 0,
    draftSelectionEnd: Int = 0,
    onSelectionChange: (Int, Int) -> Unit = { _, _ -> },
    onSourceChangeWithSelection: ((String, Int, Int) -> Unit)? = null,
) {
    val colors = LocalTypicaColors.current
    val scrollState = rememberScrollState()
    var textLayoutResult by remember(itemId) { mutableStateOf<TextLayoutResult?>(null) }
    var appliedRevealToken by remember(itemId) { mutableLongStateOf(0L) }
    var scrolledRevealToken by remember(itemId) { mutableLongStateOf(0L) }
    var textFieldValue by remember(itemId) {
        val initStart = draftSelectionStart.coerceIn(0, sourceText.length)
        val initEnd = draftSelectionEnd.coerceIn(initStart, sourceText.length)
        mutableStateOf(
            TextFieldValue(
                text = sourceText,
                selection = TextRange(initStart, initEnd),
            )
        )
    }

    val activeSelection = StructuredViewerFindSupport.resolveActiveSelection(
        textLength = sourceText.length,
        matches = findMatches,
        activeMatchIndex = activeFindMatchIndex,
    )

    LaunchedEffect(itemId, sourceText, findRevealToken, activeFindMatchIndex) {
        val textChanged = textFieldValue.text != sourceText
        val revealTriggered = findRevealToken != appliedRevealToken
        if (textChanged || revealTriggered) {
            appliedRevealToken = findRevealToken
            val targetSelection = when {
                revealTriggered && activeSelection != null -> activeSelection
                textChanged -> TextRange(
                    draftSelectionStart.coerceIn(0, sourceText.length),
                    draftSelectionEnd.coerceIn(0, sourceText.length),
                )
                else -> textFieldValue.selection
            }
            textFieldValue = TextFieldValue(
                text = sourceText,
                selection = targetSelection,
                composition = if (textChanged) null else textFieldValue.composition,
            )
        }
    }

    LaunchedEffect(itemId, sourceText, findRevealToken, activeFindMatchIndex, activeSelection, textLayoutResult) {
        val layout = textLayoutResult ?: return@LaunchedEffect
        val selection = activeSelection ?: return@LaunchedEffect
        if (!StructuredViewerFindSupport.isLayoutReadyForReveal(
                layoutText = layout.layoutInput.text.text,
                sourceText = sourceText,
                lineCount = layout.lineCount,
                targetOffset = selection.start,
                findRevealToken = findRevealToken,
                scrolledRevealToken = scrolledRevealToken,
            )
        ) {
            return@LaunchedEffect
        }
        scrolledRevealToken = findRevealToken
        val safeOffset = selection.start.coerceIn(0, layout.layoutInput.text.length)
        val line = layout.getLineForOffset(safeOffset).coerceIn(0, layout.lineCount - 1)
        val targetScroll = StructuredViewerFindSupport.computeRevealScrollOffset(
            lineTopPx = layout.getLineTop(line),
            lineBottomPx = layout.getLineBottom(line),
            currentScrollPx = scrollState.value,
            viewportHeightPx = scrollState.viewportSize,
            maxScrollPx = scrollState.maxValue,
        )
        if (targetScroll != null) {
            scrollState.animateScrollTo(targetScroll)
        }
    }

    val inactiveHighlight = colors.accent.copy(alpha = 0.20f)
    val activeHighlight = colors.accent.copy(alpha = 0.42f)
    val visualTransformation = remember(findMatches, activeFindMatchIndex, inactiveHighlight, activeHighlight) {
        if (findMatches.isEmpty()) {
            VisualTransformation.None
        } else {
            VisualTransformation { annotated ->
                TransformedText(
                    text = StructuredViewerFindSupport.buildHighlightedAnnotatedString(
                        text = annotated.text,
                        matches = findMatches,
                        activeMatchIndex = activeFindMatchIndex,
                        inactiveColor = inactiveHighlight,
                        activeColor = activeHighlight,
                    ),
                    offsetMapping = OffsetMapping.Identity,
                )
            }
        }
    }

    val shape = RoundedCornerShape(10.dp)
    Box(
        modifier = modifier
            .background(colors.bgSecondary, shape)
            .border(1.dp, colors.border, shape)
            .verticalScroll(scrollState)
            .padding(12.dp),
    ) {
        BasicTextField(
            value = textFieldValue,
            onValueChange = { nextValue ->
                val textChanged = nextValue.text != textFieldValue.text
                if (readOnly && textChanged) {
                    return@BasicTextField
                }
                val previousSelection = textFieldValue.selection
                textFieldValue = nextValue
                if (textChanged) {
                    if (onSourceChangeWithSelection != null) {
                        onSourceChangeWithSelection(
                            nextValue.text,
                            nextValue.selection.start,
                            nextValue.selection.end,
                        )
                    } else {
                        onSourceChange(nextValue.text)
                    }
                } else if (nextValue.selection != previousSelection) {
                    onSelectionChange(nextValue.selection.start, nextValue.selection.end)
                }
            },
            readOnly = readOnly,
            textStyle = MaterialTheme.typography.bodySmall.copy(
                fontFamily = FontFamily.Monospace,
                color = colors.fgPrimary,
            ),
            cursorBrush = SolidColor(colors.accent),
            visualTransformation = visualTransformation,
            onTextLayout = { textLayoutResult = it },
            modifier = Modifier.fillMaxWidth(),
        )
    }
}

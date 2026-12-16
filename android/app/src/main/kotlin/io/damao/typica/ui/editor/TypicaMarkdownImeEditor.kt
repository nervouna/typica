package io.damao.typica.ui.editor

import android.content.Context
import android.graphics.Color as AndroidColor
import android.graphics.Typeface
import android.text.Editable
import android.text.InputType
import android.text.Selection
import android.text.Spannable
import android.text.Spanned
import android.text.TextWatcher
import android.text.style.BackgroundColorSpan
import android.text.style.ForegroundColorSpan
import android.text.style.RelativeSizeSpan
import android.text.style.StrikethroughSpan
import android.text.style.StyleSpan
import android.text.style.TypefaceSpan
import android.text.style.UnderlineSpan
import android.util.TypedValue
import android.view.Gravity
import android.view.KeyEvent
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputConnectionWrapper
import android.widget.EditText
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import io.damao.typica.editor.AndroidKeymapBridge
import io.damao.typica.editor.ExternalSyncDecision
import io.damao.typica.editor.HardwareKeyInput
import io.damao.typica.editor.ImeComposingGuard
import io.damao.typica.editor.MarkdownDecorationMapper
import io.damao.typica.editor.MarkdownSpanRole
import io.damao.typica.editor.TextBufferCommandApplier
import io.damao.typica.editor.TextBufferState
import io.damao.typica.state.EditorDraftState
import io.damao.typica.ui.theme.LocalTypicaColors
import io.damao.typica.ui.theme.TypicaColors
import io.damao.typica.ui.theme.parseHexColor
import uniffi.typica_ffi.FfiKeymapMode
import uniffi.typica_ffi.FfiResolvedTheme
import uniffi.typica_ffi.FfiVimMode

private class TypicaImeEditText(context: Context) : EditText(context) {
    val imeGuard = ImeComposingGuard()
    private val decorationMapper = MarkdownDecorationMapper()
    private val appliedMarkdownSpans = mutableListOf<Any>()

    var isApplyingExternalState = false
    var isMarkdownEnabled = true
    var activeTheme: FfiResolvedTheme? = null
    var activeColors: TypicaColors? = null

    var onDraftChange: ((String, Int, Int, Int?, Int?) -> Unit)? = null
    var onSelectionUpdate: ((Int, Int) -> Unit)? = null
    var onScrollUpdate: ((Int) -> Unit)? = null
    var onHardwareKey: ((HardwareKeyInput, Boolean) -> Boolean)? = null

    init {
        background = null
        gravity = Gravity.TOP or Gravity.START
        isSingleLine = false
        inputType = InputType.TYPE_CLASS_TEXT or
            InputType.TYPE_TEXT_FLAG_MULTI_LINE or
            InputType.TYPE_TEXT_FLAG_CAP_SENTENCES
        imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI
        setHorizontallyScrolling(false)
        setPadding(8, 8, 8, 32)

        addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}

            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {}

            override fun afterTextChanged(s: Editable?) {
                val editable = s ?: return
                val comp = readComposingRange(editable)
                imeGuard.updateObservedComposition(comp?.first, comp?.second, editable.length)
                applyMarkdownDecorations(editable, comp)
                if (!isApplyingExternalState) {
                    val selStart = selectionStart.coerceIn(0, editable.length)
                    val selEnd = selectionEnd.coerceIn(0, editable.length)
                    onDraftChange?.invoke(
                        editable.toString(),
                        selStart,
                        selEnd,
                        comp?.first,
                        comp?.second,
                    )
                }
            }
        })
    }

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection? {
        val base = super.onCreateInputConnection(outAttrs) ?: return null
        return object : InputConnectionWrapper(base, true) {
            override fun setComposingText(text: CharSequence?, newCursorPosition: Int): Boolean {
                val ok = super.setComposingText(text, newCursorPosition)
                syncObservedComposition()
                return ok
            }

            override fun setComposingRegion(start: Int, end: Int): Boolean {
                val ok = super.setComposingRegion(start, end)
                syncObservedComposition()
                return ok
            }

            override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
                val ok = super.commitText(text, newCursorPosition)
                syncObservedComposition()
                return ok
            }

            override fun finishComposingText(): Boolean {
                val ok = super.finishComposingText()
                imeGuard.onFinishComposingText()
                syncObservedComposition()
                return ok
            }

            override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
                val ok = super.deleteSurroundingText(beforeLength, afterLength)
                syncObservedComposition()
                return ok
            }
        }
    }

    override fun onSelectionChanged(selStart: Int, selEnd: Int) {
        super.onSelectionChanged(selStart, selEnd)
        val editable = text ?: return
        val comp = readComposingRange(editable)
        imeGuard.updateObservedComposition(comp?.first, comp?.second, editable.length)
        if (!isApplyingExternalState) {
            applyMarkdownDecorations(editable, comp)
            onSelectionUpdate?.invoke(
                selStart.coerceIn(0, editable.length),
                selEnd.coerceIn(0, editable.length),
            )
        }
    }

    override fun onScrollChanged(horiz: Int, vert: Int, oldHoriz: Int, oldVert: Int) {
        super.onScrollChanged(horiz, vert, oldHoriz, oldVert)
        if (!isApplyingExternalState) {
            onScrollUpdate?.invoke(vert.coerceAtLeast(0))
        }
    }

    override fun dispatchKeyEventPreIme(event: KeyEvent): Boolean {
        val editable = text
        val comp = editable?.let { readComposingRange(it) }
        val hasComp = comp != null || imeGuard.hasActiveComposition
        val mapped = HardwareKeyInput.fromAndroidKeyEvent(event)
        if (mapped != null && onHardwareKey?.invoke(mapped, hasComp) == true) {
            return true
        }
        return super.dispatchKeyEventPreIme(event)
    }

    fun applyExternalDraft(
        draft: EditorDraftState,
        markdownEnabled: Boolean,
        theme: FfiResolvedTheme?,
        colors: TypicaColors,
    ) {
        val styleChanged = isMarkdownEnabled != markdownEnabled ||
            activeTheme?.id != theme?.id ||
            activeColors != colors
        isMarkdownEnabled = markdownEnabled
        activeTheme = theme
        activeColors = colors

        val baseSizeSp = (theme?.typography?.fontSize ?: 15.0).toFloat().coerceIn(12f, 24f)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, baseSizeSp)
        setTextColor(colors.fgPrimary.toArgb())
        setHintTextColor(colors.fgMuted.toArgb())

        val editable = text
        val currentText = editable?.toString().orEmpty()
        val decision = imeGuard.evaluateExternalUpdate(
            editorText = currentText,
            incomingText = draft.content,
            incomingSyncToken = draft.detailSyncToken,
            isFocused = isFocused,
        )

        when (decision) {
            ExternalSyncDecision.DEFER_PRESERVE_COMPOSITION -> {
                if (styleChanged && editable != null) {
                    applyMarkdownDecorations(editable, readComposingRange(editable))
                }
            }
            ExternalSyncDecision.NO_OP -> {
                if (styleChanged && editable != null) {
                    applyMarkdownDecorations(editable, readComposingRange(editable))
                }
            }
            ExternalSyncDecision.APPLY_TEXT_UPDATE, ExternalSyncDecision.APPLY_FULL_RESET -> {
                isApplyingExternalState = true
                try {
                    if (decision == ExternalSyncDecision.APPLY_FULL_RESET) {
                        clearComposingText()
                        imeGuard.onFinishComposingText()
                        imeGuard.markDetailSyncToken(draft.detailSyncToken)
                    }
                    setText(draft.content)
                    val len = text?.length ?: 0
                    val selStart = draft.selectionStart.coerceIn(0, len)
                    val selEnd = draft.selectionEnd.coerceIn(selStart, len)
                    Selection.setSelection(text, selStart, selEnd)
                    scrollTo(0, draft.scrollOffsetPx.coerceAtLeast(0))
                    text?.let { applyMarkdownDecorations(it, readComposingRange(it)) }
                } finally {
                    isApplyingExternalState = false
                }
            }
        }
    }

    fun applyBufferEdit(nextState: TextBufferState) {
        val editable = text ?: return
        isApplyingExternalState = true
        try {
            editable.replace(0, editable.length, nextState.text)
            val clamped = nextState.cursor.coerceIn(0, editable.length)
            Selection.setSelection(editable, clamped, clamped)
            val comp = readComposingRange(editable)
            applyMarkdownDecorations(editable, comp)
            onDraftChange?.invoke(editable.toString(), clamped, clamped, comp?.first, comp?.second)
        } finally {
            isApplyingExternalState = false
        }
    }

    private fun syncObservedComposition() {
        val editable = text ?: return
        val comp = readComposingRange(editable)
        imeGuard.updateObservedComposition(comp?.first, comp?.second, editable.length)
    }

    private fun readComposingRange(editable: Editable): Pair<Int, Int>? {
        val start = BaseInputConnection.getComposingSpanStart(editable)
        val end = BaseInputConnection.getComposingSpanEnd(editable)
        if (start >= 0 && end > start && end <= editable.length) {
            return start to end
        }
        return null
    }

    private fun applyMarkdownDecorations(editable: Editable, composing: Pair<Int, Int>?) {
        for (span in appliedMarkdownSpans) {
            editable.removeSpan(span)
        }
        appliedMarkdownSpans.clear()

        if (!isMarkdownEnabled || editable.isEmpty()) {
            return
        }
        val colors = activeColors ?: return
        val theme = activeTheme
        val source = editable.toString()
        val selStart = selectionStart.coerceIn(0, source.length)
        val selEnd = selectionEnd.coerceIn(selStart, source.length)
        val plan = decorationMapper.buildPlan(source, theme, selStart, selEnd)
        val mutedSyntaxArgb = colors.fgMuted.copy(alpha = 0.35f).toArgb()
        val revealedSyntaxArgb = colors.fgSecondary.toArgb()

        for (run in plan.runs) {
            val contentTarget = run.contentRange ?: (run.start until run.end)
            val contentRanges = ImeComposingGuard.nonComposingRanges(
                spanStart = contentTarget.first,
                spanEnd = if (contentTarget.isEmpty()) contentTarget.first else contentTarget.last + 1,
                composingStart = composing?.first,
                composingEnd = composing?.second,
            )
            for (range in contentRanges) {
                if (range.isEmpty()) continue
                val start = range.first
                val end = range.last + 1
                run.foregroundHex?.let { hex ->
                    val argb = parseHexColor(hex, colors.fgPrimary).toArgb()
                    attachSpan(editable, ForegroundColorSpan(argb), start, end)
                }
                run.backgroundHex?.let { hex ->
                    val argb = parseHexColor(hex, colors.bgSecondary).toArgb()
                    if (AndroidColor.alpha(argb) > 0) {
                        attachSpan(editable, BackgroundColorSpan(argb), start, end)
                    }
                }
                if (run.isBold && run.isItalic) {
                    attachSpan(editable, StyleSpan(Typeface.BOLD_ITALIC), start, end)
                } else if (run.isBold) {
                    attachSpan(editable, StyleSpan(Typeface.BOLD), start, end)
                } else if (run.isItalic) {
                    attachSpan(editable, StyleSpan(Typeface.ITALIC), start, end)
                }
                if (run.isStrikethrough) {
                    attachSpan(editable, StrikethroughSpan(), start, end)
                }
                if (run.isUnderline) {
                    attachSpan(editable, UnderlineSpan(), start, end)
                }
                if (run.isMonospace) {
                    attachSpan(editable, TypefaceSpan("monospace"), start, end)
                }
                if (run.headingScale > 1.01f) {
                    attachSpan(editable, RelativeSizeSpan(run.headingScale), start, end)
                }
            }

            for (syntax in run.syntaxRanges) {
                if (syntax.isEmpty()) continue
                val safeRanges = ImeComposingGuard.nonComposingRanges(
                    spanStart = syntax.first,
                    spanEnd = syntax.last + 1,
                    composingStart = composing?.first,
                    composingEnd = composing?.second,
                )
                for (safe in safeRanges) {
                    if (safe.isEmpty()) continue
                    val start = safe.first
                    val end = safe.last + 1
                    val color = if (run.isOnActiveLine) revealedSyntaxArgb else mutedSyntaxArgb
                    attachSpan(editable, ForegroundColorSpan(color), start, end)
                    if (!run.isOnActiveLine && run.role is MarkdownSpanRole.Heading) {
                        attachSpan(editable, RelativeSizeSpan(0.75f), start, end)
                    }
                }
            }
        }
    }

    private fun attachSpan(spannable: Spannable, span: Any, start: Int, end: Int) {
        if (start in 0 until end && end <= spannable.length) {
            spannable.setSpan(span, start, end, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            appliedMarkdownSpans.add(span)
        }
    }
}

@Composable
fun TypicaMarkdownImeEditor(
    draft: EditorDraftState,
    isMarkdown: Boolean,
    keymapMode: FfiKeymapMode,
    theme: FfiResolvedTheme?,
    onKeymapModeChange: (FfiKeymapMode) -> Unit,
    onContentChange: (String, Int, Int, Int?, Int?) -> Unit,
    onSelectionChange: (Int, Int) -> Unit,
    onScrollChanged: (Int) -> Unit,
    onFocusChanged: (Boolean) -> Unit,
    onExecuteCommand: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalTypicaColors.current
    val keymapBridge = remember { AndroidKeymapBridge(keymapMode) }
    var vimModeBadge by remember { mutableStateOf(keymapBridge.vimMode) }
    var pendingHint by remember { mutableStateOf<String?>(null) }
    var commandBuffer by remember { mutableStateOf("") }
    var editTextRef by remember { mutableStateOf<TypicaImeEditText?>(null) }

    DisposableEffect(keymapBridge) {
        onDispose {
            keymapBridge.close()
        }
    }

    if (keymapBridge.keymapMode != keymapMode) {
        keymapBridge.setMode(keymapMode)
        vimModeBadge = keymapBridge.vimMode
        pendingHint = keymapBridge.pendingHint
        commandBuffer = keymapBridge.commandBuffer
    }

    Column(
        modifier = modifier.fillMaxSize(),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            listOf(
                FfiKeymapMode.DEFAULT to "Default",
                FfiKeymapMode.VIM to "Vim",
                FfiKeymapMode.EMACS to "Emacs",
            ).forEach { (mode, label) ->
                FilterChip(
                    selected = keymapMode == mode,
                    onClick = { onKeymapModeChange(mode) },
                    label = { Text(label) },
                )
            }

            if (keymapMode == FfiKeymapMode.VIM) {
                val badgeLabel = when (vimModeBadge) {
                    FfiVimMode.NORMAL -> "NORMAL"
                    FfiVimMode.INSERT -> "INSERT"
                    FfiVimMode.VISUAL -> "VISUAL"
                    FfiVimMode.VISUAL_LINE -> "V-LINE"
                    FfiVimMode.COMMAND -> "CMD"
                }
                Surface(
                    color = colors.bgSelection,
                    shape = RoundedCornerShape(6.dp),
                ) {
                    Text(
                        text = if (commandBuffer.isNotEmpty()) "$badgeLabel $commandBuffer" else badgeLabel,
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.accent,
                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
                    )
                }
            }

            pendingHint?.let { hint ->
                Surface(
                    color = colors.bgSecondary,
                    shape = RoundedCornerShape(6.dp),
                ) {
                    Text(
                        text = hint,
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.fgSecondary,
                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
                    )
                }
            }

            if (draft.compositionStart != null && draft.compositionEnd != null) {
                Surface(
                    color = colors.bgSecondary,
                    shape = RoundedCornerShape(6.dp),
                ) {
                    Text(
                        text = "IME",
                        style = MaterialTheme.typography.labelSmall,
                        color = colors.fgMuted,
                        modifier = Modifier.padding(horizontal = 6.dp, vertical = 4.dp),
                    )
                }
            }
        }

        AndroidView(
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f)
                .background(colors.bgSecondary, RoundedCornerShape(10.dp))
                .padding(8.dp),
            factory = { ctx ->
                TypicaImeEditText(ctx).apply {
                    hint = if (isMarkdown) "Write Markdown..." else "Write text..."
                    setOnFocusChangeListener { _, hasFocus ->
                        onFocusChanged(hasFocus)
                    }
                    editTextRef = this
                }
            },
            update = { view ->
                editTextRef = view
                view.hint = if (isMarkdown) "Write Markdown..." else "Write text..."
                view.onDraftChange = onContentChange
                view.onSelectionUpdate = onSelectionChange
                view.onScrollUpdate = onScrollChanged
                view.onHardwareKey = { keyInput, hasActiveComp ->
                    val result = keymapBridge.processKey(keyInput, hasActiveComp)
                    vimModeBadge = result.vimMode
                    pendingHint = result.pendingHint
                    commandBuffer = result.commandBuffer
                    for (cmd in result.commands) {
                        val currentBuf = TextBufferState(
                            text = view.text?.toString().orEmpty(),
                            cursor = view.selectionStart.coerceAtLeast(0),
                        )
                        val updatedBuf = TextBufferCommandApplier.apply(currentBuf, cmd)
                        if (updatedBuf != currentBuf) {
                            view.applyBufferEdit(updatedBuf)
                        } else {
                            onExecuteCommand(cmd)
                        }
                    }
                    result.consumed
                }
                view.applyExternalDraft(
                    draft = draft,
                    markdownEnabled = isMarkdown,
                    theme = theme,
                    colors = colors,
                )
            },
        )
    }
}

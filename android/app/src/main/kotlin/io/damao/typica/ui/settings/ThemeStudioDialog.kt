package io.damao.typica.ui.settings

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Slider
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Tab
import androidx.compose.material3.TabRow
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.damao.typica.editor.MarkdownDecorationMapper
import io.damao.typica.settings.CustomThemeDraft
import io.damao.typica.settings.ThemeStudioController
import io.damao.typica.settings.ThemeStudioUiState
import io.damao.typica.state.TypicaWorkspaceState
import io.damao.typica.ui.theme.TypicaColors
import io.damao.typica.ui.theme.parseHexColor
import io.damao.typica.ui.theme.toTypicaColors
import io.damao.typica.ui.theme.toTypicaTypography
import kotlinx.coroutines.launch
import uniffi.typica_ffi.FfiKeymapMode
import uniffi.typica_ffi.FfiResolvedTheme
import uniffi.typica_ffi.FfiThemeAppearance
import java.util.Locale
import kotlin.math.roundToInt

private enum class ThemeStudioSection(val title: String) {
    PRESETS("Presets"),
    TYPOGRAPHY("Typography"),
    COLORS("Colors"),
    KEYMAP("Keymap"),
    JSON("JSON"),
}

private const val STUDIO_PREVIEW_SAMPLE =
    "# Typica Theme & Typography Studio\n\n" +
        "Effective **typography** makes long-form writing effortless. " +
        "中英文混排 Typica 2026 CJK-Latin auto spacing keeps prose balanced.\n\n" +
        "> \"Details are not the details. They make the design.\"\n\n" +
        "- Inline code: `resolve_custom_theme_json`\n" +
        "- Reference: [[typica-architecture|Blueprint]]"

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ThemeStudioDialog(
    workspaceState: TypicaWorkspaceState,
    onDismiss: () -> Unit,
) {
    val controller = remember(workspaceState) { ThemeStudioController(workspaceState) }
    val studioState by controller.state.collectAsStateWithLifecycle()
    val workspaceUi by workspaceState.uiState.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()
    val previewColors = studioState.resolvedPreviewTheme.toTypicaColors()
    var selectedSection by remember { mutableStateOf(ThemeStudioSection.TYPOGRAPHY) }

    LaunchedEffect(workspaceUi.keymapMode) {
        controller.syncKeymapModeFromState()
    }

    LaunchedEffect(workspaceUi.keymapOverridesJson, workspaceUi.pendingRemoteKeymapOverrides) {
        controller.refreshKeymapFromState()
    }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Scaffold(
            modifier = Modifier
                .fillMaxSize()
                .background(previewColors.bgPrimary),
            containerColor = previewColors.bgPrimary,
            topBar = {
                TopAppBar(
                    title = {
                        Column {
                            Text(
                                text = "Theme & Typography Studio",
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Text(
                                text = "Active: ${studioState.resolvedPreviewTheme.name} (${studioState.resolvedPreviewTheme.id})",
                                style = MaterialTheme.typography.labelSmall,
                                color = previewColors.fgMuted,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    },
                    navigationIcon = {
                        IconButton(onClick = onDismiss) {
                            Icon(Icons.Default.Close, contentDescription = "Close Theme Studio")
                        }
                    },
                    actions = {
                        TextButton(onClick = controller::resetDraftToActiveTheme) {
                            Text("Reset")
                        }
                        Button(onClick = controller::saveAndApplyCustomTheme) {
                            Text("Save & Sync")
                        }
                        Spacer(modifier = Modifier.width(8.dp))
                    },
                )
            },
        ) { paddingValues ->
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(paddingValues),
            ) {
                TabRow(selectedTabIndex = selectedSection.ordinal) {
                    ThemeStudioSection.entries.forEach { section ->
                        Tab(
                            selected = selectedSection == section,
                            onClick = { selectedSection = section },
                            text = { Text(section.title, maxLines = 1) },
                        )
                    }
                }

                BoxWithConstraints(
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f),
                ) {
                    val isWide = maxWidth >= 720.dp
                    if (isWide) {
                        Row(modifier = Modifier.fillMaxSize()) {
                            StudioControlsPane(
                                studioState = studioState,
                                workspaceState = workspaceState,
                                previewColors = previewColors,
                                selectedSection = selectedSection,
                                controller = controller,
                                onSelectSection = { selectedSection = it },
                                onSaveKeymapMode = { mode -> scope.launch { controller.saveKeymapMode(mode) } },
                                onSaveKeymapOverrides = { scope.launch { controller.saveKeymapOverrides() } },
                                onRefreshKeymapConfig = { scope.launch { controller.fetchRemoteKeymapConfig() } },
                                modifier = Modifier
                                    .weight(0.5f)
                                    .fillMaxHeight(),
                            )
                            VerticalDivider(color = previewColors.border)
                            StudioLivePreviewPane(
                                previewTheme = studioState.resolvedPreviewTheme,
                                previewColors = previewColors,
                                modifier = Modifier
                                    .weight(0.5f)
                                    .fillMaxHeight(),
                            )
                        }
                    } else {
                        Column(modifier = Modifier.fillMaxSize()) {
                            StudioControlsPane(
                                studioState = studioState,
                                workspaceState = workspaceState,
                                previewColors = previewColors,
                                selectedSection = selectedSection,
                                controller = controller,
                                onSelectSection = { selectedSection = it },
                                onSaveKeymapMode = { mode -> scope.launch { controller.saveKeymapMode(mode) } },
                                onSaveKeymapOverrides = { scope.launch { controller.saveKeymapOverrides() } },
                                onRefreshKeymapConfig = { scope.launch { controller.fetchRemoteKeymapConfig() } },
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .weight(0.58f),
                            )
                            HorizontalDivider(color = previewColors.border)
                            StudioLivePreviewPane(
                                previewTheme = studioState.resolvedPreviewTheme,
                                previewColors = previewColors,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .weight(0.42f),
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun StudioControlsPane(
    studioState: ThemeStudioUiState,
    workspaceState: TypicaWorkspaceState,
    previewColors: TypicaColors,
    selectedSection: ThemeStudioSection,
    controller: ThemeStudioController,
    onSelectSection: (ThemeStudioSection) -> Unit,
    onSaveKeymapMode: (FfiKeymapMode) -> Unit,
    onSaveKeymapOverrides: () -> Unit,
    onRefreshKeymapConfig: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(
        modifier = modifier
            .verticalScroll(rememberScrollState())
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        studioState.validationError?.let { error ->
            Surface(
                color = previewColors.error.copy(alpha = 0.14f),
                shape = RoundedCornerShape(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(
                    text = error,
                    color = previewColors.error,
                    style = MaterialTheme.typography.bodySmall,
                    modifier = Modifier.padding(10.dp),
                )
            }
        } ?: studioState.statusMessage?.let { status ->
            Surface(
                color = previewColors.success.copy(alpha = 0.14f),
                shape = RoundedCornerShape(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(
                    text = status,
                    color = previewColors.success,
                    style = MaterialTheme.typography.bodySmall,
                    modifier = Modifier.padding(10.dp),
                )
            }
        }

        when (selectedSection) {
            ThemeStudioSection.PRESETS -> PresetsSection(
                studioState = studioState,
                previewColors = previewColors,
                controller = controller,
                onEditPreset = { preset ->
                    controller.loadIntoDraft(preset)
                    onSelectSection(ThemeStudioSection.TYPOGRAPHY)
                },
            )
            ThemeStudioSection.TYPOGRAPHY -> TypographySection(
                draft = studioState.draft,
                previewColors = previewColors,
                controller = controller,
            )
            ThemeStudioSection.COLORS -> ColorsSection(
                draft = studioState.draft,
                previewColors = previewColors,
                controller = controller,
            )
            ThemeStudioSection.KEYMAP -> KeymapStudioSection(
                studioState = studioState,
                workspaceState = workspaceState,
                previewColors = previewColors,
                controller = controller,
                onSaveKeymapMode = onSaveKeymapMode,
                onSaveKeymapOverrides = onSaveKeymapOverrides,
                onRefreshKeymapConfig = onRefreshKeymapConfig,
            )
            ThemeStudioSection.JSON -> JsonSection(
                rawThemeJson = studioState.rawThemeJson,
                controller = controller,
            )
        }
    }
}

@Composable
private fun PresetsSection(
    studioState: ThemeStudioUiState,
    previewColors: TypicaColors,
    controller: ThemeStudioController,
    onEditPreset: (FfiResolvedTheme) -> Unit,
) {
    StudioGroupCard(title = "Keymap Mode", colors = previewColors) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            listOf(
                FfiKeymapMode.DEFAULT to "Default",
                FfiKeymapMode.VIM to "Vim",
                FfiKeymapMode.EMACS to "Emacs",
            ).forEach { (mode, label) ->
                FilterChip(
                    selected = studioState.keymapMode == mode,
                    onClick = { controller.setKeymapMode(mode) },
                    label = { Text(label) },
                )
            }
        }
    }

    StudioGroupCard(title = "Built-in Presets", colors = previewColors) {
        studioState.builtinPresets.forEach { preset ->
            PresetItemRow(
                preset = preset,
                isActive = studioState.resolvedPreviewTheme.id == preset.id,
                onUse = { controller.selectPreset(preset.id) },
                onEdit = { onEditPreset(preset) },
            )
        }
    }

    if (studioState.customThemes.isNotEmpty()) {
        StudioGroupCard(title = "Synced Custom Themes", colors = previewColors) {
            studioState.customThemes.forEach { custom ->
                PresetItemRow(
                    preset = custom,
                    isActive = studioState.resolvedPreviewTheme.id == custom.id,
                    onUse = { controller.selectPreset(custom.id) },
                    onEdit = { onEditPreset(custom) },
                )
            }
        }
    }

    StudioGroupCard(title = "Custom Theme Identity", colors = previewColors) {
        OutlinedTextField(
            value = studioState.draft.id,
            onValueChange = { nextId -> controller.updateDraft { it.copy(id = nextId) } },
            label = { Text("Theme Slug (e.g. solarized-warm)") },
            singleLine = true,
            modifier = Modifier.fillMaxWidth(),
        )
        OutlinedTextField(
            value = studioState.draft.name,
            onValueChange = { nextName -> controller.updateDraft { it.copy(name = nextName) } },
            label = { Text("Display Name") },
            singleLine = true,
            modifier = Modifier.fillMaxWidth(),
        )
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            FilterChip(
                selected = studioState.draft.appearance == FfiThemeAppearance.LIGHT,
                onClick = { controller.updateDraft { it.copy(appearance = FfiThemeAppearance.LIGHT) } },
                label = { Text("Light") },
            )
            FilterChip(
                selected = studioState.draft.appearance == FfiThemeAppearance.DARK,
                onClick = { controller.updateDraft { it.copy(appearance = FfiThemeAppearance.DARK) } },
                label = { Text("Dark") },
            )
        }
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text("Apply Live Preview to Workspace", style = MaterialTheme.typography.bodyMedium)
            Switch(
                checked = studioState.applyLiveToWorkspace,
                onCheckedChange = controller::setApplyLiveToWorkspace,
            )
        }
    }
}

@Composable
private fun PresetItemRow(
    preset: FfiResolvedTheme,
    isActive: Boolean,
    onUse: () -> Unit,
    onEdit: () -> Unit,
) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Box(
            modifier = Modifier
                .size(22.dp)
                .clip(CircleShape)
                .background(parseHexColor(preset.tokens.bgPrimary, Color.White))
                .border(2.dp, parseHexColor(preset.tokens.accent, Color.Blue), CircleShape),
        )
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = preset.name,
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = if (isActive) FontWeight.SemiBold else FontWeight.Normal,
            )
            Text(
                text = preset.id,
                style = MaterialTheme.typography.labelSmall,
            )
        }
        OutlinedButton(onClick = onEdit) {
            Text("Edit")
        }
        Button(onClick = onUse, enabled = !isActive) {
            Text(if (isActive) "Active" else "Use")
        }
    }
}

@Composable
private fun TypographySection(
    draft: CustomThemeDraft,
    previewColors: TypicaColors,
    controller: ThemeStudioController,
) {
    StudioGroupCard(title = "Font Stacks", colors = previewColors) {
        FontStackEditor(
            label = "Prose Font",
            value = draft.proseFont,
            recommendations = ThemeStudioController.RECOMMENDED_PROSE_FONTS,
            onValueChange = { next -> controller.updateDraft { it.copy(proseFont = next) } },
        )
        FontStackEditor(
            label = "UI Font",
            value = draft.uiFont,
            recommendations = ThemeStudioController.RECOMMENDED_UI_FONTS,
            onValueChange = { next -> controller.updateDraft { it.copy(uiFont = next) } },
        )
        FontStackEditor(
            label = "Monospace Font",
            value = draft.monoFont,
            recommendations = ThemeStudioController.RECOMMENDED_MONO_FONTS,
            onValueChange = { next -> controller.updateDraft { it.copy(monoFont = next) } },
        )
        FontStackEditor(
            label = "CJK Fallback Font",
            value = draft.cjkFallbackFont,
            recommendations = ThemeStudioController.RECOMMENDED_CJK_FONTS,
            onValueChange = { next -> controller.updateDraft { it.copy(cjkFallbackFont = next) } },
        )
    }

    StudioGroupCard(title = "Measure & Spacing Metrics", colors = previewColors) {
        MetricSliderRow(
            title = "Font Size",
            valueLabel = String.format(Locale.US, "%.1f sp", draft.fontSize),
            value = draft.fontSize.toFloat(),
            range = 10f..36f,
            onValueChange = { next ->
                val snapped = (next * 2f).roundToInt() / 2.0
                controller.updateDraft { it.copy(fontSize = snapped) }
            },
        )
        MetricSliderRow(
            title = "Line Height",
            valueLabel = String.format(Locale.US, "%.2fx", draft.lineHeightMultiple),
            value = draft.lineHeightMultiple.toFloat(),
            range = 1.0f..2.8f,
            onValueChange = { next ->
                val snapped = (next * 20f).roundToInt() / 20.0
                controller.updateDraft { it.copy(lineHeightMultiple = snapped) }
            },
        )
        MetricSliderRow(
            title = "Paragraph Spacing",
            valueLabel = String.format(Locale.US, "%.0f dp", draft.paragraphSpacing),
            value = draft.paragraphSpacing.toFloat(),
            range = 0f..40f,
            onValueChange = { next ->
                controller.updateDraft { it.copy(paragraphSpacing = next.roundToInt().toDouble()) }
            },
        )
        MetricSliderRow(
            title = "Letter Spacing",
            valueLabel = String.format(Locale.US, "%.2f sp", draft.letterSpacing),
            value = draft.letterSpacing.toFloat(),
            range = -1.5f..4.0f,
            onValueChange = { next ->
                val snapped = (next * 10f).roundToInt() / 10.0
                controller.updateDraft { it.copy(letterSpacing = snapped) }
            },
        )
        MetricSliderRow(
            title = "Readable Measure",
            valueLabel = "${draft.maxLineWidthChars} chars",
            value = draft.maxLineWidthChars.toFloat(),
            range = 36f..160f,
            onValueChange = { next ->
                val chars = ((next / 2f).roundToInt() * 2).coerceIn(20, 240).toUInt()
                controller.updateDraft { it.copy(maxLineWidthChars = chars) }
            },
        )
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text("CJK-Latin Auto Spacing", style = MaterialTheme.typography.bodyMedium)
            Switch(
                checked = draft.cjkLatinAutoSpacing,
                onCheckedChange = { enabled ->
                    controller.updateDraft { it.copy(cjkLatinAutoSpacing = enabled) }
                },
            )
        }
    }
}

@Composable
private fun FontStackEditor(
    label: String,
    value: String,
    recommendations: List<String>,
    onValueChange: (String) -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        OutlinedTextField(
            value = value,
            onValueChange = onValueChange,
            label = { Text(label) },
            singleLine = true,
            modifier = Modifier.fillMaxWidth(),
        )
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            recommendations.forEach { preset ->
                FilterChip(
                    selected = value == preset,
                    onClick = { onValueChange(preset) },
                    label = { Text(preset.substringBefore(","), maxLines = 1) },
                )
            }
        }
    }
}

@Composable
private fun MetricSliderRow(
    title: String,
    valueLabel: String,
    value: Float,
    range: ClosedFloatingPointRange<Float>,
    onValueChange: (Float) -> Unit,
) {
    Column {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(title, style = MaterialTheme.typography.bodyMedium)
            Text(valueLabel, style = MaterialTheme.typography.labelMedium)
        }
        Slider(
            value = value.coerceIn(range.start, range.endInclusive),
            onValueChange = onValueChange,
            valueRange = range,
        )
    }
}

@Composable
private fun ColorsSection(
    draft: CustomThemeDraft,
    previewColors: TypicaColors,
    controller: ThemeStudioController,
) {
    StudioGroupCard(title = "Semantic Surface & Ink Colors", colors = previewColors) {
        HexColorField("Primary Background", draft.semanticColors.bgPrimary) { v ->
            controller.updateDraft { it.copy(semanticColors = it.semanticColors.copy(bgPrimary = v)) }
        }
        HexColorField("Secondary Surface", draft.semanticColors.bgSecondary) { v ->
            controller.updateDraft { it.copy(semanticColors = it.semanticColors.copy(bgSecondary = v)) }
        }
        HexColorField("Elevated Card", draft.semanticColors.bgElevated) { v ->
            controller.updateDraft { it.copy(semanticColors = it.semanticColors.copy(bgElevated = v)) }
        }
        HexColorField("Selection Highlight", draft.semanticColors.bgSelection) { v ->
            controller.updateDraft { it.copy(semanticColors = it.semanticColors.copy(bgSelection = v)) }
        }
        HexColorField("Primary Ink", draft.semanticColors.fgPrimary) { v ->
            controller.updateDraft { it.copy(semanticColors = it.semanticColors.copy(fgPrimary = v)) }
        }
        HexColorField("Secondary Ink", draft.semanticColors.fgSecondary) { v ->
            controller.updateDraft { it.copy(semanticColors = it.semanticColors.copy(fgSecondary = v)) }
        }
        HexColorField("Accent", draft.semanticColors.accent) { v ->
            controller.updateDraft { it.copy(semanticColors = it.semanticColors.copy(accent = v)) }
        }
        HexColorField("Border", draft.semanticColors.border) { v ->
            controller.updateDraft { it.copy(semanticColors = it.semanticColors.copy(border = v)) }
        }
    }

    StudioGroupCard(title = "Syntax Highlight Colors", colors = previewColors) {
        HexColorField("Heading", draft.syntaxColors.heading) { v ->
            controller.updateDraft { it.copy(syntaxColors = it.syntaxColors.copy(heading = v)) }
        }
        HexColorField("Link", draft.syntaxColors.link) { v ->
            controller.updateDraft { it.copy(syntaxColors = it.syntaxColors.copy(link = v)) }
        }
        HexColorField("Code Text", draft.syntaxColors.code) { v ->
            controller.updateDraft { it.copy(syntaxColors = it.syntaxColors.copy(code = v)) }
        }
        HexColorField("Code Surface", draft.syntaxColors.codeBg) { v ->
            controller.updateDraft { it.copy(syntaxColors = it.syntaxColors.copy(codeBg = v)) }
        }
        HexColorField("Blockquote", draft.syntaxColors.blockquote) { v ->
            controller.updateDraft { it.copy(syntaxColors = it.syntaxColors.copy(blockquote = v)) }
        }
        HexColorField("Keyword", draft.syntaxColors.keyword) { v ->
            controller.updateDraft { it.copy(syntaxColors = it.syntaxColors.copy(keyword = v)) }
        }
        HexColorField("String", draft.syntaxColors.string) { v ->
            controller.updateDraft { it.copy(syntaxColors = it.syntaxColors.copy(string = v)) }
        }
    }
}

@Composable
private fun HexColorField(
    label: String,
    hexValue: String,
    onHexChange: (String) -> Unit,
) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Box(
            modifier = Modifier
                .size(26.dp)
                .clip(RoundedCornerShape(6.dp))
                .background(parseHexColor(hexValue, Color.Gray))
                .border(1.dp, Color.Gray.copy(alpha = 0.4f), RoundedCornerShape(6.dp)),
        )
        Text(label, style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f))
        OutlinedTextField(
            value = hexValue,
            onValueChange = onHexChange,
            singleLine = true,
            modifier = Modifier.width(136.dp),
        )
    }
}

@Composable
private fun JsonSection(
    rawThemeJson: String,
    controller: ThemeStudioController,
) {
    Text(
        text = "Declarative Theme JSON (theme-schema.json)",
        style = MaterialTheme.typography.labelMedium,
    )
    OutlinedTextField(
        value = rawThemeJson,
        onValueChange = controller::updateRawThemeJson,
        modifier = Modifier
            .fillMaxWidth()
            .height(260.dp),
        textStyle = TextStyle(fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace, fontSize = 12.sp),
    )
    Button(onClick = { controller.importCustomThemeJson(rawThemeJson) }) {
        Text("Validate & Apply JSON")
    }
}

@Composable
private fun StudioLivePreviewPane(
    previewTheme: FfiResolvedTheme,
    previewColors: TypicaColors,
    modifier: Modifier = Modifier,
) {
    val typo = previewTheme.toTypicaTypography()
    val mapper = remember { MarkdownDecorationMapper() }
    val annotated = remember(previewTheme) {
        mapper.toAnnotatedString(
            source = STUDIO_PREVIEW_SAMPLE,
            colors = previewColors,
            theme = previewTheme,
            selectionStart = 0,
            selectionEnd = 0,
        )
    }
    val maxMeasureDp = (typo.maxLineWidthChars * typo.fontSizeSp * 0.6f).dp

    Column(
        modifier = modifier
            .background(previewColors.bgPrimary)
            .verticalScroll(rememberScrollState()),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(previewColors.bgSecondary)
                .padding(horizontal = 14.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = "Live Preview",
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.SemiBold,
                color = previewColors.fgSecondary,
            )
            Text(
                text = "${typo.maxLineWidthChars} ch · ${if (typo.cjkLatinAutoSpacing) "CJK-Latin on" else "CJK-Latin off"}",
                style = MaterialTheme.typography.labelSmall,
                color = previewColors.fgMuted,
            )
        }
        HorizontalDivider(color = previewColors.border)

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .padding(16.dp),
        ) {
            Text(
                text = annotated,
                color = previewColors.fgPrimary,
                style = TextStyle(
                    fontFamily = typo.proseFontFamily,
                    fontSize = typo.fontSizeSp.sp,
                    lineHeight = (typo.fontSizeSp * typo.lineHeightMultiple).sp,
                    letterSpacing = typo.letterSpacingSp.sp,
                ),
                modifier = Modifier.widthIn(max = maxMeasureDp),
            )
        }

        HorizontalDivider(color = previewColors.border)
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(previewColors.bgElevated)
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = 14.dp, vertical = 10.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            SwatchBadge("Accent", previewColors.accent, previewColors.accentFg)
            SwatchBadge("Selection", previewColors.bgSelection, previewColors.fgPrimary)
            SwatchBadge("Success", previewColors.success, Color.White)
            SwatchBadge("Warning", previewColors.warning, Color.White)
            SwatchBadge("Error", previewColors.error, Color.White)
        }
    }
}

@Composable
private fun KeymapStudioSection(
    studioState: ThemeStudioUiState,
    workspaceState: TypicaWorkspaceState,
    previewColors: TypicaColors,
    controller: ThemeStudioController,
    onSaveKeymapMode: (FfiKeymapMode) -> Unit,
    onSaveKeymapOverrides: () -> Unit,
    onRefreshKeymapConfig: () -> Unit,
) {
    val ws by workspaceState.uiState.collectAsStateWithLifecycle()
    StudioGroupCard(title = "Preset Mode (keymap.mode)", colors = previewColors) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            listOf(
                FfiKeymapMode.DEFAULT to "Default",
                FfiKeymapMode.VIM to "Vim",
                FfiKeymapMode.EMACS to "Emacs",
            ).forEach { (mode, label) ->
                FilterChip(
                    selected = studioState.keymapMode == mode,
                    onClick = { onSaveKeymapMode(mode) },
                    enabled = !ws.isAppLocked && !ws.isSavingKeymapConfig,
                    label = { Text(label) },
                )
            }
        }
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = ws.keymapModeEntry?.let { "rev ${it.revision}" } ?: "local",
                style = MaterialTheme.typography.labelSmall,
                color = previewColors.fgMuted,
            )
            OutlinedButton(
                onClick = onRefreshKeymapConfig,
                enabled = !ws.isAppLocked && !ws.isLoadingKeymapConfig,
            ) {
                Text(if (ws.isLoadingKeymapConfig) "Loading..." else "Refresh Remote")
            }
        }
    }

    studioState.pendingRemoteKeymapOverrides?.let { pending ->
        StudioGroupCard(
            title = "Pending Remote Keymap Overrides (rev ${pending.revision})",
            colors = previewColors,
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(
                    imageVector = Icons.Default.Warning,
                    contentDescription = null,
                    tint = previewColors.warning,
                    modifier = Modifier.size(18.dp),
                )
                Text(
                    text = "This synced keymap update binds sensitive commands and is held until you approve it. Current active overrides remain in effect.",
                    style = MaterialTheme.typography.bodySmall,
                    color = previewColors.warning,
                )
            }
            if (pending.sensitiveCommands.isNotEmpty()) {
                Text(
                    text = "Sensitive commands: ${pending.sensitiveCommands.joinToString(", ")}",
                    style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                    color = previewColors.fgSecondary,
                )
            }
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                OutlinedButton(
                    onClick = { controller.dismissPendingRemoteKeymapOverrides() },
                    enabled = !ws.isAppLocked,
                    modifier = Modifier.weight(1f),
                ) {
                    Text("Dismiss")
                }
                Button(
                    onClick = { controller.approvePendingRemoteKeymapOverrides() },
                    enabled = !ws.isAppLocked,
                    modifier = Modifier.weight(1f),
                ) {
                    Text("Approve & Activate")
                }
            }
        }
    }

    StudioGroupCard(title = "Keymap Overrides JSON (keymap.overrides)", colors = previewColors) {
        OutlinedTextField(
            value = studioState.keymapOverridesDraft,
            onValueChange = controller::updateKeymapOverridesDraft,
            isError = !studioState.keymapOverridesIsValid,
            supportingText = studioState.keymapOverridesValidationError?.let { err ->
                { Text(text = err, color = previewColors.error) }
            },
            minLines = 6,
            maxLines = 14,
            modifier = Modifier.fillMaxWidth(),
        )
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            OutlinedButton(
                onClick = controller::resetKeymapOverridesDraftToDefault,
                enabled = !ws.isAppLocked && !ws.isSavingKeymapConfig,
                modifier = Modifier.weight(1f),
            ) {
                Text("Reset Template")
            }
            Button(
                onClick = onSaveKeymapOverrides,
                enabled = !ws.isAppLocked && !ws.isSavingKeymapConfig && studioState.keymapOverridesIsValid,
                modifier = Modifier.weight(1f),
            ) {
                Text(if (ws.isSavingKeymapConfig) "Saving..." else "Save Overrides")
            }
        }
        ws.keymapConfigConflict?.let { conflict ->
            Text(
                text = "Revision Conflict (409): $conflict",
                style = MaterialTheme.typography.bodySmall,
                color = previewColors.error,
            )
        }
    }
}

@Composable
private fun SwatchBadge(
    label: String,
    bg: Color,
    fg: Color,
) {
    Surface(
        color = bg,
        shape = RoundedCornerShape(6.dp),
    ) {
        Text(
            text = label,
            color = fg,
            style = MaterialTheme.typography.labelSmall,
            fontWeight = FontWeight.SemiBold,
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
        )
    }
}

@Composable
private fun StudioGroupCard(
    title: String,
    colors: TypicaColors,
    content: @Composable () -> Unit,
) {
    Surface(
        color = colors.bgElevated,
        shape = RoundedCornerShape(12.dp),
        modifier = Modifier
            .fillMaxWidth()
            .border(1.dp, colors.border, RoundedCornerShape(12.dp)),
    ) {
        Column(
            modifier = Modifier.padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text(
                text = title,
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                color = colors.fgPrimary,
            )
            content()
        }
    }
}

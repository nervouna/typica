package io.damao.typica.settings

import io.damao.typica.data.JsonValue
import io.damao.typica.data.TypicaJsonCodec
import io.damao.typica.data.TypicaRepository
import io.damao.typica.state.PendingRemoteKeymapOverrides
import io.damao.typica.state.TypicaWorkspaceState
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import uniffi.typica_ffi.FfiKeymapMode
import uniffi.typica_ffi.FfiResolvedTheme
import uniffi.typica_ffi.FfiSemanticColors
import uniffi.typica_ffi.FfiSyntaxColors
import uniffi.typica_ffi.FfiThemeAppearance
import uniffi.typica_ffi.builtinThemePresets

data class MutableSemanticColors(
    val bgPrimary: String,
    val bgSecondary: String,
    val bgElevated: String,
    val bgSelection: String,
    val bgCursorLine: String,
    val bgHover: String,
    val fgPrimary: String,
    val fgSecondary: String,
    val fgMuted: String,
    val accent: String,
    val accentFg: String,
    val border: String,
    val borderFocus: String,
    val success: String,
    val warning: String,
    val error: String,
    val info: String,
) {
    fun toJsonValue(): JsonValue.Object {
        return JsonValue.Object(
            linkedMapOf(
                "accent" to JsonValue.Str(accent),
                "accentFg" to JsonValue.Str(accentFg),
                "bgCursorLine" to JsonValue.Str(bgCursorLine),
                "bgElevated" to JsonValue.Str(bgElevated),
                "bgHover" to JsonValue.Str(bgHover),
                "bgPrimary" to JsonValue.Str(bgPrimary),
                "bgSecondary" to JsonValue.Str(bgSecondary),
                "bgSelection" to JsonValue.Str(bgSelection),
                "border" to JsonValue.Str(border),
                "borderFocus" to JsonValue.Str(borderFocus),
                "error" to JsonValue.Str(error),
                "fgMuted" to JsonValue.Str(fgMuted),
                "fgPrimary" to JsonValue.Str(fgPrimary),
                "fgSecondary" to JsonValue.Str(fgSecondary),
                "info" to JsonValue.Str(info),
                "success" to JsonValue.Str(success),
                "warning" to JsonValue.Str(warning),
            )
        )
    }

    companion object {
        fun fromFfi(c: FfiSemanticColors): MutableSemanticColors {
            return MutableSemanticColors(
                bgPrimary = c.bgPrimary,
                bgSecondary = c.bgSecondary,
                bgElevated = c.bgElevated,
                bgSelection = c.bgSelection,
                bgCursorLine = c.bgCursorLine,
                bgHover = c.bgHover,
                fgPrimary = c.fgPrimary,
                fgSecondary = c.fgSecondary,
                fgMuted = c.fgMuted,
                accent = c.accent,
                accentFg = c.accentFg,
                border = c.border,
                borderFocus = c.borderFocus,
                success = c.success,
                warning = c.warning,
                error = c.error,
                info = c.info,
            )
        }
    }
}

data class MutableSyntaxColors(
    val heading: String,
    val link: String,
    val code: String,
    val codeBg: String,
    val blockquote: String,
    val keyword: String,
    val string: String,
    val number: String,
    val comment: String,
    val typeName: String,
    val function: String,
    val operator: String,
    val tag: String,
    val attribute: String,
) {
    fun toJsonValue(): JsonValue.Object {
        return JsonValue.Object(
            linkedMapOf(
                "attribute" to JsonValue.Str(attribute),
                "blockquote" to JsonValue.Str(blockquote),
                "code" to JsonValue.Str(code),
                "codeBg" to JsonValue.Str(codeBg),
                "comment" to JsonValue.Str(comment),
                "function" to JsonValue.Str(function),
                "heading" to JsonValue.Str(heading),
                "keyword" to JsonValue.Str(keyword),
                "link" to JsonValue.Str(link),
                "number" to JsonValue.Str(number),
                "operator" to JsonValue.Str(operator),
                "string" to JsonValue.Str(string),
                "tag" to JsonValue.Str(tag),
                "typeName" to JsonValue.Str(typeName),
            )
        )
    }

    companion object {
        fun fromFfi(c: FfiSyntaxColors): MutableSyntaxColors {
            return MutableSyntaxColors(
                heading = c.heading,
                link = c.link,
                code = c.code,
                codeBg = c.codeBg,
                blockquote = c.blockquote,
                keyword = c.keyword,
                string = c.string,
                number = c.number,
                comment = c.comment,
                typeName = c.typeName,
                function = c.function,
                operator = c.operator,
                tag = c.tag,
                attribute = c.attribute,
            )
        }
    }
}

data class CustomThemeDraft(
    val id: String,
    val name: String,
    val appearance: FfiThemeAppearance,
    val base: String?,
    val proseFont: String,
    val uiFont: String,
    val monoFont: String,
    val cjkFallbackFont: String,
    val fontSize: Double,
    val lineHeightMultiple: Double,
    val paragraphSpacing: Double,
    val letterSpacing: Double,
    val maxLineWidthChars: UInt,
    val cjkLatinAutoSpacing: Boolean,
    val semanticColors: MutableSemanticColors,
    val syntaxColors: MutableSyntaxColors,
) {
    fun toThemeInputJson(pretty: Boolean = true): String {
        val entries = linkedMapOf<String, JsonValue>(
            "appearance" to JsonValue.Str(if (appearance == FfiThemeAppearance.DARK) "dark" else "light"),
        )
        if (!base.isNullOrBlank()) {
            entries["base"] = JsonValue.Str(base.trim())
        }
        entries["colors"] = JsonValue.Object(
            linkedMapOf(
                "semantic" to semanticColors.toJsonValue(),
                "syntax" to syntaxColors.toJsonValue(),
            )
        )
        entries["id"] = JsonValue.Str(id.trim())
        entries["name"] = JsonValue.Str(name.trim())
        entries["typography"] = JsonValue.Object(
            linkedMapOf(
                "cjkFallbackFont" to JsonValue.Str(cjkFallbackFont),
                "cjkLatinAutoSpacing" to JsonValue.Bool(cjkLatinAutoSpacing),
                "fontSize" to JsonValue.Num(fontSize.toString()),
                "letterSpacing" to JsonValue.Num(letterSpacing.toString()),
                "lineHeightMultiple" to JsonValue.Num(lineHeightMultiple.toString()),
                "maxLineWidthChars" to JsonValue.Num(maxLineWidthChars.toString()),
                "monoFont" to JsonValue.Str(monoFont),
                "paragraphSpacing" to JsonValue.Num(paragraphSpacing.toString()),
                "proseFont" to JsonValue.Str(proseFont),
                "uiFont" to JsonValue.Str(uiFont),
            )
        )
        entries["version"] = JsonValue.Num("1")
        return TypicaJsonCodec.encode(JsonValue.Object(entries), pretty = pretty)
    }

    companion object {
        fun fromTheme(
            theme: FfiResolvedTheme,
            customId: String? = null,
            customName: String? = null,
            basePreset: String? = null,
        ): CustomThemeDraft {
            val isBuiltin = theme.id in TypicaRepository.BUILTIN_THEME_IDS
            val resolvedId = customId ?: if (isBuiltin) "${theme.id}-custom" else theme.id
            val resolvedName = customName ?: if (isBuiltin) "${theme.name} Custom" else theme.name
            val resolvedBase = basePreset ?: if (isBuiltin) theme.id else null
            return CustomThemeDraft(
                id = resolvedId,
                name = resolvedName,
                appearance = theme.appearance,
                base = resolvedBase,
                proseFont = theme.typography.proseFont,
                uiFont = theme.typography.uiFont,
                monoFont = theme.typography.monoFont,
                cjkFallbackFont = theme.typography.cjkFallbackFont,
                fontSize = theme.typography.fontSize,
                lineHeightMultiple = theme.typography.lineHeightMultiple,
                paragraphSpacing = theme.typography.paragraphSpacing,
                letterSpacing = theme.typography.letterSpacing,
                maxLineWidthChars = theme.typography.maxLineWidthChars,
                cjkLatinAutoSpacing = theme.typography.cjkLatinAutoSpacing,
                semanticColors = MutableSemanticColors.fromFfi(theme.tokens),
                syntaxColors = MutableSyntaxColors.fromFfi(theme.syntax),
            )
        }
    }
}

data class ThemeStudioUiState(
    val builtinPresets: List<FfiResolvedTheme>,
    val customThemes: List<FfiResolvedTheme>,
    val draft: CustomThemeDraft,
    val resolvedPreviewTheme: FfiResolvedTheme,
    val rawThemeJson: String,
    val validationError: String? = null,
    val statusMessage: String? = null,
    val applyLiveToWorkspace: Boolean = true,
    val keymapMode: FfiKeymapMode = FfiKeymapMode.DEFAULT,
    val keymapOverridesDraft: String = ThemeStudioController.DEFAULT_KEYMAP_OVERRIDES_TEMPLATE,
    val keymapOverridesValidationError: String? = null,
    val keymapOverridesIsValid: Boolean = true,
    val isKeymapOverridesDirty: Boolean = false,
    val pendingRemoteKeymapOverrides: PendingRemoteKeymapOverrides? = null,
)

class ThemeStudioController(
    private val workspaceState: TypicaWorkspaceState,
) {
    companion object {
        const val DEFAULT_KEYMAP_OVERRIDES_TEMPLATE =
            "{\n" +
                "  \"version\": 1,\n" +
                "  \"imeAutoSwitch\": true,\n" +
                "  \"disabled\": [],\n" +
                "  \"global\": [],\n" +
                "  \"presets\": {\n" +
                "    \"default\": { \"bindings\": [] },\n" +
                "    \"vim\": { \"normal\": [] },\n" +
                "    \"emacs\": { \"bindings\": [] }\n" +
                "  }\n" +
                "}"

        val RECOMMENDED_PROSE_FONTS = listOf(
            "New York, Charter, Georgia, serif",
            "Charter, Georgia, serif",
            "Noto Serif, Georgia, serif",
            "Roboto, Inter, sans-serif",
            "Noto Serif CJK SC, Georgia, serif",
        )
        val RECOMMENDED_UI_FONTS = listOf(
            "Roboto, Inter, sans-serif",
            "-apple-system, BlinkMacSystemFont, Inter, sans-serif",
            "Inter, Roboto, sans-serif",
        )
        val RECOMMENDED_MONO_FONTS = listOf(
            "JetBrains Mono, Roboto Mono, monospace",
            "Roboto Mono, monospace",
            "SF Mono, Menlo, monospace",
        )
        val RECOMMENDED_CJK_FONTS = listOf(
            "Noto Sans CJK SC, PingFang SC, sans-serif",
            "Noto Serif CJK SC, Songti SC, serif",
            "PingFang SC, Hiragino Sans, Noto Sans CJK SC, sans-serif",
        )
    }

    private val _state = MutableStateFlow(buildInitialState())
    val state: StateFlow<ThemeStudioUiState> = _state.asStateFlow()
    private var lastSyncedKeymapOverridesDraft: String = _state.value.keymapOverridesDraft

    private fun buildInitialState(): ThemeStudioUiState {
        val ws = workspaceState.uiState.value
        val presets = ws.themePresets.ifEmpty { builtinThemePresets() }
        val active = ws.activeTheme ?: presets.first()
        val initialDraft = CustomThemeDraft.fromTheme(active)
        val initialJson = runCatching { initialDraft.toThemeInputJson() }.getOrDefault("{}")
        val overridesDraft = formatOverridesJson(ws.keymapOverridesJson) ?: DEFAULT_KEYMAP_OVERRIDES_TEMPLATE
        val overridesErr = workspaceState.validateKeymapOverridesJson(overridesDraft.trim().ifEmpty { "{\"version\":1}" })
        return ThemeStudioUiState(
            builtinPresets = presets,
            customThemes = ws.customThemes,
            draft = initialDraft,
            resolvedPreviewTheme = active,
            rawThemeJson = initialJson,
            keymapMode = ws.keymapMode,
            keymapOverridesDraft = overridesDraft,
            keymapOverridesValidationError = overridesErr,
            keymapOverridesIsValid = overridesErr == null,
            pendingRemoteKeymapOverrides = ws.pendingRemoteKeymapOverrides,
        )
    }

    fun reloadCustomThemes() {
        val custom = workspaceState.uiState.value.customThemes
        _state.update { it.copy(customThemes = custom) }
    }

    fun selectPreset(id: String) {
        try {
            workspaceState.selectTheme(id)
            val resolved = workspaceState.uiState.value.activeTheme ?: _state.value.resolvedPreviewTheme
            val nextDraft = CustomThemeDraft.fromTheme(resolved)
            val nextJson = runCatching { nextDraft.toThemeInputJson() }.getOrDefault(_state.value.rawThemeJson)
            _state.update {
                it.copy(
                    draft = nextDraft,
                    resolvedPreviewTheme = resolved,
                    rawThemeJson = nextJson,
                    validationError = null,
                    statusMessage = "Activated theme ${resolved.name}",
                )
            }
        } catch (err: Throwable) {
            _state.update { it.copy(validationError = err.message ?: "Failed to activate theme") }
        }
    }

    fun loadIntoDraft(theme: FfiResolvedTheme) {
        val nextDraft = CustomThemeDraft.fromTheme(theme)
        _state.update { it.copy(draft = nextDraft, statusMessage = null) }
        refreshLivePreview()
    }

    fun updateDraft(transform: (CustomThemeDraft) -> CustomThemeDraft) {
        _state.update { it.copy(draft = transform(it.draft), statusMessage = null) }
        refreshLivePreview()
    }

    fun updateRawThemeJson(json: String) {
        _state.update { it.copy(rawThemeJson = json) }
    }

    fun setApplyLiveToWorkspace(enabled: Boolean) {
        _state.update { it.copy(applyLiveToWorkspace = enabled) }
        if (enabled) {
            workspaceState.previewTheme(_state.value.resolvedPreviewTheme)
        }
    }

    fun refreshLivePreview() {
        val current = _state.value
        try {
            val json = current.draft.toThemeInputJson()
            val resolved = workspaceState.resolveCustomThemeJson(json)
            _state.update {
                it.copy(
                    rawThemeJson = json,
                    resolvedPreviewTheme = resolved,
                    validationError = null,
                )
            }
            if (current.applyLiveToWorkspace) {
                workspaceState.previewTheme(resolved)
            }
        } catch (err: Throwable) {
            _state.update {
                it.copy(
                    validationError = err.message ?: "Invalid theme configuration",
                )
            }
        }
    }

    fun importCustomThemeJson(json: String) {
        _state.update { it.copy(rawThemeJson = json) }
        try {
            val resolved = workspaceState.resolveCustomThemeJson(json)
            val nextDraft = CustomThemeDraft.fromTheme(
                theme = resolved,
                customId = resolved.id,
                customName = resolved.name,
                basePreset = null,
            )
            _state.update {
                it.copy(
                    draft = nextDraft,
                    resolvedPreviewTheme = resolved,
                    validationError = null,
                    statusMessage = "Loaded custom theme JSON for ${resolved.id}",
                )
            }
            if (_state.value.applyLiveToWorkspace) {
                workspaceState.previewTheme(resolved)
            }
        } catch (err: Throwable) {
            _state.update {
                it.copy(validationError = err.message ?: "Invalid theme JSON")
            }
        }
    }

    fun saveAndApplyCustomTheme() {
        val current = _state.value
        val candidateSlug = current.draft.id.trim()
        val effectiveSlug = if (candidateSlug in TypicaRepository.BUILTIN_THEME_IDS) {
            "$candidateSlug-custom"
        } else {
            candidateSlug
        }
        val effectiveDraft = current.draft.copy(id = effectiveSlug)
        try {
            val compactJson = effectiveDraft.toThemeInputJson(pretty = false)
            val prettyJson = effectiveDraft.toThemeInputJson(pretty = true)
            val saved = workspaceState.saveCustomTheme(
                id = effectiveSlug,
                json = compactJson,
                activate = true,
            )
            val updatedCustomThemes = workspaceState.uiState.value.customThemes
            _state.update {
                it.copy(
                    draft = effectiveDraft,
                    customThemes = updatedCustomThemes,
                    resolvedPreviewTheme = saved,
                    rawThemeJson = prettyJson,
                    validationError = null,
                    statusMessage = "Saved & synced ${saved.name} (${saved.id})",
                )
            }
        } catch (err: Throwable) {
            _state.update {
                it.copy(validationError = err.message ?: "Failed to save custom theme")
            }
        }
    }

    fun setKeymapMode(mode: FfiKeymapMode) {
        workspaceState.setKeymapMode(mode)
        _state.update {
            it.copy(
                keymapMode = mode,
                statusMessage = "Keymap mode set to ${mode.name.lowercase()}",
            )
        }
    }

    fun updateKeymapOverridesDraft(json: String) {
        val candidate = json.trim().ifEmpty { "{\"version\":1}" }
        val err = workspaceState.validateKeymapOverridesJson(candidate)
        _state.update {
            it.copy(
                keymapOverridesDraft = json,
                keymapOverridesValidationError = err,
                keymapOverridesIsValid = err == null,
                isKeymapOverridesDirty = json != lastSyncedKeymapOverridesDraft,
                statusMessage = null,
            )
        }
    }

    fun validateKeymapOverridesDraft(): Boolean {
        val candidate = _state.value.keymapOverridesDraft.trim().ifEmpty { "{\"version\":1}" }
        val err = workspaceState.validateKeymapOverridesJson(candidate)
        _state.update {
            it.copy(
                keymapOverridesValidationError = err,
                keymapOverridesIsValid = err == null,
            )
        }
        return err == null
    }

    fun resetKeymapOverridesDraftToDefault() {
        val err = workspaceState.validateKeymapOverridesJson(DEFAULT_KEYMAP_OVERRIDES_TEMPLATE)
        _state.update {
            it.copy(
                keymapOverridesDraft = DEFAULT_KEYMAP_OVERRIDES_TEMPLATE,
                keymapOverridesValidationError = err,
                keymapOverridesIsValid = err == null,
                isKeymapOverridesDirty = DEFAULT_KEYMAP_OVERRIDES_TEMPLATE != lastSyncedKeymapOverridesDraft,
                statusMessage = "Reset keymap overrides draft to default template",
            )
        }
    }

    fun syncKeymapModeFromState() {
        val ws = workspaceState.uiState.value
        _state.update {
            it.copy(
                keymapMode = ws.keymapMode,
                pendingRemoteKeymapOverrides = ws.pendingRemoteKeymapOverrides,
            )
        }
    }

    fun refreshKeymapFromState(forceOverwriteOverrides: Boolean = false) {
        val ws = workspaceState.uiState.value
        val current = _state.value
        if (!forceOverwriteOverrides && current.isKeymapOverridesDirty) {
            _state.update {
                it.copy(
                    keymapMode = ws.keymapMode,
                    pendingRemoteKeymapOverrides = ws.pendingRemoteKeymapOverrides,
                )
            }
            return
        }
        val nextDraft = formatOverridesJson(ws.keymapOverridesJson) ?: if (ws.keymapOverridesJson == null) {
            DEFAULT_KEYMAP_OVERRIDES_TEMPLATE
        } else {
            current.keymapOverridesDraft
        }
        lastSyncedKeymapOverridesDraft = nextDraft
        val err = workspaceState.validateKeymapOverridesJson(nextDraft.trim().ifEmpty { "{\"version\":1}" })
        _state.update {
            it.copy(
                keymapMode = ws.keymapMode,
                keymapOverridesDraft = nextDraft,
                keymapOverridesValidationError = err,
                keymapOverridesIsValid = err == null,
                isKeymapOverridesDirty = false,
                pendingRemoteKeymapOverrides = ws.pendingRemoteKeymapOverrides,
            )
        }
    }

    fun approvePendingRemoteKeymapOverrides(): Boolean {
        val approved = workspaceState.approvePendingRemoteKeymapOverrides()
        val ws = workspaceState.uiState.value
        if (approved != null) {
            refreshKeymapFromState(forceOverwriteOverrides = true)
            _state.update {
                it.copy(
                    pendingRemoteKeymapOverrides = ws.pendingRemoteKeymapOverrides,
                    validationError = null,
                    statusMessage = ws.keymapConfigStatusMessage
                        ?: "Approved remote keymap.overrides (rev ${approved.revision}).",
                )
            }
            return true
        }
        if (ws.keymapConfigError != null) {
            _state.update { it.copy(validationError = ws.keymapConfigError) }
        }
        return false
    }

    fun dismissPendingRemoteKeymapOverrides(): Boolean {
        val dismissed = workspaceState.dismissPendingRemoteKeymapOverrides()
        val ws = workspaceState.uiState.value
        refreshKeymapFromState()
        return if (dismissed != null) {
            _state.update {
                it.copy(
                    pendingRemoteKeymapOverrides = ws.pendingRemoteKeymapOverrides,
                    validationError = null,
                    statusMessage = ws.keymapConfigStatusMessage
                        ?: "Dismissed remote keymap.overrides (rev ${dismissed.revision}); keeping previous overrides.",
                )
            }
            true
        } else {
            false
        }
    }

    suspend fun fetchRemoteKeymapConfig() {
        workspaceState.fetchRemoteKeymapConfigNow()
        refreshKeymapFromState(forceOverwriteOverrides = true)
        val ws = workspaceState.uiState.value
        _state.update {
            it.copy(
                validationError = ws.keymapConfigError,
                statusMessage = if (ws.keymapConfigError == null) ws.keymapConfigStatusMessage else it.statusMessage,
            )
        }
    }

    suspend fun saveKeymapMode(mode: FfiKeymapMode) {
        val saved = workspaceState.saveKeymapModeNow(mode)
        val ws = workspaceState.uiState.value
        _state.update {
            it.copy(
                keymapMode = saved ?: ws.keymapMode,
                validationError = ws.keymapConfigError,
                statusMessage = if (saved != null) {
                    ws.keymapConfigStatusMessage ?: "Keymap mode set to ${saved.name.lowercase()}"
                } else {
                    it.statusMessage
                },
            )
        }
    }

    suspend fun saveKeymapOverrides(): Boolean {
        if (!validateKeymapOverridesDraft()) {
            _state.update { it.copy(validationError = it.keymapOverridesValidationError) }
            return false
        }
        val saved = workspaceState.saveKeymapOverridesNow(_state.value.keymapOverridesDraft)
        val ws = workspaceState.uiState.value
        return if (saved != null && ws.keymapConfigError == null) {
            refreshKeymapFromState(forceOverwriteOverrides = true)
            _state.update {
                it.copy(
                    validationError = null,
                    statusMessage = ws.keymapConfigStatusMessage ?: "Saved keymap.overrides",
                )
            }
            true
        } else {
            _state.update {
                it.copy(
                    keymapMode = ws.keymapMode,
                    validationError = ws.keymapConfigError,
                )
            }
            false
        }
    }

    private fun formatOverridesJson(raw: String?): String? {
        val trimmed = raw?.trim()?.takeIf { it.isNotEmpty() && it != "null" } ?: return null
        val parsed = runCatching { TypicaJsonCodec.parse(trimmed) }.getOrNull() ?: return trimmed
        return TypicaJsonCodec.encode(parsed, pretty = true)
    }

    fun resetDraftToActiveTheme() {
        val active = workspaceState.uiState.value.activeTheme ?: _state.value.builtinPresets.first()
        val nextDraft = CustomThemeDraft.fromTheme(active)
        _state.update {
            it.copy(
                draft = nextDraft,
                statusMessage = "Reset draft to ${active.name}",
            )
        }
        refreshLivePreview()
    }
}

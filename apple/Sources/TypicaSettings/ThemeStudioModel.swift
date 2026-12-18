import Foundation
import Observation
import TypicaCore

public struct MutableSemanticColors: Codable, Hashable, Sendable {
    public var bgPrimary: String
    public var bgSecondary: String
    public var bgElevated: String
    public var bgSelection: String
    public var bgCursorLine: String
    public var bgHover: String
    public var fgPrimary: String
    public var fgSecondary: String
    public var fgMuted: String
    public var accent: String
    public var accentFg: String
    public var border: String
    public var borderFocus: String
    public var success: String
    public var warning: String
    public var error: String
    public var info: String

    public init(from semantic: WorkspaceSemanticColors) {
        self.bgPrimary = semantic.bgPrimary
        self.bgSecondary = semantic.bgSecondary
        self.bgElevated = semantic.bgElevated
        self.bgSelection = semantic.bgSelection
        self.bgCursorLine = semantic.bgCursorLine
        self.bgHover = semantic.bgHover
        self.fgPrimary = semantic.fgPrimary
        self.fgSecondary = semantic.fgSecondary
        self.fgMuted = semantic.fgMuted
        self.accent = semantic.accent
        self.accentFg = semantic.accentFg
        self.border = semantic.border
        self.borderFocus = semantic.borderFocus
        self.success = semantic.success
        self.warning = semantic.warning
        self.error = semantic.error
        self.info = semantic.info
    }
}

public struct MutableSyntaxColors: Codable, Hashable, Sendable {
    public var heading: String
    public var link: String
    public var code: String
    public var codeBg: String
    public var blockquote: String
    public var keyword: String
    public var string: String
    public var number: String
    public var comment: String
    public var typeName: String
    public var function: String
    public var `operator`: String
    public var tag: String
    public var attribute: String

    public init(from syntax: WorkspaceSyntaxColors) {
        self.heading = syntax.heading
        self.link = syntax.link
        self.code = syntax.code
        self.codeBg = syntax.codeBg
        self.blockquote = syntax.blockquote
        self.keyword = syntax.keyword
        self.string = syntax.string
        self.number = syntax.number
        self.comment = syntax.comment
        self.typeName = syntax.typeName
        self.function = syntax.function
        self.`operator` = syntax.`operator`
        self.tag = syntax.tag
        self.attribute = syntax.attribute
    }
}

private struct ThemeInputPayload: Codable {
    struct ColorsPayload: Codable {
        let semantic: MutableSemanticColors
        let syntax: MutableSyntaxColors
    }

    struct TypographyPayload: Codable {
        let proseFont: String
        let uiFont: String
        let monoFont: String
        let cjkFallbackFont: String
        let fontSize: Double
        let lineHeightMultiple: Double
        let paragraphSpacing: Double
        let letterSpacing: Double
        let maxLineWidthChars: UInt32
        let cjkLatinAutoSpacing: Bool
    }

    let version: Int
    let id: String
    let name: String
    let appearance: String
    let base: String?
    let colors: ColorsPayload
    let typography: TypographyPayload
}

public struct CustomThemeDraft: Hashable, Sendable {
    public var id: String
    public var name: String
    public var appearance: ThemeAppearance
    public var base: String?
    public var proseFont: String
    public var uiFont: String
    public var monoFont: String
    public var cjkFallbackFont: String
    public var fontSize: Double
    public var lineHeightMultiple: Double
    public var paragraphSpacing: Double
    public var letterSpacing: Double
    public var maxLineWidthChars: UInt32
    public var cjkLatinAutoSpacing: Bool
    public var semanticColors: MutableSemanticColors
    public var syntaxColors: MutableSyntaxColors

    public init(
        from theme: WorkspaceTheme,
        customID: String? = nil,
        customName: String? = nil,
        basePreset: String? = nil
    ) {
        let resolvedID = customID ?? (
            TypicaWorkspaceBridge.builtinThemeIDs.contains(theme.id)
                ? "\(theme.id)-custom"
                : theme.id
        )
        let resolvedName = customName ?? (
            TypicaWorkspaceBridge.builtinThemeIDs.contains(theme.id)
                ? "\(theme.name) Custom"
                : theme.name
        )
        self.id = resolvedID
        self.name = resolvedName
        self.appearance = theme.appearance
        self.base = basePreset ?? (
            TypicaWorkspaceBridge.builtinThemeIDs.contains(theme.id) ? theme.id : nil
        )
        self.proseFont = theme.typography.proseFont
        self.uiFont = theme.typography.uiFont
        self.monoFont = theme.typography.monoFont
        self.cjkFallbackFont = theme.typography.cjkFallbackFont
        self.fontSize = theme.typography.fontSize
        self.lineHeightMultiple = theme.typography.lineHeightMultiple
        self.paragraphSpacing = theme.typography.paragraphSpacing
        self.letterSpacing = theme.typography.letterSpacing
        self.maxLineWidthChars = theme.typography.maxLineWidthChars
        self.cjkLatinAutoSpacing = theme.typography.cjkLatinAutoSpacing
        self.semanticColors = MutableSemanticColors(from: theme.tokens)
        self.syntaxColors = MutableSyntaxColors(from: theme.syntax)
    }

    public func toThemeInputJSON() throws -> String {
        let payload = ThemeInputPayload(
            version: 1,
            id: id.trimmingCharacters(in: .whitespacesAndNewlines),
            name: name.trimmingCharacters(in: .whitespacesAndNewlines),
            appearance: appearance.rawValue,
            base: base,
            colors: ThemeInputPayload.ColorsPayload(
                semantic: semanticColors,
                syntax: syntaxColors
            ),
            typography: ThemeInputPayload.TypographyPayload(
                proseFont: proseFont,
                uiFont: uiFont,
                monoFont: monoFont,
                cjkFallbackFont: cjkFallbackFont,
                fontSize: fontSize,
                lineHeightMultiple: lineHeightMultiple,
                paragraphSpacing: paragraphSpacing,
                letterSpacing: letterSpacing,
                maxLineWidthChars: maxLineWidthChars,
                cjkLatinAutoSpacing: cjkLatinAutoSpacing
            )
        )
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        let data = try encoder.encode(payload)
        return String(data: data, encoding: .utf8) ?? "{}"
    }
}

@MainActor
@Observable
public final class ThemeStudioViewModel {
    public static let recommendedProseFonts: [String] = [
        "New York, Charter, Georgia, serif",
        "Charter, Georgia, serif",
        "Georgia, Times New Roman, serif",
        "-apple-system, BlinkMacSystemFont, Inter, sans-serif",
        "Hiragino Mincho ProN, Georgia, serif",
    ]

    public static let recommendedUIFonts: [String] = [
        "-apple-system, BlinkMacSystemFont, Inter, sans-serif",
        "SF Pro Text, -apple-system, sans-serif",
        "Inter, -apple-system, sans-serif",
    ]

    public static let recommendedMonoFonts: [String] = [
        "JetBrains Mono, SF Mono, Menlo, monospace",
        "SF Mono, Menlo, monospace",
        "Menlo, Monaco, monospace",
    ]

    public static let recommendedCJKFonts: [String] = [
        "PingFang SC, Hiragino Sans, Noto Sans CJK SC, sans-serif",
        "Hiragino Sans, PingFang SC, sans-serif",
        "Songti SC, Hiragino Mincho ProN, serif",
        "Noto Sans CJK SC, PingFang SC, sans-serif",
    ]

    public static let defaultKeymapOverridesTemplate: String = """
    {
      "version": 1,
      "imeAutoSwitch": true,
      "disabled": [],
      "global": [],
      "presets": {
        "default": { "bindings": [] },
        "vim": { "normal": [] },
        "emacs": { "bindings": [] }
      }
    }
    """

    public let store: TypicaWorkspaceStore
    public let builtinPresets: [WorkspaceTheme]
    public private(set) var customThemes: [WorkspaceTheme] = []
    public var draft: CustomThemeDraft
    public private(set) var resolvedPreviewTheme: WorkspaceTheme
    public var rawThemeJson: String = ""
    public var validationError: String?
    public var statusMessage: String?
    public var applyLiveToWorkspace: Bool = true
    public var keymapMode: KeymapMode
    public var keymapOverridesDraft: String
    public var keymapOverridesValidationError: String?
    public var keymapOverridesIsValid: Bool = true

    public init(store: TypicaWorkspaceStore) {
        self.store = store
        self.builtinPresets = TypicaWorkspaceBridge.builtinThemes()
        let active = store.activeTheme
        self.draft = CustomThemeDraft(from: active)
        self.resolvedPreviewTheme = active
        self.keymapMode = store.keymapMode
        self.keymapOverridesDraft = Self.formattedKeymapOverrides(store.keymapOverridesJson) ?? Self.defaultKeymapOverridesTemplate
        reloadCustomThemes()
        if let json = try? draft.toThemeInputJSON() {
            self.rawThemeJson = json
        }
        _ = validateKeymapOverridesDraft()
    }

    public func reloadCustomThemes() {
        customThemes = (try? store.bridge.loadCustomThemes()) ?? []
    }

    public func selectPreset(id: String) throws {
        try store.selectThemePreset(id: id)
        let resolved = store.activeTheme
        draft = CustomThemeDraft(from: resolved)
        resolvedPreviewTheme = resolved
        validationError = nil
        statusMessage = "Activated theme \(resolved.name)"
        rawThemeJson = (try? draft.toThemeInputJSON()) ?? rawThemeJson
    }

    public func loadIntoDraft(theme: WorkspaceTheme) {
        draft = CustomThemeDraft(from: theme)
        refreshLivePreview()
    }

    public func refreshLivePreview() {
        do {
            let json = try draft.toThemeInputJSON()
            rawThemeJson = json
            let resolved = try TypicaWorkspaceBridge.resolveCustomTheme(json: json)
            resolvedPreviewTheme = resolved
            validationError = nil
            if applyLiveToWorkspace {
                store.previewTheme(resolved)
            }
        } catch {
            validationError = error.localizedDescription
        }
    }

    public func importCustomThemeJSON(_ json: String) throws {
        rawThemeJson = json
        let resolved = try TypicaWorkspaceBridge.resolveCustomTheme(json: json)
        draft = CustomThemeDraft(
            from: resolved,
            customID: resolved.id,
            customName: resolved.name,
            basePreset: nil
        )
        resolvedPreviewTheme = resolved
        validationError = nil
        if applyLiveToWorkspace {
            store.previewTheme(resolved)
        }
        statusMessage = "Loaded custom theme JSON for \(resolved.id)"
    }

    public func saveAndApplyCustomTheme() throws {
        let candidateSlug = draft.id.trimmingCharacters(in: .whitespacesAndNewlines)
        if TypicaWorkspaceBridge.builtinThemeIDs.contains(candidateSlug) {
            draft.id = "\(candidateSlug)-custom"
        }
        let json = try draft.toThemeInputJSON()
        rawThemeJson = json
        let saved = try store.saveCustomTheme(id: draft.id, json: json, activate: true)
        resolvedPreviewTheme = saved
        validationError = nil
        reloadCustomThemes()
        statusMessage = "Saved & synced \(saved.name) (\(saved.id))"
    }

    public func setKeymapMode(_ mode: KeymapMode) throws {
        try store.setKeymapMode(mode)
        keymapMode = mode
        statusMessage = "Keymap mode set to \(mode.displayTitle)"
    }

    @discardableResult
    public func validateKeymapOverridesDraft() -> Bool {
        let trimmed = keymapOverridesDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        let candidate = trimmed.isEmpty ? "{\"version\":1}" : trimmed
        do {
            try TypicaWorkspaceBridge.validateKeymapOverridesJSON(candidate)
            keymapOverridesValidationError = nil
            keymapOverridesIsValid = true
            return true
        } catch {
            keymapOverridesValidationError = error.localizedDescription
            keymapOverridesIsValid = false
            return false
        }
    }

    public func resetKeymapOverridesDraftToDefault() {
        keymapOverridesDraft = Self.defaultKeymapOverridesTemplate
        _ = validateKeymapOverridesDraft()
        statusMessage = "Reset keymap overrides draft to default template"
    }

    public func refreshKeymapFromStore() {
        keymapMode = store.keymapMode
        if let remoteJson = Self.formattedKeymapOverrides(store.keymapOverridesJson) {
            keymapOverridesDraft = remoteJson
        } else if store.keymapOverridesJson == nil {
            keymapOverridesDraft = Self.defaultKeymapOverridesTemplate
        }
        _ = validateKeymapOverridesDraft()
    }

    public func fetchRemoteKeymapConfig() async {
        await store.fetchRemoteKeymapConfig()
        refreshKeymapFromStore()
        if let err = store.keymapConfigError {
            validationError = err
        } else if let msg = store.keymapConfigStatusMessage {
            validationError = nil
            statusMessage = msg
        }
    }

    public func saveKeymapMode(_ mode: KeymapMode) async {
        keymapMode = mode
        if let saved = await store.saveKeymapMode(mode) {
            keymapMode = saved
            validationError = nil
            statusMessage = store.keymapConfigStatusMessage ?? "Keymap mode set to \(saved.displayTitle)"
        } else {
            keymapMode = store.keymapMode
            validationError = store.keymapConfigError
        }
    }

    public var pendingRemoteKeymapOverrides: PendingRemoteKeymapOverrides? {
        store.pendingRemoteKeymapOverrides
    }

    @discardableResult
    public func approvePendingRemoteKeymapOverrides() -> Bool {
        do {
            let approved = try store.approvePendingRemoteKeymapOverrides()
            refreshKeymapFromStore()
            validationError = nil
            if let approved {
                statusMessage = store.keymapConfigStatusMessage
                    ?? "Approved remote keymap.overrides (rev \(approved.revision))."
                return true
            }
            return false
        } catch {
            validationError = error.localizedDescription
            return false
        }
    }

    @discardableResult
    public func rejectPendingRemoteKeymapOverrides() -> Bool {
        let rejected = store.rejectPendingRemoteKeymapOverrides()
        refreshKeymapFromStore()
        validationError = nil
        if let rejected {
            statusMessage = store.keymapConfigStatusMessage
                ?? "Rejected remote keymap.overrides (rev \(rejected.revision)); keeping previous overrides."
            return true
        }
        return false
    }

    @discardableResult
    public func saveKeymapOverrides() async -> Bool {
        guard validateKeymapOverridesDraft() else {
            validationError = keymapOverridesValidationError
            return false
        }
        let saved = await store.saveKeymapOverrides(keymapOverridesDraft)
        if saved != nil || store.keymapConfigError == nil {
            refreshKeymapFromStore()
            validationError = nil
            statusMessage = store.keymapConfigStatusMessage ?? "Saved keymap.overrides"
            return true
        }
        validationError = store.keymapConfigError
        return false
    }

    private static func formattedKeymapOverrides(_ raw: String?) -> String? {
        guard let raw else {
            return nil
        }
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed != "null" else {
            return nil
        }
        if let data = trimmed.data(using: .utf8),
           let obj = try? JSONSerialization.jsonObject(with: data),
           let pretty = try? JSONSerialization.data(withJSONObject: obj, options: [.prettyPrinted, .sortedKeys]),
           let formatted = String(data: pretty, encoding: .utf8) {
            return formatted
        }
        return trimmed
    }

    public func resetDraftToCurrentStoreTheme() {
        let current = store.activeTheme
        draft = CustomThemeDraft(from: current)
        refreshLivePreview()
        statusMessage = "Reset draft to \(current.name)"
    }
}

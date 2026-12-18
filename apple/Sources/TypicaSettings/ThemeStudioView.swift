import SwiftUI
import TypicaCore
import TypicaEditor

public struct ThemeStudioView: View {
    @Bindable var store: TypicaWorkspaceStore
    @State private var viewModel: ThemeStudioViewModel
    @State private var selectedSection: StudioSection = .typography
    @State private var previewMarkdown: String = "# Typica Theme & Typography Studio\n\nEffective **typography** makes long-form writing effortless. 中英文混排 Typica 2026 CJK-Latin auto spacing keeps prose balanced.\n\n> \"Details are not the details. They make the design.\"\n\n- Inline code: `resolve_custom_theme_json`\n- Reference: [[typica-architecture|Blueprint]]\n\n```swift\nlet theme = try TypicaWorkspaceBridge.resolveTheme(id: \"dark\")\n```"

    public enum StudioSection: String, CaseIterable, Identifiable {
        case presets = "Presets"
        case typography = "Typography"
        case colors = "Colors"
        case keymap = "Keymap"
        case json = "JSON"

        public var id: String { rawValue }
    }

    public init(store: TypicaWorkspaceStore) {
        self.store = store
        self._viewModel = State(initialValue: ThemeStudioViewModel(store: store))
    }

    public var body: some View {
        VStack(spacing: 0) {
            headerBar
            Divider()
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 0) {
                    controlsPane
                        .frame(minWidth: 360, idealWidth: 420, maxWidth: 480)
                    Divider()
                    livePreviewPane
                        .frame(minWidth: 380, maxWidth: .infinity, maxHeight: .infinity)
                }
                VStack(spacing: 0) {
                    controlsPane
                        .frame(maxHeight: 380)
                    Divider()
                    livePreviewPane
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 520, idealWidth: 920, minHeight: 480, idealHeight: 680)
        #endif
        .background(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.bgPrimary))
        .onChange(of: store.keymapMode) { _, newMode in
            viewModel.keymapMode = newMode
        }
        .onChange(of: store.keymapOverridesJson) { _, _ in
            viewModel.refreshKeymapFromStore()
        }
    }

    private var headerBar: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Theme & Typography Studio")
                        .font(.headline)
                        .foregroundStyle(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.fgPrimary))
                    Text("Active: \(viewModel.resolvedPreviewTheme.name) (\(viewModel.resolvedPreviewTheme.id))")
                        .font(.caption)
                        .foregroundStyle(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.fgMuted))
                }

                Spacer()

                Picker("Section", selection: $selectedSection) {
                    ForEach(StudioSection.allCases) { section in
                        Text(section.rawValue).tag(section)
                    }
                }
                .pickerStyle(.segmented)
                .frame(maxWidth: 320)

                Button("Reset") {
                    viewModel.resetDraftToCurrentStoreTheme()
                }
                .buttonStyle(.bordered)

                Button("Save & Sync") {
                    do {
                        try viewModel.saveAndApplyCustomTheme()
                    } catch {
                        viewModel.validationError = error.localizedDescription
                    }
                }
                .buttonStyle(.borderedProminent)
            }

            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Theme & Typography Studio")
                            .font(.headline)
                            .foregroundStyle(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.fgPrimary))
                        Text("Active: \(viewModel.resolvedPreviewTheme.name) (\(viewModel.resolvedPreviewTheme.id))")
                            .font(.caption)
                            .foregroundStyle(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.fgMuted))
                    }
                    Spacer()
                    Button("Reset") {
                        viewModel.resetDraftToCurrentStoreTheme()
                    }
                    .buttonStyle(.bordered)
                    Button("Save & Sync") {
                        do {
                            try viewModel.saveAndApplyCustomTheme()
                        } catch {
                            viewModel.validationError = error.localizedDescription
                        }
                    }
                    .buttonStyle(.borderedProminent)
                }

                Picker("Section", selection: $selectedSection) {
                    ForEach(StudioSection.allCases) { section in
                        Text(section.rawValue).tag(section)
                    }
                }
                .pickerStyle(.segmented)
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .background(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.bgSecondary))
    }

    private var controlsPane: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                if let err = viewModel.validationError {
                    Label(err, systemImage: "exclamationmark.triangle.fill")
                        .font(.caption)
                        .foregroundStyle(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.error))
                        .padding(10)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.error).opacity(0.12))
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                } else if let msg = viewModel.statusMessage {
                    Label(msg, systemImage: "checkmark.circle.fill")
                        .font(.caption)
                        .foregroundStyle(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.success))
                        .padding(10)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.success).opacity(0.12))
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                }

                switch selectedSection {
                case .presets:
                    presetsSection
                case .typography:
                    typographySection
                case .colors:
                    colorsSection
                case .keymap:
                    keymapSection
                case .json:
                    jsonSection
                }
            }
            .padding(16)
        }
    }

    private var presetsSection: some View {
        VStack(alignment: .leading, spacing: 14) {
            GroupBox("Keymap Mode") {
                Picker("Keymap", selection: Binding(
                    get: { viewModel.keymapMode },
                    set: { newMode in
                        Task {
                            await viewModel.saveKeymapMode(newMode)
                        }
                    }
                )) {
                    ForEach(KeymapMode.allCases, id: \.self) { mode in
                        Text(mode.displayTitle).tag(mode)
                    }
                }
                .pickerStyle(.segmented)
                .padding(.vertical, 4)
            }

            GroupBox("Built-in Presets") {
                VStack(spacing: 8) {
                    ForEach(viewModel.builtinPresets) { preset in
                        presetRow(preset)
                    }
                }
                .padding(.vertical, 4)
            }

            if !viewModel.customThemes.isEmpty {
                GroupBox("Synced Custom Themes") {
                    VStack(spacing: 8) {
                        ForEach(viewModel.customThemes) { custom in
                            presetRow(custom)
                        }
                    }
                    .padding(.vertical, 4)
                }
            }

            GroupBox("Custom Theme Identity") {
                VStack(alignment: .leading, spacing: 10) {
                    TextField("Slug (e.g. solarized-warm)", text: $viewModel.draft.id)
                        .textFieldStyle(.roundedBorder)
                        .onChange(of: viewModel.draft.id) { _, _ in viewModel.refreshLivePreview() }

                    TextField("Display Name", text: $viewModel.draft.name)
                        .textFieldStyle(.roundedBorder)
                        .onChange(of: viewModel.draft.name) { _, _ in viewModel.refreshLivePreview() }

                    Picker("Appearance", selection: $viewModel.draft.appearance) {
                        Text("Light").tag(ThemeAppearance.light)
                        Text("Dark").tag(ThemeAppearance.dark)
                    }
                    .pickerStyle(.segmented)
                    .onChange(of: viewModel.draft.appearance) { _, _ in viewModel.refreshLivePreview() }

                    Toggle("Apply Live Preview to Workspace", isOn: $viewModel.applyLiveToWorkspace)
                }
                .padding(.vertical, 4)
            }
        }
    }

    private func presetRow(_ preset: WorkspaceTheme) -> some View {
        HStack(spacing: 10) {
            Circle()
                .fill(Color(settingsHex: preset.tokens.bgPrimary))
                .overlay(Circle().stroke(Color(settingsHex: preset.tokens.accent), lineWidth: 2))
                .frame(width: 22, height: 22)
            VStack(alignment: .leading, spacing: 2) {
                Text(preset.name)
                    .font(.body.weight(store.activeTheme.id == preset.id ? .semibold : .regular))
                Text(preset.id)
                    .font(.caption.monospaced())
                    .foregroundStyle(.secondary)
            }
            Spacer()
            Button("Edit") {
                viewModel.loadIntoDraft(theme: preset)
                selectedSection = .typography
            }
            .buttonStyle(.bordered)
            Button(store.activeTheme.id == preset.id ? "Active" : "Use") {
                try? viewModel.selectPreset(id: preset.id)
            }
            .buttonStyle(.borderedProminent)
            .disabled(store.activeTheme.id == preset.id)
        }
        .padding(.vertical, 2)
    }

    private var typographySection: some View {
        VStack(alignment: .leading, spacing: 14) {
            GroupBox("Font Stacks") {
                VStack(alignment: .leading, spacing: 10) {
                    fontStackField(
                        title: "Prose Font",
                        value: $viewModel.draft.proseFont,
                        recommendations: ThemeStudioViewModel.recommendedProseFonts
                    )
                    fontStackField(
                        title: "UI Font",
                        value: $viewModel.draft.uiFont,
                        recommendations: ThemeStudioViewModel.recommendedUIFonts
                    )
                    fontStackField(
                        title: "Monospace Font",
                        value: $viewModel.draft.monoFont,
                        recommendations: ThemeStudioViewModel.recommendedMonoFonts
                    )
                    fontStackField(
                        title: "CJK Fallback Font",
                        value: $viewModel.draft.cjkFallbackFont,
                        recommendations: ThemeStudioViewModel.recommendedCJKFonts
                    )
                }
                .padding(.vertical, 4)
            }

            GroupBox("Measure & Spacing Metrics") {
                VStack(alignment: .leading, spacing: 12) {
                    metricSlider(
                        title: "Font Size",
                        valueText: String(format: "%.1f pt", viewModel.draft.fontSize),
                        value: $viewModel.draft.fontSize,
                        range: 10...36,
                        step: 0.5
                    )
                    metricSlider(
                        title: "Line Height",
                        valueText: String(format: "%.2fx", viewModel.draft.lineHeightMultiple),
                        value: $viewModel.draft.lineHeightMultiple,
                        range: 1.0...2.8,
                        step: 0.05
                    )
                    metricSlider(
                        title: "Paragraph Spacing",
                        valueText: String(format: "%.0f pt", viewModel.draft.paragraphSpacing),
                        value: $viewModel.draft.paragraphSpacing,
                        range: 0...40,
                        step: 1
                    )
                    metricSlider(
                        title: "Letter Spacing",
                        valueText: String(format: "%.2f pt", viewModel.draft.letterSpacing),
                        value: $viewModel.draft.letterSpacing,
                        range: -1.5...4.0,
                        step: 0.1
                    )
                    HStack {
                        Text("Readable Measure")
                            .font(.subheadline)
                        Spacer()
                        Stepper(
                            "\(viewModel.draft.maxLineWidthChars) chars",
                            value: $viewModel.draft.maxLineWidthChars,
                            in: 36...160,
                            step: 2
                        )
                        .onChange(of: viewModel.draft.maxLineWidthChars) { _, _ in
                            viewModel.refreshLivePreview()
                        }
                    }
                    Toggle("CJK-Latin Auto Spacing", isOn: $viewModel.draft.cjkLatinAutoSpacing)
                        .onChange(of: viewModel.draft.cjkLatinAutoSpacing) { _, _ in
                            viewModel.refreshLivePreview()
                        }
                }
                .padding(.vertical, 4)
            }
        }
    }

    private func fontStackField(
        title: String,
        value: Binding<String>,
        recommendations: [String]
    ) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(title)
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                Spacer()
                Menu("Presets") {
                    ForEach(recommendations, id: \.self) { option in
                        Button(option) {
                            value.wrappedValue = option
                            viewModel.refreshLivePreview()
                        }
                    }
                }
                .font(.caption)
            }
            TextField(title, text: value)
                .textFieldStyle(.roundedBorder)
                .onChange(of: value.wrappedValue) { _, _ in
                    viewModel.refreshLivePreview()
                }
        }
    }

    private func metricSlider(
        title: String,
        valueText: String,
        value: Binding<Double>,
        range: ClosedRange<Double>,
        step: Double
    ) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(title)
                    .font(.subheadline)
                Spacer()
                Text(valueText)
                    .font(.caption.monospaced())
                    .foregroundStyle(.secondary)
            }
            Slider(value: value, in: range, step: step)
                .onChange(of: value.wrappedValue) { _, _ in
                    viewModel.refreshLivePreview()
                }
        }
    }

    private var colorsSection: some View {
        VStack(alignment: .leading, spacing: 14) {
            GroupBox("Semantic Surface & Ink Colors") {
                VStack(spacing: 8) {
                    hexColorRow("Primary Background", hex: $viewModel.draft.semanticColors.bgPrimary)
                    hexColorRow("Secondary Surface", hex: $viewModel.draft.semanticColors.bgSecondary)
                    hexColorRow("Elevated Card", hex: $viewModel.draft.semanticColors.bgElevated)
                    hexColorRow("Selection Highlight", hex: $viewModel.draft.semanticColors.bgSelection)
                    hexColorRow("Primary Ink", hex: $viewModel.draft.semanticColors.fgPrimary)
                    hexColorRow("Secondary Ink", hex: $viewModel.draft.semanticColors.fgSecondary)
                    hexColorRow("Accent", hex: $viewModel.draft.semanticColors.accent)
                    hexColorRow("Border", hex: $viewModel.draft.semanticColors.border)
                }
                .padding(.vertical, 4)
            }

            GroupBox("Syntax Highlight Colors") {
                VStack(spacing: 8) {
                    hexColorRow("Heading", hex: $viewModel.draft.syntaxColors.heading)
                    hexColorRow("Link", hex: $viewModel.draft.syntaxColors.link)
                    hexColorRow("Code Text", hex: $viewModel.draft.syntaxColors.code)
                    hexColorRow("Code Surface", hex: $viewModel.draft.syntaxColors.codeBg)
                    hexColorRow("Blockquote", hex: $viewModel.draft.syntaxColors.blockquote)
                    hexColorRow("Keyword", hex: $viewModel.draft.syntaxColors.keyword)
                    hexColorRow("String", hex: $viewModel.draft.syntaxColors.string)
                }
                .padding(.vertical, 4)
            }
        }
    }

    private func hexColorRow(_ label: String, hex: Binding<String>) -> some View {
        HStack(spacing: 10) {
            RoundedRectangle(cornerRadius: 4)
                .fill(Color(settingsHex: hex.wrappedValue))
                .overlay(RoundedRectangle(cornerRadius: 4).stroke(Color.gray.opacity(0.35), lineWidth: 1))
                .frame(width: 22, height: 22)
            Text(label)
                .font(.caption)
            Spacer()
            TextField("#000000", text: hex)
                .textFieldStyle(.roundedBorder)
                .font(.caption.monospaced())
                .frame(width: 110)
                .onChange(of: hex.wrappedValue) { _, _ in
                    viewModel.refreshLivePreview()
                }
        }
    }

    private var keymapSection: some View {
        VStack(alignment: .leading, spacing: 14) {
            GroupBox("Preset Mode (keymap.mode)") {
                VStack(alignment: .leading, spacing: 10) {
                    Picker("Keymap", selection: Binding(
                        get: { viewModel.keymapMode },
                        set: { newMode in
                            Task {
                                await viewModel.saveKeymapMode(newMode)
                            }
                        }
                    )) {
                        ForEach(KeymapMode.allCases, id: \.self) { mode in
                            Text(mode.displayTitle).tag(mode)
                        }
                    }
                    .pickerStyle(.segmented)
                    .disabled(store.isAppLocked || store.isSavingKeymapConfig)

                    HStack(spacing: 8) {
                        Text(store.keymapModeEntry.map { "rev \($0.revision)" } ?? "local")
                            .font(.caption2.monospaced())
                            .foregroundStyle(.secondary)
                        if store.keymapConfigIsCachedFallback {
                            Text("Cached (Offline)")
                                .font(.caption2.weight(.semibold))
                                .padding(.horizontal, 6)
                                .padding(.vertical, 2)
                                .background(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.warning).opacity(0.16))
                                .foregroundStyle(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.warning))
                                .clipShape(Capsule())
                        } else if store.syncStatus.isConfigured {
                            Text("Synced")
                                .font(.caption2.weight(.semibold))
                                .padding(.horizontal, 6)
                                .padding(.vertical, 2)
                                .background(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.success).opacity(0.16))
                                .foregroundStyle(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.success))
                                .clipShape(Capsule())
                        }
                        Spacer()
                        Button {
                            Task {
                                await viewModel.fetchRemoteKeymapConfig()
                            }
                        } label: {
                            Label("Reload", systemImage: "arrow.clockwise")
                        }
                        .buttonStyle(.bordered)
                        .font(.caption)
                        .disabled(store.isAppLocked || store.isLoadingKeymapConfig || store.isSavingKeymapConfig)
                    }
                }
                .padding(.vertical, 4)
            }

            if let conflict = store.keymapConfigConflict {
                VStack(alignment: .leading, spacing: 6) {
                    Label("Revision Conflict (409): \(conflict)", systemImage: "exclamationmark.triangle.fill")
                        .font(.caption)
                        .foregroundStyle(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.error))
                    Button("Reload Latest Keymap Config") {
                        Task {
                            await viewModel.fetchRemoteKeymapConfig()
                        }
                    }
                    .buttonStyle(.bordered)
                    .font(.caption)
                }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.error).opacity(0.12))
                .clipShape(RoundedRectangle(cornerRadius: 8))
            }

            if let pending = store.pendingRemoteKeymapOverrides {
                GroupBox("Pending Remote Keymap Overrides (rev \(pending.revision))") {
                    VStack(alignment: .leading, spacing: 8) {
                        Label(
                            "This synced keymap update binds sensitive commands and is held until you approve it. Current active overrides remain in effect.",
                            systemImage: "exclamationmark.shield.fill"
                        )
                        .font(.caption)
                        .foregroundStyle(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.warning))

                        if !pending.sensitiveCommands.isEmpty {
                            VStack(alignment: .leading, spacing: 2) {
                                Text("Sensitive commands:")
                                    .font(.caption2.weight(.semibold))
                                    .foregroundStyle(.secondary)
                                Text(pending.sensitiveCommands.joined(separator: ", "))
                                    .font(.caption2.monospaced())
                            }
                        }

                        HStack(spacing: 8) {
                            Button("Approve & Activate") {
                                _ = viewModel.approvePendingRemoteKeymapOverrides()
                            }
                            .buttonStyle(.borderedProminent)
                            .font(.caption)
                            .disabled(store.isAppLocked)

                            Button("Reject", role: .destructive) {
                                _ = viewModel.rejectPendingRemoteKeymapOverrides()
                            }
                            .buttonStyle(.bordered)
                            .font(.caption)
                            .disabled(store.isAppLocked)
                        }
                    }
                    .padding(.vertical, 4)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }

            GroupBox("Keymap Overrides JSON (keymap.overrides)") {
                VStack(alignment: .leading, spacing: 10) {
                    HStack {
                        Text(store.keymapOverridesEntry.map { "rev \($0.revision)" } ?? "unconfigured")
                            .font(.caption2.monospaced())
                            .foregroundStyle(.secondary)
                        Spacer()
                        if viewModel.keymapOverridesIsValid {
                            Label("Valid Schema", systemImage: "checkmark.circle.fill")
                                .font(.caption2.weight(.semibold))
                                .foregroundStyle(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.success))
                        } else {
                            Label("Invalid JSON", systemImage: "xmark.octagon.fill")
                                .font(.caption2.weight(.semibold))
                                .foregroundStyle(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.error))
                        }
                    }

                    TextEditor(text: $viewModel.keymapOverridesDraft)
                        .font(.system(.caption, design: .monospaced))
                        .frame(minHeight: 220)
                        .padding(6)
                        .background(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.bgSecondary))
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                        .onChange(of: viewModel.keymapOverridesDraft) { _, _ in
                            _ = viewModel.validateKeymapOverridesDraft()
                        }

                    if let overrideError = viewModel.keymapOverridesValidationError {
                        Text(overrideError)
                            .font(.caption)
                            .foregroundStyle(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.error))
                    }

                    HStack(spacing: 8) {
                        Button("Validate") {
                            _ = viewModel.validateKeymapOverridesDraft()
                        }
                        .buttonStyle(.bordered)

                        Button("Reset Template") {
                            viewModel.resetKeymapOverridesDraftToDefault()
                        }
                        .buttonStyle(.bordered)

                        Spacer()

                        Button("Save & Sync Keymap") {
                            Task {
                                _ = await viewModel.saveKeymapOverrides()
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .disabled(
                            store.isAppLocked
                                || store.isSavingKeymapConfig
                                || !viewModel.keymapOverridesIsValid
                        )
                    }
                }
                .padding(.vertical, 4)
            }

            if !store.commands.isEmpty {
                GroupBox("Canonical Command IDs") {
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 4) {
                            ForEach(store.commands) { cmd in
                                HStack {
                                    Text(cmd.id)
                                        .font(.caption2.monospaced())
                                    Spacer()
                                    Text(cmd.title)
                                        .font(.caption2)
                                        .foregroundStyle(.secondary)
                                }
                            }
                        }
                    }
                    .frame(maxHeight: 140)
                }
            }
        }
        .task(id: "keymap-section-\(store.syncStatus.isConfigured)") {
            if !store.isAppLocked && store.syncStatus.isConfigured {
                await viewModel.fetchRemoteKeymapConfig()
            } else {
                viewModel.refreshKeymapFromStore()
            }
        }
    }

    private var jsonSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Declarative Theme JSON (`theme-schema.json`)")
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)
            TextEditor(text: $viewModel.rawThemeJson)
                .font(.system(.caption, design: .monospaced))
                .frame(minHeight: 280)
                .padding(6)
                .background(Color(settingsHex: viewModel.resolvedPreviewTheme.tokens.bgSecondary))
                .clipShape(RoundedRectangle(cornerRadius: 8))
            HStack {
                Button("Validate & Apply JSON") {
                    do {
                        try viewModel.importCustomThemeJSON(viewModel.rawThemeJson)
                    } catch {
                        viewModel.validationError = error.localizedDescription
                    }
                }
                .buttonStyle(.borderedProminent)
                Spacer()
            }
        }
    }

    private var livePreviewPane: some View {
        let previewTheme = viewModel.resolvedPreviewTheme
        return VStack(spacing: 0) {
            HStack(spacing: 10) {
                Text("Live Preview")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(Color(settingsHex: previewTheme.tokens.fgSecondary))
                Spacer()
                Text(previewTheme.typography.proseFont)
                    .font(.caption2)
                    .lineLimit(1)
                    .foregroundStyle(Color(settingsHex: previewTheme.tokens.fgMuted))
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 8)
            .background(Color(settingsHex: previewTheme.tokens.bgSecondary))

            Divider()

            TypicaTextKit2View(
                itemId: "theme-studio-preview",
                text: $previewMarkdown,
                theme: previewTheme,
                keymapMode: viewModel.keymapMode,
                keymapOverridesJson: store.keymapOverridesJson
            )
            .frame(maxWidth: .infinity, maxHeight: .infinity)

            Divider()

            HStack(spacing: 10) {
                swatchBadge("Accent", bg: previewTheme.tokens.accent, fg: previewTheme.tokens.accentFg)
                swatchBadge("Selection", bg: previewTheme.tokens.bgSelection, fg: previewTheme.tokens.fgPrimary)
                swatchBadge("Success", bg: previewTheme.tokens.success, fg: "#FFFFFF")
                swatchBadge("Warning", bg: previewTheme.tokens.warning, fg: "#FFFFFF")
                Spacer()
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
            .background(Color(settingsHex: previewTheme.tokens.bgElevated))
        }
        .background(Color(settingsHex: previewTheme.tokens.bgPrimary))
    }

    private func swatchBadge(_ title: String, bg: String, fg: String) -> some View {
        Text(title)
            .font(.caption2.weight(.semibold))
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
            .background(Color(settingsHex: bg))
            .foregroundStyle(Color(settingsHex: fg))
            .clipShape(RoundedRectangle(cornerRadius: 6))
    }
}

private extension Color {
    init(settingsHex hex: String) {
        let cleaned = hex.trimmingCharacters(in: CharacterSet.alphanumerics.inverted)
        var value: UInt64 = 0
        Scanner(string: cleaned).scanHexInt64(&value)
        let r, g, b, a: Double
        switch cleaned.count {
        case 3:
            r = Double((value >> 8) & 0xF) / 15.0
            g = Double((value >> 4) & 0xF) / 15.0
            b = Double(value & 0xF) / 15.0
            a = 1.0
        case 6:
            r = Double((value >> 16) & 0xFF) / 255.0
            g = Double((value >> 8) & 0xFF) / 255.0
            b = Double(value & 0xFF) / 255.0
            a = 1.0
        case 8:
            r = Double((value >> 24) & 0xFF) / 255.0
            g = Double((value >> 16) & 0xFF) / 255.0
            b = Double((value >> 8) & 0xFF) / 255.0
            a = Double(value & 0xFF) / 255.0
        default:
            r = 0.5
            g = 0.5
            b = 0.5
            a = 1.0
        }
        self.init(.sRGB, red: r, green: g, blue: b, opacity: a)
    }
}

import Foundation
import SwiftUI
import XCTest
@testable import TypicaCore
@testable import TypicaSettings

final class ThemeStudioTests: XCTestCase {
    private var tempRoot: URL!
    private var dbURL: URL!
    private var blobsURL: URL!

    override func setUpWithError() throws {
        tempRoot = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-theme-studio-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempRoot, withIntermediateDirectories: true)
        dbURL = tempRoot.appendingPathComponent("workspace.db", isDirectory: false)
        blobsURL = tempRoot.appendingPathComponent("blobs", isDirectory: true)
    }

    override func tearDownWithError() throws {
        if let tempRoot {
            try? FileManager.default.removeItem(at: tempRoot)
        }
    }

    @MainActor
    func testBuiltinPresetsAndResolveThemeRoundTrip() throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let vm = ThemeStudioViewModel(store: store)
        XCTAssertEqual(Set(vm.builtinPresets.map(\.id)), Set(["light", "dark", "high-contrast"]))

        try vm.selectPreset(id: "dark")
        XCTAssertEqual(store.activeTheme.id, "dark")
        XCTAssertEqual(store.activeTheme.appearance, .dark)
        XCTAssertEqual(vm.resolvedPreviewTheme.id, "dark")

        let resolvedHC = try TypicaWorkspaceBridge.resolveTheme(id: "high-contrast")
        XCTAssertEqual(resolvedHC.id, "high-contrast")
        XCTAssertEqual(resolvedHC.typography.fontSize, 17.0, accuracy: 0.001)
    }

    @MainActor
    func testCustomThemeDraftTypographyFontStacksAndValidation() throws {
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()

        let vm = ThemeStudioViewModel(store: store)
        vm.draft.id = "solarized-warm"
        vm.draft.name = "Solarized Warm"
        vm.draft.base = "light"
        vm.draft.appearance = .light
        vm.draft.proseFont = "Charter, Georgia, serif"
        vm.draft.uiFont = "Inter, -apple-system, sans-serif"
        vm.draft.monoFont = "SF Mono, JetBrains Mono, monospace"
        vm.draft.cjkFallbackFont = "PingFang SC, Noto Sans CJK SC, sans-serif"
        vm.draft.fontSize = 18.5
        vm.draft.lineHeightMultiple = 1.75
        vm.draft.paragraphSpacing = 16.0
        vm.draft.letterSpacing = 0.25
        vm.draft.maxLineWidthChars = 68
        vm.draft.cjkLatinAutoSpacing = false
        vm.draft.semanticColors.bgPrimary = "#FDF6E3"
        vm.draft.semanticColors.accent = "#B58900"
        vm.draft.syntaxColors.heading = "#073642"
        vm.refreshLivePreview()

        XCTAssertNil(vm.validationError)
        XCTAssertEqual(vm.resolvedPreviewTheme.id, "solarized-warm")
        XCTAssertEqual(vm.resolvedPreviewTheme.name, "Solarized Warm")
        XCTAssertEqual(vm.resolvedPreviewTheme.typography.proseFont, "Charter, Georgia, serif")
        XCTAssertEqual(vm.resolvedPreviewTheme.typography.uiFont, "Inter, -apple-system, sans-serif")
        XCTAssertEqual(vm.resolvedPreviewTheme.typography.monoFont, "SF Mono, JetBrains Mono, monospace")
        XCTAssertEqual(vm.resolvedPreviewTheme.typography.cjkFallbackFont, "PingFang SC, Noto Sans CJK SC, sans-serif")
        XCTAssertEqual(vm.resolvedPreviewTheme.typography.fontSize, 18.5, accuracy: 0.001)
        XCTAssertEqual(vm.resolvedPreviewTheme.typography.lineHeightMultiple, 1.75, accuracy: 0.001)
        XCTAssertEqual(vm.resolvedPreviewTheme.typography.paragraphSpacing, 16.0, accuracy: 0.001)
        XCTAssertEqual(vm.resolvedPreviewTheme.typography.letterSpacing, 0.25, accuracy: 0.001)
        XCTAssertEqual(vm.resolvedPreviewTheme.typography.maxLineWidthChars, 68)
        XCTAssertFalse(vm.resolvedPreviewTheme.typography.cjkLatinAutoSpacing)
        XCTAssertEqual(vm.resolvedPreviewTheme.tokens.bgPrimary, "#FDF6E3")
        XCTAssertEqual(vm.resolvedPreviewTheme.tokens.accent, "#B58900")
        XCTAssertEqual(vm.resolvedPreviewTheme.syntax.heading, "#073642")

        let previousPreview = vm.resolvedPreviewTheme
        vm.draft.semanticColors.bgPrimary = "not-a-hex"
        vm.refreshLivePreview()
        XCTAssertNotNil(vm.validationError)
        XCTAssertEqual(vm.resolvedPreviewTheme, previousPreview)

        vm.draft.semanticColors.bgPrimary = "#FDF6E3"
        vm.draft.fontSize = 120.0
        vm.refreshLivePreview()
        XCTAssertNotNil(vm.validationError)
    }

    @MainActor
    func testConfigEntriesSyncAndPersistenceAcrossStoreReopen() throws {
        do {
            let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
            let store = TypicaWorkspaceStore(bridge: bridge)
            try store.bootstrapColdStart()

            let vm = ThemeStudioViewModel(store: store)
            vm.draft.id = "tokyo-ink"
            vm.draft.name = "Tokyo Ink"
            vm.draft.base = "dark"
            vm.draft.appearance = .dark
            vm.draft.proseFont = "Hiragino Mincho ProN, Georgia, serif"
            vm.draft.cjkFallbackFont = "Hiragino Sans, PingFang SC, sans-serif"
            vm.draft.fontSize = 19.0
            vm.draft.maxLineWidthChars = 64
            vm.draft.cjkLatinAutoSpacing = true
            vm.draft.semanticColors.bgPrimary = "#16161E"
            vm.draft.syntaxColors.link = "#7AA2F7"

            try vm.saveAndApplyCustomTheme()
            try vm.setKeymapMode(.vim)

            XCTAssertEqual(store.activeTheme.id, "tokyo-ink")
            XCTAssertEqual(store.keymapMode, .vim)
            XCTAssertGreaterThanOrEqual(try bridge.outboxPendingCount(), 3)
            XCTAssertEqual(try bridge.getConfig(key: "theme.active"), "\"tokyo-ink\"")
            XCTAssertNotNil(try bridge.getConfig(key: "theme.custom.tokyo-ink"))
            XCTAssertEqual(try bridge.getConfig(key: "editor.keymap_mode"), "\"vim\"")
        }

        let reopenedBridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let reopenedStore = TypicaWorkspaceStore(bridge: reopenedBridge)
        try reopenedStore.bootstrapColdStart()

        XCTAssertEqual(reopenedStore.activeTheme.id, "tokyo-ink")
        XCTAssertEqual(reopenedStore.activeTheme.name, "Tokyo Ink")
        XCTAssertEqual(reopenedStore.activeTheme.typography.proseFont, "Hiragino Mincho ProN, Georgia, serif")
        XCTAssertEqual(reopenedStore.activeTheme.typography.fontSize, 19.0, accuracy: 0.001)
        XCTAssertEqual(reopenedStore.activeTheme.typography.maxLineWidthChars, 64)
        XCTAssertEqual(reopenedStore.activeTheme.tokens.bgPrimary, "#16161E")
        XCTAssertEqual(reopenedStore.activeTheme.syntax.link, "#7AA2F7")
        XCTAssertEqual(reopenedStore.keymapMode, .vim)

        let reopenedVm = ThemeStudioViewModel(store: reopenedStore)
        XCTAssertTrue(reopenedVm.customThemes.contains(where: { $0.id == "tokyo-ink" }))

        let view = ThemeStudioView(store: reopenedStore)
        _ = view.body
    }
}

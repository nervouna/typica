import Foundation
import SwiftUI
import XCTest
@testable import TypicaAuth
@testable import TypicaCore
@testable import TypicaEditor
@testable import TypicaUI
@testable import TypicaViewers

@MainActor
final class WorkspaceCommandEditorWiringTests: XCTestCase {
    private func makeWorkspace() throws -> (
        tempDir: URL,
        bridge: TypicaWorkspaceBridge,
        store: TypicaWorkspaceStore,
        layout: WorkspaceLayoutState,
        dispatcher: WorkspaceCommandDispatcher
    ) {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("typica-cmd-wiring-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        let dbURL = tempDir.appendingPathComponent("workspace.db", isDirectory: false)
        let blobsURL = tempDir.appendingPathComponent("blobs", isDirectory: true)
        let bridge = try TypicaWorkspaceBridge(databaseURL: dbURL, blobsDirectoryURL: blobsURL)
        let store = TypicaWorkspaceStore(bridge: bridge)
        try store.bootstrapColdStart()
        let layout = WorkspaceLayoutState(initialWidth: 1200)
        layout.bind(to: store)
        let dispatcher = WorkspaceCommandDispatcher(store: store, layout: layout)
        return (tempDir, bridge, store, layout, dispatcher)
    }

    func testItemRevisionsCommandOpensInspectorRefreshesRevisionsAndClosesPalette() async throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let created = try ctx.store.createItem(title: "Rev Note", content: "V1")
        let updated = try ctx.store.updateSelectedItem(
            title: "Rev Note V2",
            content: "V2",
            baseRevision: created.item.revision
        )
        XCTAssertEqual(updated?.item.revision, 2)
        XCTAssertTrue(ctx.store.selectedItemRevisions.isEmpty)

        ctx.layout.openCommandPalette()
        XCTAssertTrue(ctx.layout.isCommandPalettePresented)
        XCTAssertFalse(ctx.layout.isInspectorPresented)

        ctx.dispatcher.execute(commandId: "item.revisions")

        XCTAssertTrue(ctx.layout.isInspectorPresented)
        XCTAssertFalse(ctx.layout.isCommandPalettePresented)
        XCTAssertEqual(ctx.layout.lastDispatchedCommandId, "item.revisions")

        for _ in 0..<100 {
            if !ctx.store.isLoadingItemRevisions && !ctx.store.selectedItemRevisions.isEmpty {
                break
            }
            await Task.yield()
            try await Task.sleep(nanoseconds: 5_000_000)
        }

        XCTAssertEqual(ctx.store.selectedItemRevisions.map(\.revision), [2, 1])

        ctx.dispatcher.execute(commandId: "item.revisions")
        XCTAssertTrue(ctx.layout.isInspectorPresented)
    }

    func testItemRevisionsWithoutSelectedItemOpensInspectorWithoutError() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        ctx.layout.openCommandPalette()
        ctx.dispatcher.execute(commandId: "item.revisions")

        XCTAssertTrue(ctx.layout.isInspectorPresented)
        XCTAssertFalse(ctx.layout.isCommandPalettePresented)
        XCTAssertTrue(ctx.store.selectedItemRevisions.isEmpty)
        XCTAssertNil(ctx.store.lastError)
    }

    func testPreviewAndSplitToggleCommandsPreserveDraftAndSelection() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let note = try ctx.store.createItem(title: "Markdown Note", content: "# Heading\n\nSome **bold** text")
        XCTAssertTrue(ctx.dispatcher.selectItem(note.item.id))

        ctx.layout.editorContentDraft = "# Heading\n\nSome **edited** text"
        ctx.layout.editorSelectionStart = 18
        ctx.layout.editorSelectionLength = 6
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)
        XCTAssertEqual(ctx.layout.editorPresentationMode, .livePreview)

        ctx.layout.openCommandPalette()
        ctx.dispatcher.execute(commandId: "editor.toggle_preview")
        XCTAssertEqual(ctx.layout.editorPresentationMode, .source)
        XCTAssertFalse(ctx.layout.isCommandPalettePresented)
        XCTAssertEqual(ctx.layout.editorContentDraft, "# Heading\n\nSome **edited** text")
        XCTAssertEqual(ctx.layout.editorSelectionStart, 18)
        XCTAssertEqual(ctx.layout.editorSelectionLength, 6)
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)

        ctx.dispatcher.execute(commandId: "editor.toggle_split")
        XCTAssertEqual(ctx.layout.editorPresentationMode, .split)
        XCTAssertEqual(ctx.layout.editorContentDraft, "# Heading\n\nSome **edited** text")
        XCTAssertEqual(ctx.layout.editorSelectionStart, 18)
        XCTAssertEqual(ctx.layout.editorSelectionLength, 6)

        ctx.dispatcher.execute(commandId: "editor.toggle_split")
        XCTAssertEqual(ctx.layout.editorPresentationMode, .source)
        XCTAssertEqual(ctx.layout.editorSelectionStart, 18)
        XCTAssertEqual(ctx.layout.editorSelectionLength, 6)

        ctx.dispatcher.execute(commandId: "emacs.toggle_preview")
        XCTAssertEqual(ctx.layout.editorPresentationMode, .livePreview)
        XCTAssertEqual(ctx.layout.editorContentDraft, "# Heading\n\nSome **edited** text")
        XCTAssertEqual(ctx.layout.editorSelectionStart, 18)
        XCTAssertEqual(ctx.layout.editorSelectionLength, 6)

        ctx.dispatcher.execute(commandId: "editor.toggle_split")
        XCTAssertEqual(ctx.layout.editorPresentationMode, .split)
        ctx.dispatcher.execute(commandId: "editor.toggle_preview")
        XCTAssertEqual(ctx.layout.editorPresentationMode, .livePreview)
    }

    func testEditorFindFallsBackToWorkspaceSearchWhenNoEditableItemSelected() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        ctx.layout.openCommandPalette()
        ctx.dispatcher.execute(commandId: "editor.find")
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertTrue(ctx.layout.isSearchFocused)
        XCTAssertFalse(ctx.layout.isCommandPalettePresented)

        let imageItem = try ctx.store.createItem(title: "Photo", content: "", kind: .image)
        XCTAssertTrue(ctx.dispatcher.selectItem(imageItem.item.id))
        ctx.layout.isSearchFocused = false
        ctx.dispatcher.execute(commandId: "editor.find")
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertTrue(ctx.layout.isSearchFocused)
    }

    func testEditorFindNextPrevAndReplaceWithUtf16CjkAndCleanDraftGuards() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let note = try ctx.store.createItem(
            title: "CJK Note",
            content: "你好😀Typica世界typica结束",
            kind: .markdown
        )
        XCTAssertTrue(ctx.dispatcher.selectItem(note.item.id))
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)

        ctx.dispatcher.execute(commandId: "editor.find")
        XCTAssertTrue(ctx.layout.isEditorFindPresented)
        XCTAssertFalse(ctx.layout.isSearchFocused)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)

        ctx.layout.updateEditorFindQuery("Typica")
        XCTAssertEqual(ctx.layout.editorFindMatchCount, 2)
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 4, length: 6))
        XCTAssertEqual(ctx.layout.editorSelectionStart, 4)
        XCTAssertEqual(ctx.layout.editorSelectionLength, 6)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)

        ctx.dispatcher.execute(commandId: "editor.find_next")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 12, length: 6))
        XCTAssertEqual(ctx.layout.editorSelectionStart, 12)
        XCTAssertEqual(ctx.layout.editorSelectionLength, 6)

        ctx.dispatcher.execute(commandId: "editor.find_next")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 4, length: 6))

        ctx.dispatcher.execute(commandId: "editor.find_prev")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 12, length: 6))

        ctx.layout.setEditorFindCaseSensitive(true)
        XCTAssertEqual(ctx.layout.editorFindMatchCount, 1)
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 4, length: 6))

        ctx.layout.updateEditorFindQuery("不存在")
        XCTAssertEqual(ctx.layout.editorFindMatchCount, 0)
        XCTAssertNil(ctx.layout.editorFindActiveMatchRange)
        XCTAssertFalse(ctx.layout.replaceCurrentEditorMatch())
        XCTAssertEqual(ctx.layout.replaceAllEditorMatches(), 0)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)

        ctx.layout.updateEditorFindQuery("世界")
        XCTAssertEqual(ctx.layout.editorFindMatchCount, 1)
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 10, length: 2))

        ctx.layout.editorReplaceQuery = "地球🌏"
        ctx.dispatcher.execute(commandId: "editor.replace")
        XCTAssertTrue(ctx.layout.isEditorReplacePresented)
        XCTAssertEqual(ctx.layout.editorContentDraft, "你好😀Typica地球🌏typica结束")
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)

        ctx.layout.setEditorFindCaseSensitive(false)
        ctx.layout.updateEditorFindQuery("typica")
        ctx.layout.editorReplaceQuery = "TypicaPro"
        XCTAssertEqual(ctx.layout.editorFindMatchCount, 2)
        let replacedCount = ctx.layout.replaceAllEditorMatches()
        XCTAssertEqual(replacedCount, 2)
        XCTAssertEqual(ctx.layout.editorContentDraft, "你好😀TypicaPro地球🌏TypicaPro结束")
        XCTAssertTrue(ctx.layout.isEditorDraftDirty)
    }

    func testEditorReplaceOpensBarWhenClosedWithoutMutatingCleanDraft() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let note = try ctx.store.createItem(title: "Plain", content: "alpha beta alpha", kind: .plaintext)
        XCTAssertTrue(ctx.dispatcher.selectItem(note.item.id))

        ctx.layout.editorFindQuery = "alpha"
        ctx.layout.editorReplaceQuery = "gamma"
        ctx.layout.closeEditorFind()
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)

        ctx.dispatcher.execute(commandId: "editor.replace")
        XCTAssertTrue(ctx.layout.isEditorFindPresented)
        XCTAssertTrue(ctx.layout.isEditorReplacePresented)
        XCTAssertEqual(ctx.layout.editorContentDraft, "alpha beta alpha")
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)
    }

    func testLockedVaultAndAppLockGuardFindAndReplace() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        _ = try ctx.bridge.setupVault(passphrase: "correct horse battery staple")
        let vaultFolder = try ctx.store.createFolder(name: "Vault", isVault: true)
        let secret = try ctx.store.createItem(
            title: "Secret",
            content: "secret needle secret",
            folderId: vaultFolder.id,
            encrypt: true
        )
        XCTAssertTrue(ctx.dispatcher.selectItem(secret.item.id))

        ctx.dispatcher.execute(commandId: "editor.find")
        ctx.layout.updateEditorFindQuery("needle")
        XCTAssertTrue(ctx.layout.isEditorFindPresented)
        XCTAssertEqual(ctx.layout.editorFindMatchCount, 1)

        ctx.dispatcher.execute(commandId: "app.lock_vault")
        XCTAssertTrue(ctx.layout.editorDraftLocked)
        XCTAssertEqual(ctx.layout.editorFindMatchCount, 0)
        XCTAssertNil(ctx.layout.editorFindActiveMatchRange)

        ctx.layout.editorReplaceQuery = "pin"
        XCTAssertFalse(ctx.layout.replaceCurrentEditorMatch())
        XCTAssertEqual(ctx.layout.replaceAllEditorMatches(), 0)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)
        XCTAssertEqual(ctx.layout.editorContentDraft, "")

        ctx.dispatcher.execute(commandId: "editor.find")
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        ctx.dispatcher.execute(commandId: "editor.replace")
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)
    }

    func testMarkdownLivePreviewAndSourceModeAttributeMapping() throws {
        let mapper = MarkdownAttributeMapper()
        let source = "# Heading\n\n**bold**"
        let live = mapper.attributedString(
            for: source,
            theme: .fallbackLight,
            activeSelection: NSRange(location: 12, length: 0),
            isLivePreviewEnabled: true
        )
        XCTAssertEqual(live.attribute(TypicaAttributedKeys.syntaxHidden, at: 0, effectiveRange: nil) as? Bool, true)

        let raw = mapper.attributedString(
            for: source,
            theme: .fallbackLight,
            activeSelection: NSRange(location: 12, length: 0),
            isLivePreviewEnabled: false
        )
        XCTAssertNil(raw.attribute(TypicaAttributedKeys.syntaxHidden, at: 0, effectiveRange: nil))
        XCTAssertNil(raw.attribute(TypicaAttributedKeys.markdownRole, at: 0, effectiveRange: nil))
    }

    func testEditorFindSupportsCodeItemsAndUpdatesTextKit2SelectionAndPresentationMode() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let jsonItem = try ctx.store.createItem(
            title: "Config",
            content: "{\"key\":\"alpha\",\"next\":\"alpha\"}",
            kind: .json
        )
        XCTAssertTrue(ctx.dispatcher.selectItem(jsonItem.item.id))
        ctx.dispatcher.execute(commandId: "editor.find")
        XCTAssertTrue(ctx.layout.isEditorFindPresented)
        ctx.layout.updateEditorFindQuery("alpha")
        XCTAssertEqual(ctx.layout.editorFindMatchCount, 2)
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 8, length: 5))

        let mdItem = try ctx.store.createItem(
            title: "MD",
            content: "# Title\n\nalpha beta alpha",
            kind: .markdown
        )
        XCTAssertTrue(ctx.dispatcher.selectItem(mdItem.item.id))
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)

        #if canImport(AppKit)
        let container = TypicaTextKit2View.makePlatformContainer(
            initialText: ctx.layout.editorContentDraft,
            theme: .fallbackLight,
            keymapMode: .default
        )
        container.scrollView.frame = NSRect(x: 0, y: 0, width: 640, height: 320)
        let coordinator = MacTextViewRepresentable.Coordinator(
            itemId: mdItem.item.id,
            initialText: ctx.layout.editorContentDraft,
            theme: .fallbackLight,
            isLivePreviewEnabled: true,
            isEditable: true,
            revealActiveLineSyntax: true,
            keymapCoordinator: TypicaKeymapCoordinator(mode: .default),
            onTextChange: { _ in },
            onSelectionChange: { _, _ in },
            onScrollChange: { _ in },
            onFocusChange: { _ in },
            onCommand: { _ in }
        )
        coordinator.attach(container: container)
        coordinator.update(
            itemId: mdItem.item.id,
            text: ctx.layout.editorContentDraft,
            selectionStart: 9,
            selectionLength: 5,
            scrollOffset: 0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default,
            isLivePreviewEnabled: true,
            isEditable: true,
            revealActiveLineSyntax: true
        )
        XCTAssertEqual(container.textView.selectedRange(), NSRange(location: 9, length: 5))
        XCTAssertEqual(
            container.textView.textStorage?.attribute(TypicaAttributedKeys.syntaxHidden, at: 0, effectiveRange: nil) as? Bool,
            true
        )

        coordinator.update(
            itemId: mdItem.item.id,
            text: ctx.layout.editorContentDraft,
            selectionStart: 20,
            selectionLength: 5,
            scrollOffset: 0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default,
            isLivePreviewEnabled: false,
            isEditable: true,
            revealActiveLineSyntax: true
        )
        XCTAssertEqual(container.textView.selectedRange(), NSRange(location: 20, length: 5))
        XCTAssertNil(container.textView.textStorage?.attribute(TypicaAttributedKeys.syntaxHidden, at: 0, effectiveRange: nil))
        XCTAssertTrue(container.textView.isEditable)
        #endif

        for mode in EditorPresentationMode.allCases {
            ctx.layout.editorPresentationMode = mode
            ctx.layout.isEditorFindPresented = true
            ctx.layout.isEditorReplacePresented = true
            let workspaceView = TypicaWorkspaceView(
                store: ctx.store,
                layout: ctx.layout
            )
            _ = workspaceView.body
        }
    }

    func testAppLockGuardsRevisionToggleAndFindReplaceCommands() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let note = try ctx.store.createItem(title: "Note", content: "hello hello", kind: .markdown)
        XCTAssertTrue(ctx.dispatcher.selectItem(note.item.id))

        try ctx.store.setLocalPin("1234")
        ctx.dispatcher.execute(commandId: "app.lock_app")
        XCTAssertTrue(ctx.store.isAppLocked)

        for cmd in [
            "item.revisions",
            "editor.toggle_preview",
            "emacs.toggle_preview",
            "editor.toggle_split",
            "editor.find",
            "editor.find_next",
            "editor.find_prev",
            "editor.replace",
        ] {
            ctx.dispatcher.execute(commandId: cmd)
        }

        XCTAssertFalse(ctx.layout.isInspectorPresented)
        XCTAssertEqual(ctx.layout.editorPresentationMode, .livePreview)
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertFalse(ctx.layout.isEditorReplacePresented)
        XCTAssertFalse(ctx.layout.isSearchFocused)
        XCTAssertFalse(ctx.layout.isEditorDraftDirty)
    }

    func testNonMarkdownItemsSupportSelectionWiringAndBlobJsonlGuard() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let blobJsonl = WorkspaceItem(
            id: "jsonl-blob-guard",
            kind: .jsonl,
            mimeType: "application/x-ndjson",
            title: "events.jsonl",
            contentInline: "",
            blobSha256: "abc123"
        )
        XCTAssertFalse(WorkspaceCommandDispatcher.supportsInEditorFind(blobJsonl))

        let cases: [(kind: ItemKind, content: String, query: String, firstRange: NSRange, secondRange: NSRange, replacement: String)] = [
            (.plaintext, "first needle and second needle", "needle", NSRange(location: 6, length: 6), NSRange(location: 24, length: 6), "pin"),
            (.html, "<p>alpha</p><p>alpha</p>", "alpha", NSRange(location: 3, length: 5), NSRange(location: 15, length: 5), "beta"),
            (.json, "{\"a\":\"target\",\"b\":\"target\"}", "target", NSRange(location: 6, length: 6), NSRange(location: 19, length: 6), "value"),
            (.xml, "<root><a>token</a><b>token</b></root>", "token", NSRange(location: 9, length: 5), NSRange(location: 21, length: 5), "node"),
            (.jsonl, "{\"k\":\"row\"}\n{\"k\":\"row\"}", "row", NSRange(location: 6, length: 3), NSRange(location: 18, length: 3), "item"),
        ]

        for entry in cases {
            let created = try ctx.store.createItem(
                title: "Item \(entry.kind.rawValue)",
                content: entry.content,
                kind: entry.kind
            )
            XCTAssertTrue(WorkspaceCommandDispatcher.supportsInEditorFind(created.item))
            XCTAssertTrue(ctx.dispatcher.selectItem(created.item.id))

            let tokenBefore = ctx.layout.editorFindRevealToken
            ctx.dispatcher.execute(commandId: "editor.find")
            XCTAssertTrue(ctx.layout.isEditorFindPresented)
            XCTAssertGreaterThan(ctx.layout.editorFindRevealToken, tokenBefore)

            ctx.layout.updateEditorFindQuery(entry.query)
            XCTAssertEqual(ctx.layout.editorFindMatchCount, 2)
            XCTAssertEqual(ctx.layout.editorSelectionStart, entry.firstRange.location)
            XCTAssertEqual(ctx.layout.editorSelectionLength, entry.firstRange.length)

            let tokenBeforeNext = ctx.layout.editorFindRevealToken
            ctx.dispatcher.execute(commandId: "editor.find_next")
            XCTAssertGreaterThan(ctx.layout.editorFindRevealToken, tokenBeforeNext)
            XCTAssertEqual(ctx.layout.editorSelectionStart, entry.secondRange.location)
            XCTAssertEqual(ctx.layout.editorSelectionLength, entry.secondRange.length)

            ctx.dispatcher.execute(commandId: "editor.find_prev")
            XCTAssertEqual(ctx.layout.editorSelectionStart, entry.firstRange.location)
            XCTAssertEqual(ctx.layout.editorSelectionLength, entry.firstRange.length)

            #if canImport(AppKit)
            let isPlain = entry.kind == .plaintext
            let container = TypicaTextKit2View.makePlatformContainer(
                initialText: ctx.layout.editorContentDraft,
                theme: .fallbackLight,
                keymapMode: .default
            )
            container.scrollView.frame = NSRect(x: 0, y: 0, width: 640, height: 320)
            let coordinator = MacTextViewRepresentable.Coordinator(
                itemId: created.item.id,
                initialText: ctx.layout.editorContentDraft,
                theme: .fallbackLight,
                isLivePreviewEnabled: false,
                isEditable: true,
                revealActiveLineSyntax: false,
                isMarkdown: false,
                useReadableMeasure: isPlain,
                useMonospaceFont: !isPlain,
                keymapCoordinator: TypicaKeymapCoordinator(mode: .default),
                onTextChange: { _ in },
                onSelectionChange: { _, _ in },
                onScrollChange: { _ in },
                onFocusChange: { _ in },
                onCommand: { _ in }
            )
            coordinator.attach(container: container)
            coordinator.update(
                itemId: created.item.id,
                text: ctx.layout.editorContentDraft,
                selectionStart: ctx.layout.editorSelectionStart,
                selectionLength: ctx.layout.editorSelectionLength,
                scrollOffset: 0,
                isFocused: false,
                theme: .fallbackLight,
                keymapMode: .default,
                isLivePreviewEnabled: false,
                isEditable: true,
                revealActiveLineSyntax: false,
                isMarkdown: false,
                useReadableMeasure: isPlain,
                useMonospaceFont: !isPlain
            )
            XCTAssertEqual(container.textView.selectedRange(), entry.firstRange)
            XCTAssertNil(container.textView.textStorage?.attribute(TypicaAttributedKeys.syntaxHidden, at: 0, effectiveRange: nil))

            ctx.dispatcher.execute(commandId: "editor.find_next")
            coordinator.update(
                itemId: created.item.id,
                text: ctx.layout.editorContentDraft,
                selectionStart: ctx.layout.editorSelectionStart,
                selectionLength: ctx.layout.editorSelectionLength,
                scrollOffset: 0,
                isFocused: false,
                theme: .fallbackLight,
                keymapMode: .default,
                isLivePreviewEnabled: false,
                isEditable: true,
                revealActiveLineSyntax: false,
                isMarkdown: false,
                useReadableMeasure: isPlain,
                useMonospaceFont: !isPlain
            )
            XCTAssertEqual(container.textView.selectedRange(), entry.secondRange)
            #endif

            if entry.kind != .plaintext {
                let router = TypicaViewerRouterView(
                    detail: created,
                    contentDraft: Binding(
                        get: { ctx.layout.editorContentDraft },
                        set: { ctx.layout.editorContentDraft = $0 }
                    ),
                    selectionStart: Binding(
                        get: { ctx.layout.editorSelectionStart },
                        set: { ctx.layout.editorSelectionStart = $0 }
                    ),
                    selectionLength: Binding(
                        get: { ctx.layout.editorSelectionLength },
                        set: { ctx.layout.editorSelectionLength = $0 }
                    ),
                    scrollOffset: Binding(
                        get: { ctx.layout.editorScrollOffset },
                        set: { ctx.layout.editorScrollOffset = $0 }
                    ),
                    isFocused: Binding(
                        get: { ctx.layout.isEditorFocused },
                        set: { ctx.layout.isEditorFocused = $0 }
                    ),
                    isFindPresented: ctx.layout.isEditorFindPresented,
                    findRevealToken: ctx.layout.editorFindRevealToken,
                    bridge: ctx.bridge,
                    theme: .fallbackLight
                )
                _ = router.body
            }

            ctx.layout.editorReplaceQuery = entry.replacement
            ctx.dispatcher.execute(commandId: "editor.replace")
            XCTAssertTrue(ctx.layout.editorContentDraft.contains(entry.replacement))
            XCTAssertTrue(ctx.layout.isEditorDraftDirty)
            XCTAssertTrue(ctx.dispatcher.saveCurrentDraft())
        }
    }

    func testSplitPreviewPreservesScrollOffsetAcrossDraftEditsAndResetsOnItemSwitch() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let longMarkdown = (1...80).map { "Line \($0): **Markdown** paragraph with enough height to scroll." }.joined(separator: "\n\n")
        let noteA = try ctx.store.createItem(title: "Long Note A", content: longMarkdown, kind: .markdown)
        let noteB = try ctx.store.createItem(title: "Note B", content: "# Short", kind: .markdown)

        XCTAssertTrue(ctx.dispatcher.selectItem(noteA.item.id))
        ctx.layout.editorPresentationMode = .split
        ctx.layout.editorSplitPreviewScrollOffset = 180

        #if canImport(AppKit)
        let previewContainer = TypicaTextKit2View.makePlatformContainer(
            initialText: ctx.layout.editorContentDraft,
            theme: .fallbackLight,
            keymapMode: .default
        )
        previewContainer.scrollView.frame = NSRect(x: 0, y: 0, width: 640, height: 240)
        let previewCoordinator = MacTextViewRepresentable.Coordinator(
            itemId: "\(noteA.item.id)-preview",
            initialText: ctx.layout.editorContentDraft,
            theme: .fallbackLight,
            isLivePreviewEnabled: true,
            isEditable: false,
            revealActiveLineSyntax: false,
            keymapCoordinator: TypicaKeymapCoordinator(mode: .default),
            onTextChange: { _ in },
            onSelectionChange: { _, _ in },
            onScrollChange: { offset in
                ctx.layout.editorSplitPreviewScrollOffset = offset
            },
            onFocusChange: { _ in },
            onCommand: { _ in }
        )
        previewCoordinator.attach(container: previewContainer)
        previewCoordinator.update(
            itemId: "\(noteA.item.id)-preview",
            text: ctx.layout.editorContentDraft,
            selectionStart: 0,
            selectionLength: 0,
            scrollOffset: ctx.layout.editorSplitPreviewScrollOffset,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default,
            isLivePreviewEnabled: true,
            isEditable: false,
            revealActiveLineSyntax: false
        )
        let initialY = previewContainer.scrollView.contentView.bounds.origin.y
        XCTAssertEqual(initialY, 180, accuracy: 2)

        ctx.layout.editorContentDraft = longMarkdown + "\n\nAppended **edit** line."
        XCTAssertEqual(ctx.layout.editorSplitPreviewScrollOffset, 180, accuracy: 2)

        previewCoordinator.update(
            itemId: "\(noteA.item.id)-preview",
            text: ctx.layout.editorContentDraft,
            selectionStart: 0,
            selectionLength: 0,
            scrollOffset: ctx.layout.editorSplitPreviewScrollOffset,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default,
            isLivePreviewEnabled: true,
            isEditable: false,
            revealActiveLineSyntax: false
        )
        let preservedY = previewContainer.scrollView.contentView.bounds.origin.y
        XCTAssertEqual(preservedY, 180, accuracy: 2)
        XCTAssertEqual(ctx.layout.editorSplitPreviewScrollOffset, 180, accuracy: 2)
        #endif

        XCTAssertTrue(ctx.dispatcher.selectItem(noteB.item.id))
        XCTAssertEqual(ctx.layout.editorSplitPreviewScrollOffset, 0)
    }

    func testFindReplaceAndReplaceAllRegisterUndoAndRedoInTextView() throws {
        #if canImport(AppKit)
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let initialContent = "你好😀 alpha mid alpha tail alpha"
        let note = try ctx.store.createItem(title: "Undo Note", content: initialContent, kind: .markdown)
        XCTAssertTrue(ctx.dispatcher.selectItem(note.item.id))

        let hosting = NSHostingView(rootView: TypicaWorkspaceView(store: ctx.store, layout: ctx.layout))
        hosting.frame = NSRect(x: 0, y: 0, width: 1200, height: 800)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1200, height: 800),
            styleMask: [.titled, .resizable],
            backing: .buffered,
            defer: false
        )
        func waitUntil(timeout: TimeInterval = 2.0, _ condition: () -> Bool) -> Bool {
            let deadline = Date().addingTimeInterval(timeout)
            while !condition() && Date() < deadline {
                RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.01))
            }
            return condition()
        }

        func findEditableTextView(in view: NSView) -> TypicaMacTextView? {
            if let tv = view as? TypicaMacTextView, tv.isEditable {
                return tv
            }
            for sub in view.subviews {
                if let found = findEditableTextView(in: sub) {
                    return found
                }
            }
            return nil
        }

        window.contentView = hosting
        hosting.layoutSubtreeIfNeeded()
        XCTAssertTrue(waitUntil { findEditableTextView(in: hosting) != nil })

        let textView = try XCTUnwrap(findEditableTextView(in: hosting))
        XCTAssertTrue(waitUntil { textView.string == initialContent && textView.undoManager != nil })
        let undoManager = try XCTUnwrap(textView.undoManager)
        undoManager.removeAllActions()
        undoManager.groupsByEvent = false

        ctx.dispatcher.execute(commandId: "editor.find")
        ctx.layout.updateEditorFindQuery("alpha")
        ctx.layout.editorReplaceQuery = "BETA_LONG"
        XCTAssertTrue(waitUntil {
            textView.string == initialContent &&
                textView.selectedRange() == NSRange(
                    location: ctx.layout.editorSelectionStart,
                    length: ctx.layout.editorSelectionLength
                )
        })

        XCTAssertTrue(ctx.layout.replaceCurrentEditorMatch())
        let afterFirstReplace = "你好😀 BETA_LONG mid alpha tail alpha"
        XCTAssertEqual(ctx.layout.editorContentDraft, afterFirstReplace)
        XCTAssertEqual(textView.string, afterFirstReplace)
        XCTAssertTrue(undoManager.canUndo)
        XCTAssertEqual(undoManager.undoActionName, "Replace")

        XCTAssertTrue(ctx.layout.replaceCurrentEditorMatch())
        let afterSecondReplace = "你好😀 BETA_LONG mid BETA_LONG tail alpha"
        XCTAssertEqual(ctx.layout.editorContentDraft, afterSecondReplace)
        XCTAssertEqual(textView.string, afterSecondReplace)

        undoManager.undo()
        XCTAssertTrue(waitUntil {
            textView.string == afterFirstReplace && ctx.layout.editorContentDraft == afterFirstReplace
        })
        XCTAssertEqual(textView.string, afterFirstReplace)
        XCTAssertEqual(ctx.layout.editorContentDraft, afterFirstReplace)

        undoManager.undo()
        XCTAssertTrue(waitUntil {
            textView.string == initialContent && ctx.layout.editorContentDraft == initialContent
        })
        XCTAssertEqual(textView.string, initialContent)
        XCTAssertEqual(ctx.layout.editorContentDraft, initialContent)

        undoManager.redo()
        XCTAssertTrue(waitUntil {
            textView.string == afterFirstReplace && ctx.layout.editorContentDraft == afterFirstReplace
        })
        XCTAssertEqual(textView.string, afterFirstReplace)
        XCTAssertEqual(ctx.layout.editorContentDraft, afterFirstReplace)
        undoManager.redo()
        XCTAssertTrue(waitUntil {
            textView.string == afterSecondReplace && ctx.layout.editorContentDraft == afterSecondReplace
        })
        XCTAssertEqual(textView.string, afterSecondReplace)
        XCTAssertEqual(ctx.layout.editorContentDraft, afterSecondReplace)

        undoManager.removeAllActions()
        ctx.layout.editorReplaceQuery = "omega"
        ctx.layout.updateEditorFindQuery("BETA_LONG")
        ctx.layout.editorContentDraft = initialContent
        ctx.layout.updateEditorFindQuery("alpha")
        ctx.layout.editorReplaceQuery = "omegaX"
        XCTAssertTrue(waitUntil {
            textView.string == initialContent && ctx.layout.editorContentDraft == initialContent
        })

        let replacedCount = ctx.layout.replaceAllEditorMatches()
        XCTAssertEqual(replacedCount, 3)
        let afterReplaceAll = "你好😀 omegaX mid omegaX tail omegaX"
        XCTAssertEqual(ctx.layout.editorContentDraft, afterReplaceAll)
        XCTAssertEqual(textView.string, afterReplaceAll)
        XCTAssertTrue(undoManager.canUndo)

        undoManager.undo()
        XCTAssertTrue(waitUntil {
            textView.string == initialContent && ctx.layout.editorContentDraft == initialContent
        })
        XCTAssertEqual(textView.string, initialContent)
        XCTAssertEqual(ctx.layout.editorContentDraft, initialContent)
        XCTAssertFalse(undoManager.canUndo)

        undoManager.redo()
        XCTAssertTrue(waitUntil {
            textView.string == afterReplaceAll && ctx.layout.editorContentDraft == afterReplaceAll
        })
        XCTAssertEqual(textView.string, afterReplaceAll)
        XCTAssertEqual(ctx.layout.editorContentDraft, afterReplaceAll)

        undoManager.removeAllActions()
        undoManager.groupsByEvent = true
        ctx.layout.editorContentDraft = initialContent
        ctx.layout.updateEditorFindQuery("alpha")
        ctx.layout.editorReplaceQuery = "alpha"
        XCTAssertTrue(waitUntil {
            textView.string == initialContent && ctx.layout.editorContentDraft == initialContent
        })
        XCTAssertEqual(ctx.layout.replaceAllEditorMatches(), 3)
        XCTAssertFalse(undoManager.canUndo)

        ctx.layout.editorReplaceQuery = "delta"
        XCTAssertEqual(ctx.layout.replaceAllEditorMatches(), 3)
        let afterDeltaReplaceAll = "你好😀 delta mid delta tail delta"
        XCTAssertEqual(textView.string, afterDeltaReplaceAll)
        XCTAssertEqual(ctx.layout.editorContentDraft, afterDeltaReplaceAll)
        XCTAssertTrue(undoManager.canUndo)
        XCTAssertEqual(undoManager.undoActionName, "Replace All")

        undoManager.undo()
        XCTAssertTrue(waitUntil {
            textView.string == initialContent && ctx.layout.editorContentDraft == initialContent
        })
        XCTAssertEqual(textView.string, initialContent)
        XCTAssertEqual(ctx.layout.editorContentDraft, initialContent)
        XCTAssertFalse(undoManager.canUndo)
        #endif
    }

    func testEmacsIsearchForwardAndBackwardOpenFocusAdvanceAndFallback() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        ctx.layout.openCommandPalette()
        ctx.dispatcher.execute(commandId: "emacs.isearch_forward")
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertTrue(ctx.layout.isSearchFocused)
        XCTAssertFalse(ctx.layout.isCommandPalettePresented)

        ctx.layout.isSearchFocused = false
        ctx.dispatcher.execute(commandId: "emacs.isearch_backward")
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertTrue(ctx.layout.isSearchFocused)

        let imageItem = try ctx.store.createItem(title: "Photo", content: "", kind: .image)
        XCTAssertTrue(ctx.dispatcher.selectItem(imageItem.item.id))
        ctx.layout.isSearchFocused = false
        ctx.dispatcher.execute(commandId: "emacs.isearch_forward")
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertTrue(ctx.layout.isSearchFocused)

        ctx.layout.isSearchFocused = false
        ctx.dispatcher.execute(commandId: "emacs.isearch_backward")
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertTrue(ctx.layout.isSearchFocused)

        let note = try ctx.store.createItem(
            title: "Isearch Note",
            content: "alpha mid alpha tail alpha",
            kind: .markdown
        )
        XCTAssertTrue(ctx.dispatcher.selectItem(note.item.id))
        ctx.layout.isEditorFocused = true

        let initialFocusToken = ctx.layout.editorFindFocusToken
        let initialRevealToken = ctx.layout.editorFindRevealToken
        ctx.layout.openCommandPalette()
        ctx.dispatcher.execute(commandId: "emacs.isearch_forward")
        XCTAssertTrue(ctx.layout.isEditorFindPresented)
        XCTAssertFalse(ctx.layout.isEditorReplacePresented)
        XCTAssertFalse(ctx.layout.isEditorFocused)
        XCTAssertFalse(ctx.layout.isSearchFocused)
        XCTAssertFalse(ctx.layout.isCommandPalettePresented)
        XCTAssertGreaterThan(ctx.layout.editorFindFocusToken, initialFocusToken)
        XCTAssertGreaterThan(ctx.layout.editorFindRevealToken, initialRevealToken)

        ctx.layout.isEditorFocused = true
        let emptyFocusToken = ctx.layout.editorFindFocusToken
        ctx.dispatcher.execute(commandId: "emacs.isearch_backward")
        XCTAssertTrue(ctx.layout.isEditorFindPresented)
        XCTAssertFalse(ctx.layout.isEditorReplacePresented)
        XCTAssertFalse(ctx.layout.isEditorFocused)
        XCTAssertGreaterThan(ctx.layout.editorFindFocusToken, emptyFocusToken)

        ctx.layout.updateEditorFindQuery("alpha")
        XCTAssertEqual(ctx.layout.editorFindMatchCount, 3)
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 0, length: 5))

        let focusTokenBeforeNext = ctx.layout.editorFindFocusToken
        ctx.dispatcher.execute(commandId: "emacs.isearch_forward")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 10, length: 5))
        XCTAssertEqual(ctx.layout.editorSelectionStart, 10)
        XCTAssertEqual(ctx.layout.editorSelectionLength, 5)
        XCTAssertEqual(ctx.layout.editorFindFocusToken, focusTokenBeforeNext)
        XCTAssertFalse(ctx.layout.isEditorReplacePresented)

        ctx.dispatcher.execute(commandId: "emacs.isearch_forward")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 21, length: 5))

        ctx.dispatcher.execute(commandId: "emacs.isearch_backward")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 10, length: 5))

        ctx.dispatcher.execute(commandId: "emacs.isearch_backward")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 0, length: 5))

        ctx.dispatcher.execute(commandId: "emacs.isearch_backward")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 21, length: 5))

        ctx.layout.closeEditorFind()
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        ctx.layout.isEditorFocused = true
        let reopenFocusToken = ctx.layout.editorFindFocusToken
        ctx.dispatcher.execute(commandId: "emacs.isearch_backward")
        XCTAssertTrue(ctx.layout.isEditorFindPresented)
        XCTAssertFalse(ctx.layout.isEditorReplacePresented)
        XCTAssertFalse(ctx.layout.isEditorFocused)
        XCTAssertGreaterThan(ctx.layout.editorFindFocusToken, reopenFocusToken)
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 21, length: 5))
    }

    func testEmacsIsearchVaultAndAppLockGuards() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        _ = try ctx.bridge.setupVault(passphrase: "correct horse battery staple")
        let vaultFolder = try ctx.store.createFolder(name: "Vault", isVault: true)
        let secret = try ctx.store.createItem(
            title: "Secret",
            content: "secret needle secret",
            folderId: vaultFolder.id,
            encrypt: true
        )
        XCTAssertTrue(ctx.dispatcher.selectItem(secret.item.id))

        ctx.dispatcher.execute(commandId: "emacs.isearch_forward")
        XCTAssertTrue(ctx.layout.isEditorFindPresented)
        ctx.layout.updateEditorFindQuery("needle")
        XCTAssertEqual(ctx.layout.editorFindMatchCount, 1)

        ctx.dispatcher.execute(commandId: "app.lock_vault")
        XCTAssertTrue(ctx.layout.editorDraftLocked)
        XCTAssertFalse(ctx.layout.isEditorFindPresented)

        ctx.layout.isSearchFocused = false
        let vaultFocusToken = ctx.layout.editorFindFocusToken
        ctx.dispatcher.execute(commandId: "emacs.isearch_forward")
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertTrue(ctx.layout.isSearchFocused)
        XCTAssertEqual(ctx.layout.editorFindFocusToken, vaultFocusToken)

        ctx.layout.isSearchFocused = false
        ctx.dispatcher.execute(commandId: "emacs.isearch_backward")
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertTrue(ctx.layout.isSearchFocused)
        XCTAssertEqual(ctx.layout.editorFindFocusToken, vaultFocusToken)

        let plain = try ctx.store.createItem(title: "Plain", content: "plain needle", kind: .markdown)
        XCTAssertTrue(ctx.dispatcher.selectItem(plain.item.id))
        ctx.layout.isSearchFocused = false
        try ctx.store.setLocalPin("1234")
        ctx.dispatcher.execute(commandId: "app.lock_app")
        XCTAssertTrue(ctx.store.isAppLocked)

        let appLockFocusToken = ctx.layout.editorFindFocusToken
        ctx.dispatcher.execute(commandId: "emacs.isearch_forward")
        ctx.dispatcher.execute(commandId: "emacs.isearch_backward")
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertFalse(ctx.layout.isEditorReplacePresented)
        XCTAssertFalse(ctx.layout.isSearchFocused)
        XCTAssertEqual(ctx.layout.editorFindFocusToken, appLockFocusToken)
    }

    func testResolveEditorFindEmacsIsearchCommandAndGuards() {
        XCTAssertEqual(
            TypicaWorkspaceView.resolveEditorFindEmacsIsearchCommand(
                key: KeyEquivalent("s"),
                modifiers: .control,
                keymapMode: .emacs,
                isAppLocked: false,
                hasPresentedModal: false,
                isFindPresented: true,
                isFindBarFocused: true
            ),
            "emacs.isearch_forward"
        )
        XCTAssertEqual(
            TypicaWorkspaceView.resolveEditorFindEmacsIsearchCommand(
                key: KeyEquivalent("r"),
                modifiers: .control,
                keymapMode: .emacs,
                isAppLocked: false,
                hasPresentedModal: false,
                isFindPresented: true,
                isFindBarFocused: true
            ),
            "emacs.isearch_backward"
        )
        XCTAssertEqual(
            TypicaWorkspaceView.resolveEditorFindEmacsIsearchCommand(
                key: KeyEquivalent("S"),
                modifiers: [.control, .capsLock],
                keymapMode: .emacs,
                isAppLocked: false,
                hasPresentedModal: false,
                isFindPresented: true,
                isFindBarFocused: true
            ),
            "emacs.isearch_forward"
        )
        XCTAssertEqual(
            TypicaWorkspaceView.resolveEditorFindEmacsIsearchCommand(
                key: KeyEquivalent("\u{13}"),
                characters: "\u{13}",
                modifiers: .control,
                keymapMode: .emacs,
                isAppLocked: false,
                hasPresentedModal: false,
                isFindPresented: true,
                isFindBarFocused: true
            ),
            "emacs.isearch_forward"
        )
        XCTAssertEqual(
            TypicaWorkspaceView.resolveEditorFindEmacsIsearchCommand(
                key: KeyEquivalent("\u{12}"),
                characters: "\u{12}",
                modifiers: .control,
                keymapMode: .emacs,
                isAppLocked: false,
                hasPresentedModal: false,
                isFindPresented: true,
                isFindBarFocused: true
            ),
            "emacs.isearch_backward"
        )

        XCTAssertNil(
            TypicaWorkspaceView.resolveEditorFindEmacsIsearchCommand(
                key: KeyEquivalent("s"),
                modifiers: .control,
                keymapMode: .default,
                isAppLocked: false,
                hasPresentedModal: false,
                isFindPresented: true,
                isFindBarFocused: true
            )
        )
        XCTAssertNil(
            TypicaWorkspaceView.resolveEditorFindEmacsIsearchCommand(
                key: KeyEquivalent("r"),
                modifiers: .control,
                keymapMode: .vim,
                isAppLocked: false,
                hasPresentedModal: false,
                isFindPresented: true,
                isFindBarFocused: true
            )
        )
        XCTAssertNil(
            TypicaWorkspaceView.resolveEditorFindEmacsIsearchCommand(
                key: KeyEquivalent("s"),
                modifiers: [],
                keymapMode: .emacs,
                isAppLocked: false,
                hasPresentedModal: false,
                isFindPresented: true,
                isFindBarFocused: true
            )
        )
        XCTAssertNil(
            TypicaWorkspaceView.resolveEditorFindEmacsIsearchCommand(
                key: KeyEquivalent("s"),
                modifiers: [.control, .command],
                keymapMode: .emacs,
                isAppLocked: false,
                hasPresentedModal: false,
                isFindPresented: true,
                isFindBarFocused: true
            )
        )
        XCTAssertNil(
            TypicaWorkspaceView.resolveEditorFindEmacsIsearchCommand(
                key: KeyEquivalent("s"),
                modifiers: [.control, .option],
                keymapMode: .emacs,
                isAppLocked: false,
                hasPresentedModal: false,
                isFindPresented: true,
                isFindBarFocused: true
            )
        )
        XCTAssertNil(
            TypicaWorkspaceView.resolveEditorFindEmacsIsearchCommand(
                key: KeyEquivalent("s"),
                modifiers: [.control, .shift],
                keymapMode: .emacs,
                isAppLocked: false,
                hasPresentedModal: false,
                isFindPresented: true,
                isFindBarFocused: true
            )
        )
        XCTAssertNil(
            TypicaWorkspaceView.resolveEditorFindEmacsIsearchCommand(
                key: KeyEquivalent("g"),
                modifiers: .control,
                keymapMode: .emacs,
                isAppLocked: false,
                hasPresentedModal: false,
                isFindPresented: true,
                isFindBarFocused: true
            )
        )
        XCTAssertNil(
            TypicaWorkspaceView.resolveEditorFindEmacsIsearchCommand(
                key: KeyEquivalent("s"),
                modifiers: .control,
                keymapMode: .emacs,
                isAppLocked: true,
                hasPresentedModal: false,
                isFindPresented: true,
                isFindBarFocused: true
            )
        )
        XCTAssertNil(
            TypicaWorkspaceView.resolveEditorFindEmacsIsearchCommand(
                key: KeyEquivalent("s"),
                modifiers: .control,
                keymapMode: .emacs,
                isAppLocked: false,
                hasPresentedModal: true,
                isFindPresented: true,
                isFindBarFocused: true
            )
        )
        XCTAssertNil(
            TypicaWorkspaceView.resolveEditorFindEmacsIsearchCommand(
                key: KeyEquivalent("s"),
                modifiers: .control,
                keymapMode: .emacs,
                isAppLocked: false,
                hasPresentedModal: false,
                isFindPresented: false,
                isFindBarFocused: true
            )
        )
        XCTAssertNil(
            TypicaWorkspaceView.resolveEditorFindEmacsIsearchCommand(
                key: KeyEquivalent("s"),
                modifiers: .control,
                keymapMode: .emacs,
                isAppLocked: false,
                hasPresentedModal: false,
                isFindPresented: true,
                isFindBarFocused: false
            )
        )
    }

    func testDispatchEditorFindEmacsIsearchKeyAdvancesAndRespectsGuards() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        try ctx.store.setKeymapMode(.emacs)
        let note = try ctx.store.createItem(
            title: "Focused Find Isearch",
            content: "alpha mid alpha tail alpha",
            kind: .markdown
        )
        XCTAssertTrue(ctx.dispatcher.selectItem(note.item.id))

        ctx.dispatcher.execute(commandId: "emacs.isearch_forward")
        XCTAssertTrue(ctx.layout.isEditorFindPresented)
        ctx.layout.updateEditorFindQuery("alpha")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 0, length: 5))

        XCTAssertTrue(
            TypicaWorkspaceView.dispatchEditorFindEmacsIsearchKey(
                key: KeyEquivalent("s"),
                modifiers: .control,
                keymapMode: ctx.store.keymapMode,
                isAppLocked: ctx.store.isAppLocked,
                hasPresentedModal: ctx.layout.hasPresentedModal,
                isFindPresented: ctx.layout.isEditorFindPresented,
                isFindBarFocused: true,
                dispatcher: ctx.dispatcher
            )
        )
        XCTAssertEqual(ctx.layout.lastDispatchedCommandId, "emacs.isearch_forward")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 10, length: 5))

        XCTAssertTrue(
            TypicaWorkspaceView.dispatchEditorFindEmacsIsearchKey(
                key: KeyEquivalent("s"),
                modifiers: .control,
                keymapMode: ctx.store.keymapMode,
                isAppLocked: ctx.store.isAppLocked,
                hasPresentedModal: ctx.layout.hasPresentedModal,
                isFindPresented: ctx.layout.isEditorFindPresented,
                isFindBarFocused: true,
                dispatcher: ctx.dispatcher
            )
        )
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 21, length: 5))

        XCTAssertTrue(
            TypicaWorkspaceView.dispatchEditorFindEmacsIsearchKey(
                key: KeyEquivalent("r"),
                modifiers: .control,
                keymapMode: ctx.store.keymapMode,
                isAppLocked: ctx.store.isAppLocked,
                hasPresentedModal: ctx.layout.hasPresentedModal,
                isFindPresented: ctx.layout.isEditorFindPresented,
                isFindBarFocused: true,
                dispatcher: ctx.dispatcher
            )
        )
        XCTAssertEqual(ctx.layout.lastDispatchedCommandId, "emacs.isearch_backward")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 10, length: 5))

        ctx.layout.openCommandPalette()
        XCTAssertTrue(ctx.layout.hasPresentedModal)
        XCTAssertFalse(
            TypicaWorkspaceView.dispatchEditorFindEmacsIsearchKey(
                key: KeyEquivalent("s"),
                modifiers: .control,
                keymapMode: ctx.store.keymapMode,
                isAppLocked: ctx.store.isAppLocked,
                hasPresentedModal: ctx.layout.hasPresentedModal,
                isFindPresented: ctx.layout.isEditorFindPresented,
                isFindBarFocused: true,
                dispatcher: ctx.dispatcher
            )
        )
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 10, length: 5))
        ctx.layout.closeCommandPalette()
        XCTAssertFalse(ctx.layout.hasPresentedModal)

        try ctx.store.setKeymapMode(.default)
        XCTAssertFalse(
            TypicaWorkspaceView.dispatchEditorFindEmacsIsearchKey(
                key: KeyEquivalent("s"),
                modifiers: .control,
                keymapMode: ctx.store.keymapMode,
                isAppLocked: ctx.store.isAppLocked,
                hasPresentedModal: ctx.layout.hasPresentedModal,
                isFindPresented: ctx.layout.isEditorFindPresented,
                isFindBarFocused: true,
                dispatcher: ctx.dispatcher
            )
        )
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 10, length: 5))

        try ctx.store.setKeymapMode(.emacs)
        try ctx.store.setLocalPin("1234")
        ctx.dispatcher.execute(commandId: "app.lock_app")
        XCTAssertTrue(ctx.store.isAppLocked)
        XCTAssertFalse(
            TypicaWorkspaceView.dispatchEditorFindEmacsIsearchKey(
                key: KeyEquivalent("s"),
                modifiers: .control,
                keymapMode: ctx.store.keymapMode,
                isAppLocked: ctx.store.isAppLocked,
                hasPresentedModal: ctx.layout.hasPresentedModal,
                isFindPresented: true,
                isFindBarFocused: true,
                dispatcher: ctx.dispatcher
            )
        )
    }

    func testLiveFindFieldEmacsIsearchKeyboardFlowOnMacOS() throws {
        #if canImport(AppKit)
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        try ctx.store.setKeymapMode(.emacs)
        let note = try ctx.store.createItem(
            title: "Live Isearch",
            content: "alpha mid alpha tail alpha",
            kind: .markdown
        )
        XCTAssertTrue(ctx.dispatcher.selectItem(note.item.id))

        let hosting = NSHostingView(rootView: TypicaWorkspaceView(store: ctx.store, layout: ctx.layout))
        hosting.frame = NSRect(x: 0, y: 0, width: 1200, height: 800)
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1200, height: 800),
            styleMask: [.titled, .resizable],
            backing: .buffered,
            defer: false
        )
        window.isReleasedWhenClosed = false
        window.contentView = hosting
        window.makeKeyAndOrderFront(nil)
        hosting.layoutSubtreeIfNeeded()

        func waitUntil(timeout: TimeInterval = 2.0, _ condition: () -> Bool) -> Bool {
            let deadline = Date().addingTimeInterval(timeout)
            while !condition() && Date() < deadline {
                RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.01))
            }
            return condition()
        }

        func findEditableTextView(in view: NSView) -> TypicaMacTextView? {
            if let tv = view as? TypicaMacTextView, tv.isEditable {
                return tv
            }
            for sub in view.subviews {
                if let found = findEditableTextView(in: sub) {
                    return found
                }
            }
            return nil
        }

        func findSearchFieldEditor(in view: NSView) -> NSTextField? {
            if let field = view as? NSTextField,
               field.isEditable,
               field.placeholderString == "Find in item..." {
                return field
            }
            for sub in view.subviews {
                if let found = findSearchFieldEditor(in: sub) {
                    return found
                }
            }
            return nil
        }

        XCTAssertTrue(waitUntil { findEditableTextView(in: hosting) != nil })
        let editorTextView = try XCTUnwrap(findEditableTextView(in: hosting))
        XCTAssertTrue(window.makeFirstResponder(editorTextView))

        var nextTimestamp: TimeInterval = 1.0
        func makeCtrlKeyEvent(characters: String, unmodified: String, keyCode: UInt16) throws -> NSEvent {
            nextTimestamp += 0.1
            return try XCTUnwrap(
                NSEvent.keyEvent(
                    with: .keyDown,
                    location: .zero,
                    modifierFlags: [.control],
                    timestamp: nextTimestamp,
                    windowNumber: window.windowNumber,
                    context: nil,
                    characters: characters,
                    charactersIgnoringModifiers: unmodified,
                    isARepeat: false,
                    keyCode: keyCode
                )
            )
        }

        window.sendEvent(try makeCtrlKeyEvent(characters: "\u{13}", unmodified: "s", keyCode: 1))
        XCTAssertTrue(waitUntil { ctx.layout.isEditorFindPresented })
        XCTAssertTrue(waitUntil { findSearchFieldEditor(in: hosting) != nil })
        let findField = try XCTUnwrap(findSearchFieldEditor(in: hosting))
        if window.firstResponder !== findField.currentEditor() {
            window.makeFirstResponder(findField)
        }
        XCTAssertTrue(waitUntil {
            guard let responder = window.firstResponder as? NSText else {
                return false
            }
            return responder === findField || responder.delegate as? NSTextField === findField
        })

        ctx.layout.updateEditorFindQuery("alpha")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 0, length: 5))

        window.sendEvent(try makeCtrlKeyEvent(characters: "\u{13}", unmodified: "s", keyCode: 1))
        XCTAssertTrue(waitUntil { ctx.layout.editorFindActiveMatchRange == NSRange(location: 10, length: 5) })

        window.sendEvent(try makeCtrlKeyEvent(characters: "\u{13}", unmodified: "s", keyCode: 1))
        XCTAssertTrue(waitUntil { ctx.layout.editorFindActiveMatchRange == NSRange(location: 21, length: 5) })

        window.sendEvent(try makeCtrlKeyEvent(characters: "\u{12}", unmodified: "r", keyCode: 15))
        XCTAssertTrue(waitUntil { ctx.layout.editorFindActiveMatchRange == NSRange(location: 10, length: 5) })

        try ctx.store.setKeymapMode(.default)
        _ = waitUntil { editorTextView.keymapCoordinator.keymapMode == .default }
        window.sendEvent(try makeCtrlKeyEvent(characters: "\u{13}", unmodified: "s", keyCode: 1))
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.05))
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 10, length: 5))

        window.close()
        #endif
    }

    func testVimSearchForwardBackwardNextPrevDirectionCountsAndFallbacks() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        XCTAssertEqual(ctx.layout.vimSearchDirection, .forward)

        ctx.layout.openCommandPalette()
        ctx.dispatcher.execute(commandId: "vim.search_forward")
        XCTAssertEqual(ctx.layout.vimSearchDirection, .forward)
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertTrue(ctx.layout.isSearchFocused)
        XCTAssertFalse(ctx.layout.isCommandPalettePresented)

        ctx.layout.isSearchFocused = false
        ctx.dispatcher.execute(commandId: "vim.search_backward")
        XCTAssertEqual(ctx.layout.vimSearchDirection, .backward)
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertTrue(ctx.layout.isSearchFocused)

        ctx.layout.isSearchFocused = false
        ctx.dispatcher.execute(commandId: "vim.search_next")
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertFalse(ctx.layout.isSearchFocused)

        let imageItem = try ctx.store.createItem(title: "Photo", content: "", kind: .image)
        XCTAssertTrue(ctx.dispatcher.selectItem(imageItem.item.id))
        ctx.layout.isSearchFocused = false
        ctx.dispatcher.execute(commandId: "vim.search_forward")
        XCTAssertEqual(ctx.layout.vimSearchDirection, .forward)
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertTrue(ctx.layout.isSearchFocused)

        ctx.layout.isSearchFocused = false
        ctx.dispatcher.execute(commandId: "vim.search_prev")
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertFalse(ctx.layout.isSearchFocused)

        let note = try ctx.store.createItem(
            title: "Vim Search Note",
            content: "alpha mid alpha tail alpha",
            kind: .markdown
        )
        XCTAssertTrue(ctx.dispatcher.selectItem(note.item.id))
        ctx.layout.isEditorFocused = true

        let tokenBeforeOpen = ctx.layout.editorFindFocusToken
        ctx.dispatcher.execute(commandId: "vim.search_next")
        XCTAssertTrue(ctx.layout.isEditorFindPresented)
        XCTAssertFalse(ctx.layout.isEditorReplacePresented)
        XCTAssertFalse(ctx.layout.isEditorFocused)
        XCTAssertGreaterThan(ctx.layout.editorFindFocusToken, tokenBeforeOpen)

        ctx.layout.closeEditorFind()
        ctx.layout.isEditorFocused = true
        let tokenBeforePrevOpen = ctx.layout.editorFindFocusToken
        ctx.dispatcher.execute(commandId: "vim.search_prev")
        XCTAssertTrue(ctx.layout.isEditorFindPresented)
        XCTAssertGreaterThan(ctx.layout.editorFindFocusToken, tokenBeforePrevOpen)

        let tokenBeforeSlash = ctx.layout.editorFindFocusToken
        ctx.layout.openCommandPalette()
        ctx.dispatcher.execute(commandId: "vim.search_forward")
        XCTAssertEqual(ctx.layout.vimSearchDirection, .forward)
        XCTAssertTrue(ctx.layout.isEditorFindPresented)
        XCTAssertFalse(ctx.layout.isEditorReplacePresented)
        XCTAssertFalse(ctx.layout.isSearchFocused)
        XCTAssertFalse(ctx.layout.isCommandPalettePresented)
        XCTAssertGreaterThan(ctx.layout.editorFindFocusToken, tokenBeforeSlash)

        ctx.layout.updateEditorFindQuery("alpha")
        XCTAssertEqual(ctx.layout.editorFindMatchCount, 3)
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 0, length: 5))

        ctx.dispatcher.execute(commandId: "vim.search_next")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 10, length: 5))

        ctx.dispatcher.execute(commandId: "vim.search_next")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 21, length: 5))

        ctx.dispatcher.execute(commandId: "vim.search_prev")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 10, length: 5))

        let tokenBeforeQuestion = ctx.layout.editorFindFocusToken
        ctx.dispatcher.execute(commandId: "vim.search_backward")
        XCTAssertEqual(ctx.layout.vimSearchDirection, .backward)
        XCTAssertTrue(ctx.layout.isEditorFindPresented)
        XCTAssertFalse(ctx.layout.isEditorReplacePresented)
        XCTAssertGreaterThan(ctx.layout.editorFindFocusToken, tokenBeforeQuestion)
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 10, length: 5))

        ctx.dispatcher.execute(commandId: "vim.search_next")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 0, length: 5))

        ctx.dispatcher.execute(commandId: "vim.search_next")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 21, length: 5))

        ctx.dispatcher.execute(commandId: "vim.search_prev")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 0, length: 5))

        let coordinator = TypicaKeymapCoordinator(mode: .vim)
        let executor = TypicaCommandExecutor(onWorkspaceCommand: { commandId in
            ctx.dispatcher.execute(commandId: commandId)
        })
        let buffer = TestableTextBuffer(text: ctx.layout.editorContentDraft)

        _ = try executor.handleKey(HardwareKeyInput(key: "2"), hasMarkedText: false, coordinator: coordinator, target: buffer)
        _ = try executor.handleKey(HardwareKeyInput(key: "n"), hasMarkedText: false, coordinator: coordinator, target: buffer)
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 10, length: 5))

        _ = try executor.handleKey(HardwareKeyInput(key: "2"), hasMarkedText: false, coordinator: coordinator, target: buffer)
        _ = try executor.handleKey(HardwareKeyInput(key: "N"), hasMarkedText: false, coordinator: coordinator, target: buffer)
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 0, length: 5))
    }

    func testVimSearchAndEmacsFindFilePaletteAndLockGuards() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let commandIds = Set(ctx.store.commands.map(\.id))
        let expectedIds = [
            "vim.search_forward",
            "vim.search_backward",
            "vim.search_next",
            "vim.search_prev",
            "emacs.find_file",
        ]
        for id in expectedIds {
            XCTAssertTrue(commandIds.contains(id))
            XCTAssertFalse(CommandPaletteFilter.filter(commands: ctx.store.commands, query: id).isEmpty)
        }

        _ = try ctx.bridge.setupVault(passphrase: "correct horse battery staple")
        let vaultFolder = try ctx.store.createFolder(name: "Vault", isVault: true)
        let secret = try ctx.store.createItem(
            title: "Vault Secret",
            content: "secret needle secret",
            folderId: vaultFolder.id,
            encrypt: true
        )
        let publicNote = try ctx.store.createItem(
            title: "Public Alpha",
            content: "public needle",
            encrypt: false
        )
        XCTAssertTrue(ctx.dispatcher.selectItem(secret.item.id))

        ctx.layout.openCommandPalette()
        ctx.dispatcher.execute(commandId: "emacs.find_file")
        XCTAssertTrue(ctx.layout.isSearchFocused)
        XCTAssertFalse(ctx.layout.isCommandPalettePresented)
        XCTAssertEqual(ctx.layout.lastDispatchedCommandId, "emacs.find_file")

        ctx.layout.isSearchFocused = false
        let emacsCoordinator = TypicaKeymapCoordinator(mode: .emacs)
        let executor = TypicaCommandExecutor(onWorkspaceCommand: { commandId in
            ctx.dispatcher.execute(commandId: commandId)
        })
        let buffer = TestableTextBuffer(text: ctx.layout.editorContentDraft)
        _ = try executor.handleKey(HardwareKeyInput(key: "x", ctrl: true), hasMarkedText: false, coordinator: emacsCoordinator, target: buffer)
        _ = try executor.handleKey(HardwareKeyInput(key: "f", ctrl: true), hasMarkedText: false, coordinator: emacsCoordinator, target: buffer)
        XCTAssertTrue(ctx.layout.isSearchFocused)

        ctx.dispatcher.execute(commandId: "vim.search_backward")
        XCTAssertEqual(ctx.layout.vimSearchDirection, .backward)
        ctx.layout.updateEditorFindQuery("needle")
        XCTAssertEqual(ctx.layout.editorFindMatchCount, 1)

        ctx.dispatcher.execute(commandId: "app.lock_vault")
        XCTAssertFalse(ctx.store.vaultUnlocked)
        XCTAssertTrue(ctx.layout.editorDraftLocked)
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertEqual(ctx.layout.editorFindMatchCount, 0)

        let vaultFocusToken = ctx.layout.editorFindFocusToken
        ctx.layout.isSearchFocused = false
        ctx.dispatcher.execute(commandId: "vim.search_next")
        ctx.dispatcher.execute(commandId: "vim.search_prev")
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertFalse(ctx.layout.isSearchFocused)
        XCTAssertEqual(ctx.layout.editorFindFocusToken, vaultFocusToken)

        ctx.dispatcher.execute(commandId: "vim.search_forward")
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertTrue(ctx.layout.isSearchFocused)
        XCTAssertEqual(ctx.layout.editorFindFocusToken, vaultFocusToken)

        ctx.layout.isSearchFocused = false
        ctx.dispatcher.execute(commandId: "emacs.find_file")
        XCTAssertTrue(ctx.layout.isSearchFocused)
        XCTAssertFalse(ctx.store.vaultUnlocked)
        XCTAssertTrue(ctx.layout.editorDraftLocked)
        ctx.store.performSearch("needle")
        XCTAssertFalse(ctx.store.searchHits.contains(where: { $0.itemId == secret.item.id }))
        XCTAssertTrue(ctx.store.searchHits.contains(where: { $0.itemId == publicNote.item.id }))

        XCTAssertTrue(ctx.dispatcher.selectItem(publicNote.item.id))
        ctx.layout.isSearchFocused = false
        try ctx.store.setLocalPin("1234")
        ctx.dispatcher.execute(commandId: "app.lock_app")
        XCTAssertTrue(ctx.store.isAppLocked)
        XCTAssertEqual(ctx.layout.vimSearchDirection, .forward)

        let appLockFocusToken = ctx.layout.editorFindFocusToken
        for cmd in expectedIds {
            ctx.dispatcher.execute(commandId: cmd)
        }
        XCTAssertFalse(ctx.layout.isEditorFindPresented)
        XCTAssertFalse(ctx.layout.isSearchFocused)
        XCTAssertEqual(ctx.layout.editorFindFocusToken, appLockFocusToken)
        XCTAssertNotEqual(ctx.layout.lastDispatchedCommandId, "emacs.find_file")
    }

    func testVimBackwardSearchPromptSelectsPrecedingMatchWrapsAndSubmitsBackwardUntilReset() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let note = try ctx.store.createItem(
            title: "Backward Prompt Note",
            content: "lead alpha middle alpha tail alpha end",
            kind: .markdown
        )
        XCTAssertTrue(ctx.dispatcher.selectItem(note.item.id))

        ctx.layout.editorSelectionStart = 14
        ctx.layout.editorSelectionLength = 0

        ctx.dispatcher.execute(commandId: "vim.search_backward")
        XCTAssertEqual(ctx.layout.vimSearchDirection, .backward)
        XCTAssertTrue(ctx.layout.isEditorFindPresented)
        XCTAssertTrue(ctx.layout.isEditorFindPromptBackward)

        ctx.layout.updateEditorFindQuery("alpha")
        XCTAssertEqual(ctx.layout.editorFindMatchCount, 3)
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 5, length: 5))
        XCTAssertEqual(ctx.layout.editorSelectionStart, 5)
        XCTAssertEqual(ctx.layout.editorSelectionLength, 5)

        let submit1 = TypicaWorkspaceView.dispatchEditorFindSubmit(
            isBackwardPrompt: ctx.layout.isEditorFindPromptBackward,
            dispatcher: ctx.dispatcher
        )
        XCTAssertEqual(submit1, "editor.find_prev")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 29, length: 5))

        let submit2 = TypicaWorkspaceView.dispatchEditorFindSubmit(
            isBackwardPrompt: ctx.layout.isEditorFindPromptBackward,
            dispatcher: ctx.dispatcher
        )
        XCTAssertEqual(submit2, "editor.find_prev")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 18, length: 5))

        ctx.layout.closeEditorFind()
        XCTAssertFalse(ctx.layout.isEditorFindPromptBackward)

        ctx.layout.editorSelectionStart = 2
        ctx.layout.editorSelectionLength = 0
        ctx.layout.editorFindQuery = ""
        ctx.dispatcher.execute(commandId: "vim.search_backward")
        XCTAssertTrue(ctx.layout.isEditorFindPromptBackward)
        ctx.layout.updateEditorFindQuery("alpha")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 29, length: 5))
        XCTAssertEqual(ctx.layout.editorSelectionStart, 29)

        ctx.layout.editorSelectionStart = 14
        ctx.layout.editorSelectionLength = 0
        ctx.layout.editorFindQuery = ""
        ctx.dispatcher.execute(commandId: "editor.find")
        XCTAssertFalse(ctx.layout.isEditorFindPromptBackward)
        ctx.layout.updateEditorFindQuery("alpha")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 18, length: 5))
        let forwardSubmit = TypicaWorkspaceView.dispatchEditorFindSubmit(
            isBackwardPrompt: ctx.layout.isEditorFindPromptBackward,
            dispatcher: ctx.dispatcher
        )
        XCTAssertEqual(forwardSubmit, "editor.find_next")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 29, length: 5))

        ctx.dispatcher.execute(commandId: "vim.search_backward")
        XCTAssertTrue(ctx.layout.isEditorFindPromptBackward)
        ctx.dispatcher.execute(commandId: "vim.search_forward")
        XCTAssertFalse(ctx.layout.isEditorFindPromptBackward)

        ctx.dispatcher.execute(commandId: "vim.search_backward")
        XCTAssertTrue(ctx.layout.isEditorFindPromptBackward)
        ctx.dispatcher.execute(commandId: "emacs.isearch_forward")
        XCTAssertFalse(ctx.layout.isEditorFindPromptBackward)

        ctx.dispatcher.execute(commandId: "vim.search_backward")
        XCTAssertTrue(ctx.layout.isEditorFindPromptBackward)
        ctx.dispatcher.execute(commandId: "emacs.isearch_backward")
        XCTAssertFalse(ctx.layout.isEditorFindPromptBackward)
    }

    func testVimSearchPrevEmptyQueryPromptSubmitsBackwardWithoutMutatingForwardDirection() throws {
        let ctx = try makeWorkspace()
        defer { try? FileManager.default.removeItem(at: ctx.tempDir) }

        let note = try ctx.store.createItem(
            title: "Vim N Empty Query Note",
            content: "lead alpha middle alpha tail alpha end",
            kind: .markdown
        )
        XCTAssertTrue(ctx.dispatcher.selectItem(note.item.id))

        XCTAssertEqual(ctx.layout.vimSearchDirection, .forward)
        XCTAssertTrue(ctx.layout.editorFindQuery.isEmpty)
        ctx.layout.editorSelectionStart = 14
        ctx.layout.editorSelectionLength = 0

        ctx.dispatcher.execute(commandId: "vim.search_prev")
        XCTAssertEqual(ctx.layout.vimSearchDirection, .forward)
        XCTAssertTrue(ctx.layout.isEditorFindPresented)
        XCTAssertTrue(ctx.layout.isEditorFindPromptBackward)

        ctx.layout.updateEditorFindQuery("alpha")
        XCTAssertEqual(ctx.layout.editorFindMatchCount, 3)
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 5, length: 5))
        XCTAssertEqual(ctx.layout.editorSelectionStart, 5)
        XCTAssertEqual(ctx.layout.editorSelectionLength, 5)

        let submit1 = TypicaWorkspaceView.dispatchEditorFindSubmit(
            isBackwardPrompt: ctx.layout.isEditorFindPromptBackward,
            dispatcher: ctx.dispatcher
        )
        XCTAssertEqual(submit1, "editor.find_prev")
        XCTAssertEqual(ctx.layout.vimSearchDirection, .forward)
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 29, length: 5))

        let submit2 = TypicaWorkspaceView.dispatchEditorFindSubmit(
            isBackwardPrompt: ctx.layout.isEditorFindPromptBackward,
            dispatcher: ctx.dispatcher
        )
        XCTAssertEqual(submit2, "editor.find_prev")
        XCTAssertEqual(ctx.layout.vimSearchDirection, .forward)
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 18, length: 5))

        ctx.dispatcher.execute(commandId: "vim.search_next")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 29, length: 5))

        ctx.dispatcher.execute(commandId: "vim.search_prev")
        XCTAssertEqual(ctx.layout.editorFindActiveMatchRange, NSRange(location: 18, length: 5))
        XCTAssertEqual(ctx.layout.vimSearchDirection, .forward)
    }
}

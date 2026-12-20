import CoreText
import Foundation
import SwiftUI
import XCTest
import TypicaCore
import TypicaFFI
@testable import TypicaEditor

#if canImport(AppKit)
import AppKit
#elseif canImport(UIKit)
import UIKit
#endif

@MainActor
private final class MockInputSourceController: InputSourceControlling {
    var current: InputSourceDescriptor
    var asciiID: String?
    var selectCalls: [String] = []

    init(
        current: InputSourceDescriptor,
        asciiID: String? = "com.apple.keylayout.ABC"
    ) {
        self.current = current
        self.asciiID = asciiID
    }

    func currentInputSource() -> InputSourceDescriptor? {
        current
    }

    func asciiInputSourceID() -> String? {
        asciiID
    }

    @discardableResult
    func selectInputSource(id: String) -> Bool {
        selectCalls.append(id)
        let isAscii = id == asciiID || id.hasPrefix("com.apple.keylayout.")
        current = InputSourceDescriptor(
            id: id,
            isASCIICapable: isAscii,
            isKeyboardLayout: isAscii
        )
        return true
    }
}

@MainActor
final class TypicaEditorTests: XCTestCase {
    func testMarkdownSpanMappingPreservesPureMarkdownAndActiveLineSyntaxReveal() throws {
        let source = "# Heading One\n\nBody **bold** and `code` with [link](https://example.com) and ~~strike~~.\n\n> Quoted line"
        let doc = FfiMarkdownDocument.parse(source: source)
        let theme = WorkspaceTheme.fallbackLight
        let mapper = MarkdownAttributeMapper()

        let line2Offset = (source as NSString).range(of: "Body").location
        let attrInactive = mapper.attributedString(
            for: source,
            document: doc,
            theme: theme,
            activeSelection: NSRange(location: line2Offset, length: 0)
        )

        XCTAssertEqual(attrInactive.string, source)
        XCTAssertEqual((attrInactive.string as NSString).length, Int(doc.utf16Len()))

        let headingHashHidden = attrInactive.attribute(TypicaAttributedKeys.syntaxHidden, at: 0, effectiveRange: nil) as? Bool
        XCTAssertEqual(headingHashHidden, true)

        let headingWordRange = (source as NSString).range(of: "Heading")
        let headingFont = attrInactive.attribute(.font, at: headingWordRange.location, effectiveRange: nil) as? TypicaPlatformFont
        XCTAssertNotNil(headingFont)
        XCTAssertGreaterThan(headingFont?.pointSize ?? 0, CGFloat(theme.typography.fontSize))

        let boldMarkerRange = (source as NSString).range(of: "**bold**")
        let boldMarkerHidden = attrInactive.attribute(TypicaAttributedKeys.syntaxHidden, at: boldMarkerRange.location, effectiveRange: nil) as? Bool
        XCTAssertEqual(boldMarkerHidden, false)

        let boldWordRange = (source as NSString).range(of: "bold")
        let boldFont = attrInactive.attribute(.font, at: boldWordRange.location, effectiveRange: nil) as? TypicaPlatformFont
        XCTAssertNotNil(boldFont)
        #if canImport(AppKit)
        XCTAssertTrue(boldFont?.fontDescriptor.symbolicTraits.contains(.bold) == true)
        #elseif canImport(UIKit)
        XCTAssertTrue(boldFont?.fontDescriptor.symbolicTraits.contains(.traitBold) == true)
        #endif

        let codeWordRange = (source as NSString).range(of: "code")
        let codeBg = attrInactive.attribute(.backgroundColor, at: codeWordRange.location, effectiveRange: nil)
        XCTAssertNotNil(codeBg)

        let linkWordRange = (source as NSString).range(of: "link")
        let linkAttr = attrInactive.attribute(.link, at: linkWordRange.location, effectiveRange: nil)
        XCTAssertNotNil(linkAttr)

        let strikeWordRange = (source as NSString).range(of: "strike")
        let strikeStyle = attrInactive.attribute(.strikethroughStyle, at: strikeWordRange.location, effectiveRange: nil) as? Int
        XCTAssertEqual(strikeStyle, NSUnderlineStyle.single.rawValue)

        let attrHeadingActive = mapper.attributedString(
            for: source,
            document: doc,
            theme: theme,
            activeSelection: NSRange(location: 2, length: 0)
        )
        let headingHashRevealed = attrHeadingActive.attribute(TypicaAttributedKeys.syntaxHidden, at: 0, effectiveRange: nil) as? Bool
        XCTAssertEqual(headingHashRevealed, false)
        let boldMarkerNowHidden = attrHeadingActive.attribute(TypicaAttributedKeys.syntaxHidden, at: boldMarkerRange.location, effectiveRange: nil) as? Bool
        XCTAssertEqual(boldMarkerNowHidden, true)
    }

    func testIncrementalUtf16EditWithEmojiAndHeadingPreservesUtf16Alignment() throws {
        let initial = "# 🚀 Title\n\n**bold**"
        let doc = FfiMarkdownDocument.parse(source: initial)
        let targetRange = (initial as NSString).range(of: "Title")
        let update = try doc.applyUtf16Edit(
            utf16Start: UInt32(targetRange.location),
            utf16End: UInt32(targetRange.location + targetRange.length),
            replacement: "中文Note"
        )
        XCTAssertEqual(update.source, "# 🚀 中文Note\n\n**bold**")

        let mapper = MarkdownAttributeMapper()
        let attr = mapper.attributedString(
            for: update.source,
            document: doc,
            theme: .fallbackLight,
            activeSelection: NSRange(location: 0, length: 0)
        )
        XCTAssertEqual(attr.string, update.source)
        let noteRange = (update.source as NSString).range(of: "中文Note")
        let noteFont = attr.attribute(.font, at: noteRange.location, effectiveRange: nil) as? TypicaPlatformFont
        XCTAssertGreaterThan(noteFont?.pointSize ?? 0, CGFloat(WorkspaceTheme.fallbackLight.typography.fontSize))
    }

    func testTypographyTokensParagraphStyleCjkFallbackAndAutoSpacing() throws {
        let base = WorkspaceTheme.fallbackLight
        let customTypography = WorkspaceThemeTypography(
            proseFont: "Charter, Georgia, serif",
            uiFont: "-apple-system, sans-serif",
            monoFont: "Menlo, monospace",
            cjkFallbackFont: "PingFang SC, Hiragino Sans, sans-serif",
            fontSize: 18.0,
            lineHeightMultiple: 1.75,
            paragraphSpacing: 14.0,
            letterSpacing: 0.4,
            maxLineWidthChars: 68,
            cjkLatinAutoSpacing: true
        )
        let spacedTheme = WorkspaceTheme(
            version: base.version,
            id: base.id,
            name: base.name,
            appearance: base.appearance,
            tokens: base.tokens,
            typography: customTypography,
            syntax: base.syntax
        )

        let text = "这是Swift和123混合文本"
        let doc = FfiMarkdownDocument.parse(source: text)
        let mapper = MarkdownAttributeMapper()
        let attr = mapper.attributedString(
            for: text,
            document: doc,
            theme: spacedTheme,
            activeSelection: NSRange(location: 0, length: 0)
        )

        XCTAssertEqual(attr.string, text)

        let pStyle = attr.attribute(.paragraphStyle, at: 0, effectiveRange: nil) as? NSParagraphStyle
        XCTAssertEqual(Double(pStyle?.lineHeightMultiple ?? 0), 1.75, accuracy: 0.01)
        XCTAssertEqual(Double(pStyle?.paragraphSpacing ?? 0), 14.0, accuracy: 0.01)

        let resolvedFont = mapper.resolveBaseProseFont(typography: customTypography)
        let cascade = CTFontDescriptorCopyAttribute(
            resolvedFont.fontDescriptor as CTFontDescriptor,
            kCTFontCascadeListAttribute
        ) as? [CTFontDescriptor]
        XCTAssertFalse((cascade ?? []).isEmpty)

        let boundaries = MarkdownAttributeMapper.cjkLatinBoundaryLocations(in: text)
        XCTAssertEqual(boundaries.count, 4)
        for loc in boundaries {
            let kern = attr.attribute(.kern, at: loc, effectiveRange: nil) as? CGFloat
            XCTAssertGreaterThan(Double(kern ?? 0), 0.4)
        }

        let noAutoSpacingTypography = WorkspaceThemeTypography(
            proseFont: customTypography.proseFont,
            uiFont: customTypography.uiFont,
            monoFont: customTypography.monoFont,
            cjkFallbackFont: customTypography.cjkFallbackFont,
            fontSize: customTypography.fontSize,
            lineHeightMultiple: customTypography.lineHeightMultiple,
            paragraphSpacing: customTypography.paragraphSpacing,
            letterSpacing: customTypography.letterSpacing,
            maxLineWidthChars: customTypography.maxLineWidthChars,
            cjkLatinAutoSpacing: false
        )
        let noAutoTheme = WorkspaceTheme(
            version: base.version,
            id: base.id,
            name: base.name,
            appearance: base.appearance,
            tokens: base.tokens,
            typography: noAutoSpacingTypography,
            syntax: base.syntax
        )
        let attrNoAuto = mapper.attributedString(
            for: text,
            document: doc,
            theme: noAutoTheme,
            activeSelection: NSRange(location: 0, length: 0)
        )
        let kernNoAuto = attrNoAuto.attribute(.kern, at: boundaries[0], effectiveRange: nil) as? CGFloat
        XCTAssertEqual(Double(kernNoAuto ?? 0), 0.4, accuracy: 0.01)

        let wideMeasure = mapper.readableMeasureWidth(for: customTypography)
        XCTAssertGreaterThan(wideMeasure, 400)
        let centeredInset = mapper.horizontalContainerInset(containerWidth: 1200, typography: customTypography)
        XCTAssertGreaterThan(centeredInset, 24)
        let narrowInset = mapper.horizontalContainerInset(containerWidth: 320, typography: customTypography)
        XCTAssertEqual(narrowInset, 24)
    }

    func testHasMarkedTextBypassesKeymapInterceptionAndPreservesImeComposition() throws {
        let mockController = MockInputSourceController(
            current: InputSourceDescriptor(
                id: "com.apple.inputmethod.SCIM.ITABC",
                isASCIICapable: false,
                isKeyboardLayout: false
            )
        )
        let imeCoordinator = VimInputSourceCoordinator(controller: mockController)
        let coordinator = TypicaKeymapCoordinator(
            mode: .vim,
            inputSourceCoordinator: imeCoordinator
        )
        let target = TestableTextBuffer(text: "hello world")
        let executor = TypicaCommandExecutor()

        _ = try executor.handleKey(
            HardwareKeyInput(key: "i"),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(coordinator.vimMode, .insert)

        let escWhileMarked = try executor.handleKey(
            HardwareKeyInput(key: "escape"),
            hasMarkedText: true,
            coordinator: coordinator,
            target: target
        )
        XCTAssertFalse(escWhileMarked.consumed)
        XCTAssertTrue(escWhileMarked.invocations.isEmpty)
        XCTAssertNil(escWhileMarked.imeSignal)
        XCTAssertEqual(coordinator.vimMode, .insert)
        XCTAssertTrue(mockController.selectCalls.isEmpty)

        let ctrlBracketWhileMarked = try executor.handleKey(
            HardwareKeyInput(key: "[", ctrl: true),
            hasMarkedText: true,
            coordinator: coordinator,
            target: target
        )
        XCTAssertFalse(ctrlBracketWhileMarked.consumed)
        XCTAssertEqual(coordinator.vimMode, .insert)

        coordinator.setMode(.emacs)
        let emacsWhileMarked = try executor.handleKey(
            HardwareKeyInput(key: "x", ctrl: true),
            hasMarkedText: true,
            coordinator: coordinator,
            target: target
        )
        XCTAssertFalse(emacsWhileMarked.consumed)
        XCTAssertNil(emacsWhileMarked.pendingHint)

        #if canImport(AppKit)
        let container = TypicaTextKit2View.makePlatformContainer(
            initialText: "你好",
            theme: .fallbackLight,
            keymapMode: .vim
        )
        let textView = container.textView
        XCTAssertNotNil(textView.textLayoutManager)
        XCTAssertNotNil(textView.textContentStorage)
        XCTAssertTrue(textView.textLayoutManager === container.textLayoutManager)
        XCTAssertTrue(textView.textContentStorage === container.textContentStorage)
        XCTAssertTrue(textView.textLayoutManager?.textContentManager === container.textContentStorage)

        let docForMarked = FfiMarkdownDocument.parse(source: "你好世界")
        if let storage = textView.textStorage {
            storage.replaceCharacters(in: NSRange(location: 0, length: storage.length), with: "你好世界")
            let sentinelKey = NSAttributedString.Key("io.damao.typica.testMarked")
            let markedRange = NSRange(location: 2, length: 2)
            storage.addAttribute(sentinelKey, value: "active-ime", range: markedRange)
            MarkdownAttributeMapper().applyAttributes(
                to: storage,
                document: docForMarked,
                theme: .fallbackLight,
                activeSelection: NSRange(location: 4, length: 0),
                preservingMarkedRange: markedRange
            )
            XCTAssertEqual(storage.attribute(sentinelKey, at: 2, effectiveRange: nil) as? String, "active-ime")
            XCTAssertNil(storage.attribute(sentinelKey, at: 0, effectiveRange: nil))
            XCTAssertTrue(textView.textLayoutManager === container.textLayoutManager)
        }

        _ = try textView.keymapCoordinator.processKey(
            HardwareKeyInput(key: "i"),
            hasMarkedText: false
        )
        XCTAssertEqual(textView.keymapCoordinator.vimMode, .insert)

        final class SilentCancelTextViewDelegate: NSObject, NSTextViewDelegate {
            var handledSelectors: [Selector] = []

            func textView(_ textView: NSTextView, doCommandBy commandSelector: Selector) -> Bool {
                if commandSelector == #selector(NSResponder.cancelOperation(_:))
                    || commandSelector == #selector(NSResponder.complete(_:)) {
                    handledSelectors.append(commandSelector)
                    return true
                }
                return false
            }
        }

        let silentDelegate = SilentCancelTextViewDelegate()
        textView.delegate = silentDelegate

        textView.setMarkedText(
            "nihao",
            selectedRange: NSRange(location: 5, length: 0),
            replacementRange: NSRange(location: NSNotFound, length: 0)
        )
        XCTAssertTrue(textView.hasMarkedText())

        if let escEvent = NSEvent.keyEvent(
            with: .keyDown,
            location: .zero,
            modifierFlags: [],
            timestamp: 0,
            windowNumber: 0,
            context: nil,
            characters: "\u{1b}",
            charactersIgnoringModifiers: "\u{1b}",
            isARepeat: false,
            keyCode: 53
        ) {
            textView.keyDown(with: escEvent)
        }
        XCTAssertEqual(textView.keymapCoordinator.vimMode, .insert)
        XCTAssertFalse(silentDelegate.handledSelectors.isEmpty)
        textView.delegate = nil
        #endif
    }

    func testDefaultVimInputSourceCoordinatorUsesNoOpUnderXCTest() throws {
        let coordinator = TypicaKeymapCoordinator(mode: .vim)
        XCTAssertTrue(coordinator.inputSourceCoordinator.usesNoOpController)
        _ = try coordinator.processKey(HardwareKeyInput(key: "i"), hasMarkedText: false)
        XCTAssertEqual(coordinator.vimMode, .insert)
        _ = try coordinator.processKey(HardwareKeyInput(key: "Escape"), hasMarkedText: false)
        XCTAssertEqual(coordinator.vimMode, .normal)
        XCTAssertNil(coordinator.inputSourceCoordinator.savedNonASCIIInputSourceID)
    }

    func testMacOSTisInputSourceCoordinatorSavesSwitchesAndRestoresOnVimTransitions() throws {
        let pinyin = InputSourceDescriptor(
            id: "com.apple.inputmethod.SCIM.ITABC",
            isASCIICapable: false,
            isKeyboardLayout: false
        )
        let mockController = MockInputSourceController(current: pinyin)
        let imeCoordinator = VimInputSourceCoordinator(controller: mockController)
        let coordinator = TypicaKeymapCoordinator(
            mode: .vim,
            inputSourceCoordinator: imeCoordinator
        )
        let target = TestableTextBuffer(text: "alpha beta")
        let executor = TypicaCommandExecutor()

        _ = try executor.handleKey(
            HardwareKeyInput(key: "i"),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(coordinator.vimMode, .insert)
        XCTAssertNil(imeCoordinator.savedNonASCIIInputSourceID)

        let leaveEsc = try executor.handleKey(
            HardwareKeyInput(key: "escape"),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(leaveEsc.imeSignal, .switchToAsciiAndSave)
        XCTAssertEqual(coordinator.vimMode, .normal)
        XCTAssertEqual(imeCoordinator.savedNonASCIIInputSourceID, "com.apple.inputmethod.SCIM.ITABC")
        XCTAssertEqual(mockController.current.id, "com.apple.keylayout.ABC")
        XCTAssertEqual(mockController.selectCalls, ["com.apple.keylayout.ABC"])

        let enterInsert = try executor.handleKey(
            HardwareKeyInput(key: "a"),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(enterInsert.imeSignal, .restoreSavedInputSource)
        XCTAssertEqual(coordinator.vimMode, .insert)
        XCTAssertNil(imeCoordinator.savedNonASCIIInputSourceID)
        XCTAssertEqual(mockController.current.id, "com.apple.inputmethod.SCIM.ITABC")
        XCTAssertEqual(
            mockController.selectCalls,
            ["com.apple.keylayout.ABC", "com.apple.inputmethod.SCIM.ITABC"]
        )

        let leaveCtrlBracket = try executor.handleKey(
            HardwareKeyInput(key: "[", ctrl: true),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(leaveCtrlBracket.imeSignal, .switchToAsciiAndSave)
        XCTAssertEqual(mockController.current.id, "com.apple.keylayout.ABC")

        coordinator.setMode(.default)
        XCTAssertEqual(mockController.current.id, "com.apple.inputmethod.SCIM.ITABC")

        let asciiOnlyController = MockInputSourceController(
            current: InputSourceDescriptor(
                id: "com.apple.keylayout.ABC",
                isASCIICapable: true,
                isKeyboardLayout: true
            )
        )
        let asciiIme = VimInputSourceCoordinator(controller: asciiOnlyController)
        let asciiCoordinator = TypicaKeymapCoordinator(
            mode: .vim,
            inputSourceCoordinator: asciiIme
        )
        _ = try asciiCoordinator.processKey(HardwareKeyInput(key: "i"), hasMarkedText: false)
        _ = try asciiCoordinator.processKey(HardwareKeyInput(key: "escape"), hasMarkedText: false)
        XCTAssertNil(asciiIme.savedNonASCIIInputSourceID)
        XCTAssertTrue(asciiOnlyController.selectCalls.isEmpty)
        _ = try asciiCoordinator.processKey(HardwareKeyInput(key: "i"), hasMarkedText: false)
        XCTAssertTrue(asciiOnlyController.selectCalls.isEmpty)
    }

    func testVimFfiCommandInvocationsCountsOperatorsMotionsTextObjectsAndRegisters() throws {
        var workspaceCommands: [String] = []
        let coordinator = TypicaKeymapCoordinator(mode: .vim)
        let target = TestableTextBuffer(text: "one two three\nline2\nline3\nline4\nline5")
        let executor = TypicaCommandExecutor(onWorkspaceCommand: { workspaceCommands.append($0) })

        let r3 = try executor.handleKey(HardwareKeyInput(key: "3"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(r3.pendingHint, "3")
        let r3j = try executor.handleKey(HardwareKeyInput(key: "j"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(r3j.invocations.first?.commandId, "vim.move_down")
        XCTAssertEqual(r3j.invocations.first?.count, 3)
        let line3Start = (target.text as NSString).range(of: "line4").location
        XCTAssertEqual(target.selectedUTF16Range.location, line3Start)

        _ = try executor.handleKey(HardwareKeyInput(key: "g"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "g"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range.location, 0)

        let dw1 = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(dw1.pendingHint, "d")
        let dw2 = try executor.handleKey(HardwareKeyInput(key: "w"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(dw2.invocations.first?.operator, .delete)
        XCTAssertEqual(dw2.invocations.first?.target, .motion(motion: .wordForward))
        XCTAssertTrue(target.text.hasPrefix("two three"))
        XCTAssertEqual(executor.registers["\""], "one ")

        _ = try executor.handleKey(HardwareKeyInput(key: "p"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertTrue(target.text.contains("one "))

        _ = try executor.handleKey(HardwareKeyInput(key: "u"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertTrue(target.text.hasPrefix("two three"))

        _ = try executor.handleKey(HardwareKeyInput(key: "f"), hasMarkedText: false, coordinator: coordinator, target: target)
        let fx = try executor.handleKey(HardwareKeyInput(key: "r"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(fx.invocations.first?.charArg, "r")
        let expectedR = (target.text as NSString).range(of: "r").location
        XCTAssertEqual(target.selectedUTF16Range.location, expectedR)

        target.text = "say (hello world) ok"
        target.selectedUTF16Range = NSRange(location: 6, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "i"), hasMarkedText: false, coordinator: coordinator, target: target)
        let diParen = try executor.handleKey(HardwareKeyInput(key: "("), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(diParen.invocations.first?.target, .textObject(textObject: FfiVimTextObject(scope: .inner, kind: .parens)))
        XCTAssertEqual(target.text, "say () ok")

        _ = try executor.handleKey(HardwareKeyInput(key: ":"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(coordinator.vimMode, .command)
        _ = try executor.handleKey(HardwareKeyInput(key: "w"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(coordinator.commandBuffer, "w")
        let exEnter = try executor.handleKey(HardwareKeyInput(key: "enter"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(exEnter.invocations.first?.commandId, "vim.ex_command")
        XCTAssertEqual(exEnter.invocations.first?.textArg, "w")
        XCTAssertEqual(workspaceCommands, ["item.save"])

        target.text = "alpha\nbeta\ngamma"
        target.selectedUTF16Range = NSRange(location: 0, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "\""), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "a"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "y"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "y"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(executor.registers["a"], "alpha\n")

        _ = try executor.handleKey(HardwareKeyInput(key: "j"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "alpha\ngamma")

        _ = try executor.handleKey(HardwareKeyInput(key: "\""), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "a"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "P"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "alpha\nalpha\ngamma")

        _ = try executor.handleKey(HardwareKeyInput(key: "r"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "Z"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertTrue(target.text.contains("Zlpha"))
    }

    func testEmacsChordsAndCustomArgsJsonDispatch() throws {
        var workspaceCommands: [String] = []
        var capturedArgs: [String: Any]?
        let coordinator = TypicaKeymapCoordinator(mode: .emacs)
        let target = TestableTextBuffer(text: "hello emacs\nsecond line")
        let executor = TypicaCommandExecutor(
            onWorkspaceCommand: { workspaceCommands.append($0) },
            onInvocation: { _, args in
                if let args {
                    capturedArgs = args
                }
            }
        )

        _ = try executor.handleKey(HardwareKeyInput(key: "u", ctrl: true), hasMarkedText: false, coordinator: coordinator, target: target)
        let moveForward = try executor.handleKey(HardwareKeyInput(key: "f", ctrl: true), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(moveForward.invocations.first?.commandId, "emacs.move_forward_char")
        XCTAssertEqual(moveForward.invocations.first?.count, 4)
        XCTAssertEqual(target.selectedUTF16Range.location, 4)

        _ = try executor.handleKey(HardwareKeyInput(key: "k", ctrl: true), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "hell\nsecond line")

        _ = try executor.handleKey(HardwareKeyInput(key: "y", ctrl: true), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "hello emacs\nsecond line")

        let cx1 = try executor.handleKey(HardwareKeyInput(key: "x", ctrl: true), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(cx1.pendingHint, "C-x")
        let cx2 = try executor.handleKey(HardwareKeyInput(key: "s", ctrl: true), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(cx2.invocations.first?.commandId, "emacs.save_buffer")
        XCTAssertTrue(workspaceCommands.contains("emacs.save_buffer"))

        let mx = try executor.handleKey(HardwareKeyInput(key: "x", alt: true), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(mx.invocations.first?.commandId, "emacs.execute_extended_command")
        XCTAssertTrue(workspaceCommands.contains("emacs.execute_extended_command"))

        let isearchForward = try executor.handleKey(HardwareKeyInput(key: "s", ctrl: true), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(isearchForward.invocations.first?.commandId, "emacs.isearch_forward")
        XCTAssertTrue(workspaceCommands.contains("emacs.isearch_forward"))

        let isearchBackward = try executor.handleKey(HardwareKeyInput(key: "r", ctrl: true), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(isearchBackward.invocations.first?.commandId, "emacs.isearch_backward")
        XCTAssertTrue(workspaceCommands.contains("emacs.isearch_backward"))

        let overridesJson = "{\"version\":1,\"presets\":{\"emacs\":{\"bindings\":[{\"keys\":\"Ctrl+Alt+t\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"Typica\",\"url\":\"https://example.com\"}}]}}}"
        try coordinator.setOverridesJson(overridesJson)
        target.text = ""
        target.selectedUTF16Range = NSRange(location: 0, length: 0)
        let customRes = try executor.handleKey(
            HardwareKeyInput(key: "t", ctrl: true, alt: true),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(customRes.invocations.first?.commandId, "editor.insert_link")
        XCTAssertNotNil(customRes.invocations.first?.argsJson)
        XCTAssertEqual(capturedArgs?["text"] as? String, "Typica")
        XCTAssertEqual(target.text, "[Typica](https://example.com)")

        #if canImport(AppKit)
        if let ctrlBracketEvent = NSEvent.keyEvent(
            with: .keyDown,
            location: .zero,
            modifierFlags: [.control],
            timestamp: 0,
            windowNumber: 0,
            context: nil,
            characters: "\u{1b}",
            charactersIgnoringModifiers: "[",
            isARepeat: false,
            keyCode: 33
        ) {
            let mapped = HardwareKeyInput.from(event: ctrlBracketEvent)
            XCTAssertEqual(mapped?.key, "[")
            XCTAssertEqual(mapped?.modifiers.ctrl, true)
        }
        if let metaXEvent = NSEvent.keyEvent(
            with: .keyDown,
            location: .zero,
            modifierFlags: [.option],
            timestamp: 0,
            windowNumber: 0,
            context: nil,
            characters: "≈",
            charactersIgnoringModifiers: "x",
            isARepeat: false,
            keyCode: 7
        ) {
            let mapped = HardwareKeyInput.from(event: metaXEvent)
            XCTAssertEqual(mapped?.key, "x")
            XCTAssertEqual(mapped?.modifiers.alt, true)
        }
        if let dollarEvent = NSEvent.keyEvent(
            with: .keyDown,
            location: .zero,
            modifierFlags: [.shift],
            timestamp: 0,
            windowNumber: 0,
            context: nil,
            characters: "$",
            charactersIgnoringModifiers: "4",
            isARepeat: false,
            keyCode: 21
        ) {
            let mapped = HardwareKeyInput.from(event: dollarEvent)
            XCTAssertEqual(mapped?.key, "$")
        }
        #endif
    }

    func testVisualCharacterAndLineMotionsExpandFromMovingHead() throws {
        let coordinator = TypicaKeymapCoordinator(mode: .vim)
        let executor = TypicaCommandExecutor()
        let target = TestableTextBuffer(text: "abcd")

        _ = try executor.handleKey(HardwareKeyInput(key: "v"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 0, length: 1))

        _ = try executor.handleKey(HardwareKeyInput(key: "l"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 0, length: 2))

        _ = try executor.handleKey(HardwareKeyInput(key: "l"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 0, length: 3))

        _ = try executor.handleKey(HardwareKeyInput(key: "h"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 0, length: 2))

        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)

        target.text = "line1\nline2\nline3\nline4"
        target.selectedUTF16Range = NSRange(location: 0, length: 0)

        _ = try executor.handleKey(HardwareKeyInput(key: "V"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 0, length: 6))

        _ = try executor.handleKey(HardwareKeyInput(key: "j"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 0, length: 12))

        _ = try executor.handleKey(HardwareKeyInput(key: "j"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 0, length: 18))

        _ = try executor.handleKey(HardwareKeyInput(key: "k"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 0, length: 12))

        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "line3\nline4")

        target.text = "abcd"
        target.selectedUTF16Range = NSRange(location: 3, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "v"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "h"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "h"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 1, length: 3))
        _ = try executor.handleKey(HardwareKeyInput(key: "l"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 2, length: 2))
        _ = try executor.handleKey(HardwareKeyInput(key: "c"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "ab")
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)
    }

    func testFailedCharSearchAndBracketMotionsLeaveBufferUntouchedForOperators() throws {
        let coordinator = TypicaKeymapCoordinator(mode: .vim)
        let executor = TypicaCommandExecutor()
        let target = TestableTextBuffer(text: "abc")

        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "f"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "z"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "abc")
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 0, length: 0))

        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "t"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "z"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "abc")
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 0, length: 0))

        _ = try executor.handleKey(HardwareKeyInput(key: "c"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "f"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "z"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "abc")
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)

        target.selectedUTF16Range = NSRange(location: 2, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "F"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "z"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "abc")

        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "T"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "z"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "abc")

        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: ";"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "abc")

        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: ","), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "abc")

        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "%"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "abc")

        target.text = "(ab) cd"
        target.selectedUTF16Range = NSRange(location: 0, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "%"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, " cd")

        target.text = "(ab) cd"
        target.selectedUTF16Range = NSRange(location: 3, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "%"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, " cd")
    }

    func testInitialSelectionAndScrollOffsetRestoredOnCreation() throws {
        let lines = (1...80).map { "Line \($0) content for scroll testing" }.joined(separator: "\n")
        var text = lines
        var selectionStart = 120
        var selectionLength = 7
        var scrollOffset = 480.0
        var isFocused = false

        #if canImport(AppKit)
        let editorView = TypicaTextKit2View(
            itemId: "note-initial",
            text: .init(get: { text }, set: { text = $0 }),
            selectionStart: Binding(get: { selectionStart }, set: { selectionStart = $0 }),
            selectionLength: Binding(get: { selectionLength }, set: { selectionLength = $0 }),
            scrollOffset: .init(get: { scrollOffset }, set: { scrollOffset = $0 }),
            isFocused: .init(get: { isFocused }, set: { isFocused = $0 }),
            theme: .fallbackLight,
            keymapMode: .default
        )
        let hosting = NSHostingView(rootView: editorView)
        hosting.frame = NSRect(x: 0, y: 0, width: 640, height: 320)
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.05))

        func findScrollView(in view: NSView) -> NSScrollView? {
            if let sv = view as? NSScrollView, sv.documentView is TypicaMacTextView {
                return sv
            }
            for sub in view.subviews {
                if let found = findScrollView(in: sub) {
                    return found
                }
            }
            return nil
        }

        let scrollView = try XCTUnwrap(findScrollView(in: hosting))
        let macTextView = try XCTUnwrap(scrollView.documentView as? TypicaMacTextView)
        XCTAssertEqual(macTextView.selectedRange(), NSRange(location: 120, length: 7))
        XCTAssertEqual(Double(scrollView.contentView.bounds.origin.y), 480.0, accuracy: 2.0)

        let recreatedContainer = TypicaTextKit2View.makePlatformContainer(
            initialText: lines,
            theme: .fallbackLight,
            keymapMode: .default
        )
        recreatedContainer.scrollView.frame = NSRect(x: 0, y: 0, width: 640, height: 320)
        let recreatedCoordinator = MacTextViewRepresentable.Coordinator(
            itemId: "note-initial",
            initialText: lines,
            theme: .fallbackLight,
            keymapCoordinator: TypicaKeymapCoordinator(mode: .default),
            onTextChange: { _ in },
            onSelectionChange: { _, _ in },
            onScrollChange: { _ in },
            onFocusChange: { _ in },
            onCommand: { _ in }
        )
        recreatedCoordinator.attach(container: recreatedContainer)
        recreatedCoordinator.update(
            itemId: "note-initial",
            text: lines,
            selectionStart: 120,
            selectionLength: 7,
            scrollOffset: 480.0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default
        )
        XCTAssertEqual(recreatedContainer.textView.selectedRange(), NSRange(location: 120, length: 7))
        XCTAssertEqual(Double(recreatedContainer.scrollView.contentView.bounds.origin.y), 480.0, accuracy: 2.0)
        #elseif canImport(UIKit)
        let iosContainer = TypicaTextKit2View.makePlatformContainer(
            initialText: lines,
            theme: .fallbackLight,
            keymapMode: .default
        )
        iosContainer.textView.frame = CGRect(x: 0, y: 0, width: 390, height: 320)
        let iosCoordinator = IOSTextViewRepresentable.Coordinator(
            itemId: "note-initial",
            initialText: lines,
            theme: .fallbackLight,
            keymapCoordinator: TypicaKeymapCoordinator(mode: .default),
            onTextChange: { _ in },
            onSelectionChange: { _, _ in },
            onScrollChange: { _ in },
            onFocusChange: { _ in },
            onCommand: { _ in }
        )
        iosCoordinator.attach(container: iosContainer)
        iosCoordinator.update(
            itemId: "note-initial",
            text: lines,
            selectionStart: 120,
            selectionLength: 7,
            scrollOffset: 480.0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default
        )
        XCTAssertEqual(iosContainer.textView.selectedRange, NSRange(location: 120, length: 7))
        XCTAssertEqual(Double(iosContainer.textView.contentOffset.y), 480.0, accuracy: 2.0)
        #endif
    }

    func testEmacsCtrlEAndCtrlFReachLineEndAndCrossNewlines() throws {
        let coordinator = TypicaKeymapCoordinator(mode: .emacs)
        let executor = TypicaCommandExecutor()
        let target = TestableTextBuffer(text: "abc\ndef")

        _ = try executor.handleKey(HardwareKeyInput(key: "e", ctrl: true), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range.location, 3)

        _ = try executor.handleKey(HardwareKeyInput(key: "f", ctrl: true), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range.location, 4)

        _ = try executor.handleKey(HardwareKeyInput(key: "b", ctrl: true), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range.location, 3)

        _ = try executor.handleKey(HardwareKeyInput(key: "e", ctrl: true), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range.location, 3)

        _ = try executor.handleKey(HardwareKeyInput(key: "n", ctrl: true), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "e", ctrl: true), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range.location, 7)
    }

    func testVimDotRepeatReplaysChangeAndPlainInsertText() throws {
        let coordinator = TypicaKeymapCoordinator(mode: .vim)
        let executor = TypicaCommandExecutor()
        let target = TestableTextBuffer(text: "one two three")

        func sendInsertText(_ text: String) throws {
            for scalar in text.unicodeScalars {
                let key = String(scalar)
                let res = try executor.handleKey(HardwareKeyInput(key: key), hasMarkedText: false, coordinator: coordinator, target: target)
                XCTAssertFalse(res.consumed)
                target.replaceUTF16Range(target.selectedUTF16Range, with: key)
            }
        }

        _ = try executor.handleKey(HardwareKeyInput(key: "c"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "i"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "w"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(coordinator.vimMode, .insert)
        try sendInsertText("X")
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(coordinator.vimMode, .normal)
        XCTAssertEqual(target.text, "X two three")

        _ = try executor.handleKey(HardwareKeyInput(key: "w"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "."), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "X X three")
        XCTAssertEqual(target.selectedUTF16Range.location, 2)

        target.text = "alpha\nbeta"
        target.selectedUTF16Range = NSRange(location: 0, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "i"), hasMarkedText: false, coordinator: coordinator, target: target)
        try sendInsertText("pre-")
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "pre-alpha\nbeta")

        _ = try executor.handleKey(HardwareKeyInput(key: "i"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)

        _ = try executor.handleKey(HardwareKeyInput(key: "j"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "0"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "."), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "pre-alpha\npre-beta")

        target.text = "first\nsecond"
        target.selectedUTF16Range = NSRange(location: 0, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "A"), hasMarkedText: false, coordinator: coordinator, target: target)
        try sendInsertText("!")
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "j"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "."), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "first!\nsecond!")

        target.text = "top\nbottom"
        target.selectedUTF16Range = NSRange(location: 0, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "o"), hasMarkedText: false, coordinator: coordinator, target: target)
        try sendInsertText("mid")
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "j"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "."), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "top\nmid\nbottom\nmid")

        target.text = "abcd"
        target.selectedUTF16Range = NSRange(location: 1, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "i"), hasMarkedText: false, coordinator: coordinator, target: target)
        let fwdDel = try executor.handleKey(HardwareKeyInput(key: "delete"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertFalse(fwdDel.consumed)
        target.replaceUTF16Range(NSRange(location: 1, length: 1), with: "")
        target.selectedUTF16Range = NSRange(location: 1, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "acd")

        _ = try executor.handleKey(HardwareKeyInput(key: "l"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.selectedUTF16Range.location, 1)
        _ = try executor.handleKey(HardwareKeyInput(key: "."), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "ad")

        target.text = "abcdef"
        target.selectedUTF16Range = NSRange(location: 3, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "i"), hasMarkedText: false, coordinator: coordinator, target: target)
        target.replaceUTF16Range(NSRange(location: 2, length: 1), with: "")
        target.replaceUTF16Range(NSRange(location: 2, length: 1), with: "")
        target.selectedUTF16Range = NSRange(location: 2, length: 0)
        try sendInsertText("XY")
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "abXYef")

        target.text = "123456"
        target.selectedUTF16Range = NSRange(location: 3, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "."), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "12XY56")
    }

    func testVimDotRepeatPreservesPriorEditOnCursorOnlyInsertNavigation() throws {
        let coordinator = TypicaKeymapCoordinator(mode: .vim)
        let executor = TypicaCommandExecutor()
        let target = TestableTextBuffer(text: "abcd")

        _ = try executor.handleKey(HardwareKeyInput(key: "i"), hasMarkedText: false, coordinator: coordinator, target: target)
        let resX = try executor.handleKey(HardwareKeyInput(key: "!"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertFalse(resX.consumed)
        target.replaceUTF16Range(target.selectedUTF16Range, with: "!")
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "!abcd")

        target.text = "abcd"
        target.selectedUTF16Range = NSRange(location: 2, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "i"), hasMarkedText: false, coordinator: coordinator, target: target)
        let leftRes = try executor.handleKey(HardwareKeyInput(key: "left"), hasMarkedText: false, coordinator: coordinator, target: target)
        if !leftRes.consumed {
            target.selectedUTF16Range = NSRange(location: 1, length: 0)
        }
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(coordinator.vimMode, .normal)
        XCTAssertEqual(target.text, "abcd")

        target.selectedUTF16Range = NSRange(location: 2, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "."), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "ab!cd")

        target.text = "one two"
        target.selectedUTF16Range = NSRange(location: 4, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "c"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "i"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "w"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(coordinator.vimMode, .insert)
        XCTAssertEqual(target.text, "one ")
        let leftMutRes = try executor.handleKey(HardwareKeyInput(key: "left"), hasMarkedText: false, coordinator: coordinator, target: target)
        if !leftMutRes.consumed {
            target.selectedUTF16Range = NSRange(location: 2, length: 0)
        }
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "one ")

        target.text = "foo bar"
        target.selectedUTF16Range = NSRange(location: 4, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "."), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "foo ")
    }

    func testVimDotRepeatCountsInsertDeletionsInComposedCharacters() throws {
        let coordinator = TypicaKeymapCoordinator(mode: .vim)
        let executor = TypicaCommandExecutor()
        let target = TestableTextBuffer(text: "a😀b", selectedUTF16Range: NSRange(location: 3, length: 0))

        _ = try executor.handleKey(HardwareKeyInput(key: "i"), hasMarkedText: false, coordinator: coordinator, target: target)
        target.replaceUTF16Range(NSRange(location: 1, length: 2), with: "")
        target.selectedUTF16Range = NSRange(location: 1, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "ab")

        target.text = "wxyz"
        target.selectedUTF16Range = NSRange(location: 2, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "."), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "wyz")

        target.text = "a😀b"
        target.selectedUTF16Range = NSRange(location: 1, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "i"), hasMarkedText: false, coordinator: coordinator, target: target)
        target.replaceUTF16Range(NSRange(location: 1, length: 2), with: "")
        target.selectedUTF16Range = NSRange(location: 1, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "ab")

        target.text = "wxyz"
        target.selectedUTF16Range = NSRange(location: 1, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "."), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "wyz")

        target.text = "a👨‍👩‍👧b"
        target.selectedUTF16Range = NSRange(location: 9, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "i"), hasMarkedText: false, coordinator: coordinator, target: target)
        target.replaceUTF16Range(NSRange(location: 1, length: 8), with: "")
        target.replaceUTF16Range(NSRange(location: 1, length: 0), with: "*")
        target.selectedUTF16Range = NSRange(location: 2, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "a*b")

        target.text = "123"
        target.selectedUTF16Range = NSRange(location: 2, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "."), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "1*3")

        target.text = "abc"
        target.selectedUTF16Range = NSRange(location: 2, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "i"), hasMarkedText: false, coordinator: coordinator, target: target)
        target.replaceUTF16Range(NSRange(location: 1, length: 1), with: "")
        target.selectedUTF16Range = NSRange(location: 1, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "ac")

        target.text = "x😀y"
        target.selectedUTF16Range = NSRange(location: 3, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "."), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "xy")

        target.text = "abc"
        target.selectedUTF16Range = NSRange(location: 1, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "i"), hasMarkedText: false, coordinator: coordinator, target: target)
        target.replaceUTF16Range(NSRange(location: 1, length: 1), with: "")
        target.selectedUTF16Range = NSRange(location: 1, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "escape"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "ac")

        target.text = "x😀y"
        target.selectedUTF16Range = NSRange(location: 1, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "."), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "xy")
    }

    func testVimCountedCrossLineWordAndBigWordOperators() throws {
        let coordinator = TypicaKeymapCoordinator(mode: .vim)
        let executor = TypicaCommandExecutor()
        let target = TestableTextBuffer(text: "one\ntwo three")

        _ = try executor.handleKey(HardwareKeyInput(key: "2"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "y"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "w"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "one\ntwo three")
        XCTAssertEqual(executor.registers["\""], "one\ntwo ")

        _ = try executor.handleKey(HardwareKeyInput(key: "2"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "w"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "three")
        XCTAssertEqual(executor.registers["\""], "one\ntwo ")

        target.text = "one two\nthree four"
        target.selectedUTF16Range = NSRange(location: 4, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "2"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "w"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "one four")
        XCTAssertEqual(executor.registers["\""], "two\nthree ")

        target.text = "a.b\nc-d e"
        target.selectedUTF16Range = NSRange(location: 0, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "2"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "y"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "W"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(executor.registers["\""], "a.b\nc-d ")

        _ = try executor.handleKey(HardwareKeyInput(key: "2"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "W"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "e")

        target.text = "one two\nthree four"
        target.selectedUTF16Range = NSRange(location: 4, length: 0)
        _ = try executor.handleKey(HardwareKeyInput(key: "d"), hasMarkedText: false, coordinator: coordinator, target: target)
        _ = try executor.handleKey(HardwareKeyInput(key: "w"), hasMarkedText: false, coordinator: coordinator, target: target)
        XCTAssertEqual(target.text, "one \nthree four")
        XCTAssertEqual(executor.registers["\""], "two")
    }

    func testAdversarial10000LevelNestedMarkdownLinkParsesAndEditsSafelyInTypicaEditor() throws {
        let depth = 10_000
        let payload = String(repeating: "[", count: depth) + "x" + String(repeating: "](https://x)", count: depth)
        XCTAssertEqual(payload.utf8.count, 130_001)

        let ffiStart = ContinuousClock.now
        let doc = FfiMarkdownDocument.parse(source: payload)
        let ffiElapsed = ContinuousClock.now - ffiStart
        XCTAssertLessThan(ffiElapsed, .seconds(1))
        XCTAssertEqual(doc.source(), payload)

        let linkSpans = doc.spans().filter { $0.kindTag == "link" }
        XCTAssertLessThanOrEqual(linkSpans.count, 64)

        let mapper = MarkdownAttributeMapper()
        let mapStart = ContinuousClock.now
        let attr = mapper.attributedString(
            for: payload,
            document: doc,
            theme: .fallbackLight,
            activeSelection: NSRange(location: 0, length: 0)
        )
        let mapElapsed = ContinuousClock.now - mapStart
        XCTAssertLessThan(mapElapsed, .seconds(1))
        XCTAssertEqual(attr.string, payload)

        #if canImport(AppKit)
        let expectedEdited = String(repeating: "[", count: depth) + "y" + String(repeating: "](https://x)", count: depth)
        var boundText = payload
        var didFulfillEdit = false
        let textChangedExpectation = expectation(description: "boundText updated after adversarial edit")
        let editorStart = ContinuousClock.now
        let container = TypicaTextKit2View.makePlatformContainer(
            initialText: payload,
            theme: .fallbackLight,
            keymapMode: .default
        )
        container.scrollView.frame = NSRect(x: 0, y: 0, width: 640, height: 320)
        let coordinator = MacTextViewRepresentable.Coordinator(
            itemId: "adversarial-note",
            initialText: payload,
            theme: .fallbackLight,
            keymapCoordinator: TypicaKeymapCoordinator(mode: .default),
            onTextChange: { updated in
                boundText = updated
                if !didFulfillEdit && updated == expectedEdited {
                    didFulfillEdit = true
                    textChangedExpectation.fulfill()
                }
            },
            onSelectionChange: { _, _ in },
            onScrollChange: { _ in },
            onFocusChange: { _ in },
            onCommand: { _ in }
        )
        coordinator.attach(container: container)
        coordinator.update(
            itemId: "adversarial-note",
            text: payload,
            selectionStart: 0,
            selectionLength: 0,
            scrollOffset: 0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default
        )
        let openElapsed = ContinuousClock.now - editorStart
        XCTAssertLessThan(openElapsed, .seconds(1))
        XCTAssertEqual(container.textView.string, payload)

        let editStart = ContinuousClock.now
        container.textView.replaceUTF16Range(NSRange(location: depth, length: 1), with: "y")
        let editElapsed = ContinuousClock.now - editStart
        XCTAssertLessThan(editElapsed, .seconds(1))
        wait(for: [textChangedExpectation], timeout: 2.0)
        XCTAssertEqual(container.textView.string, expectedEdited)
        XCTAssertEqual(boundText, expectedEdited)

        var hostedText = payload
        let hostStart = ContinuousClock.now
        let hostedView = TypicaTextKit2View(
            itemId: "adversarial-hosted",
            text: .init(get: { hostedText }, set: { hostedText = $0 }),
            theme: .fallbackLight,
            keymapMode: .default
        )
        let hosting = NSHostingView(rootView: hostedView)
        hosting.frame = NSRect(x: 0, y: 0, width: 640, height: 320)
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.02))
        XCTAssertLessThan(ContinuousClock.now - hostStart, .seconds(2))

        let hugePayload = String(repeating: "[", count: 22_000) + "z" + String(repeating: "](https://x)", count: 22_000)
        XCTAssertGreaterThan((hugePayload as NSString).length, MarkdownAttributeMapper.maxLivePreviewUTF16Length)
        let hugeStart = ContinuousClock.now
        coordinator.update(
            itemId: "oversized-note",
            text: hugePayload,
            selectionStart: 0,
            selectionLength: 0,
            scrollOffset: 0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default
        )
        XCTAssertLessThan(ContinuousClock.now - hugeStart, .seconds(1))
        XCTAssertEqual(container.textView.string, hugePayload)
        container.textView.replaceUTF16Range(NSRange(location: 22_000, length: 1), with: "w")
        XCTAssertEqual((container.textView.string as NSString).substring(with: NSRange(location: 22_000, length: 1)), "w")

        let manyFlatLinks = String(repeating: "[a](https://x) ", count: 5_000)
        let flatDoc = FfiMarkdownDocument.parse(source: manyFlatLinks)
        let flatAttrStart = ContinuousClock.now
        let flatAttr = mapper.attributedString(
            for: manyFlatLinks,
            document: flatDoc,
            theme: .fallbackLight,
            activeSelection: NSRange(location: 0, length: 0)
        )
        XCTAssertLessThan(ContinuousClock.now - flatAttrStart, .seconds(1))
        XCTAssertEqual(flatAttr.string, manyFlatLinks)
        #elseif canImport(UIKit)
        let expectedEdited = String(repeating: "[", count: depth) + "y" + String(repeating: "](https://x)", count: depth)
        var boundText = payload
        var didFulfillEdit = false
        let textChangedExpectation = expectation(description: "boundText updated after adversarial edit")
        let editorStart = ContinuousClock.now
        let container = TypicaTextKit2View.makePlatformContainer(
            initialText: payload,
            theme: .fallbackLight,
            keymapMode: .default
        )
        container.textView.frame = CGRect(x: 0, y: 0, width: 390, height: 320)
        let coordinator = IOSTextViewRepresentable.Coordinator(
            itemId: "adversarial-note",
            initialText: payload,
            theme: .fallbackLight,
            keymapCoordinator: TypicaKeymapCoordinator(mode: .default),
            onTextChange: { updated in
                boundText = updated
                if !didFulfillEdit && updated == expectedEdited {
                    didFulfillEdit = true
                    textChangedExpectation.fulfill()
                }
            },
            onSelectionChange: { _, _ in },
            onScrollChange: { _ in },
            onFocusChange: { _ in },
            onCommand: { _ in }
        )
        coordinator.attach(container: container)
        coordinator.update(
            itemId: "adversarial-note",
            text: payload,
            selectionStart: 0,
            selectionLength: 0,
            scrollOffset: 0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default
        )
        let openElapsed = ContinuousClock.now - editorStart
        XCTAssertLessThan(openElapsed, .seconds(1))
        XCTAssertEqual(container.textView.bufferText, payload)

        let editStart = ContinuousClock.now
        container.textView.replaceUTF16Range(NSRange(location: depth, length: 1), with: "y")
        let editElapsed = ContinuousClock.now - editStart
        XCTAssertLessThan(editElapsed, .seconds(1))
        wait(for: [textChangedExpectation], timeout: 2.0)
        XCTAssertEqual(container.textView.bufferText, expectedEdited)
        XCTAssertEqual(boundText, expectedEdited)
        #endif
    }

    func testWindowedSpanCapPrioritizesSpansNearActiveSelectionAtEndOfDocument() throws {
        let source = String(repeating: "- *a*\n", count: 3_000)
        let doc = FfiMarkdownDocument.parse(source: source)
        XCTAssertGreaterThan(doc.spans().count, MarkdownAttributeMapper.maxStyledSpans)

        let ns = source as NSString
        let lastEmphasisRange = ns.range(of: "*a*", options: .backwards)
        XCTAssertNotEqual(lastEmphasisRange.location, NSNotFound)
        let caretLocation = lastEmphasisRange.location + 1

        let mapper = MarkdownAttributeMapper()
        let attr = mapper.attributedString(
            for: source,
            document: doc,
            theme: .fallbackLight,
            activeSelection: NSRange(location: caretLocation, length: 0)
        )
        XCTAssertEqual(attr.string, source)

        let activeEmphasisRole = attr.attribute(
            TypicaAttributedKeys.markdownRole,
            at: caretLocation,
            effectiveRange: nil
        ) as? String
        XCTAssertEqual(activeEmphasisRole, MarkdownSpanRole.emphasis.rawIdentifier)

        let activeListRole = attr.attribute(
            TypicaAttributedKeys.markdownRole,
            at: lastEmphasisRange.location - 2,
            effectiveRange: nil
        ) as? String
        XCTAssertEqual(activeListRole, MarkdownSpanRole.listItem.rawIdentifier)

        let activeFont = attr.attribute(.font, at: caretLocation, effectiveRange: nil) as? TypicaPlatformFont
        XCTAssertNotNil(activeFont)
        #if canImport(AppKit)
        XCTAssertTrue(activeFont?.fontDescriptor.symbolicTraits.contains(.italic) == true)
        #elseif canImport(UIKit)
        XCTAssertTrue(activeFont?.fontDescriptor.symbolicTraits.contains(.traitItalic) == true)
        #endif

        let activeDelimiterHidden = attr.attribute(
            TypicaAttributedKeys.syntaxHidden,
            at: lastEmphasisRange.location,
            effectiveRange: nil
        ) as? Bool
        XCTAssertEqual(activeDelimiterHidden, false)

        let attrAtEnd = mapper.attributedString(
            for: source,
            document: doc,
            theme: .fallbackLight,
            activeSelection: NSRange(location: ns.length, length: 0)
        )
        let trailingEmphasisRole = attrAtEnd.attribute(
            TypicaAttributedKeys.markdownRole,
            at: caretLocation,
            effectiveRange: nil
        ) as? String
        XCTAssertEqual(trailingEmphasisRole, MarkdownSpanRole.emphasis.rawIdentifier)
    }

    func testWithinLineSelectionMovementRefreshesWindowedMarkdownSpans() throws {
        let source = String(repeating: "*a* ", count: 5_000)
        XCTAssertFalse(source.contains("\n"))
        let doc = FfiMarkdownDocument.parse(source: source)
        XCTAssertGreaterThan(doc.spans().count, MarkdownAttributeMapper.maxStyledSpans)

        let ns = source as NSString
        let lastEmphasisRange = ns.range(of: "*a*", options: .backwards)
        XCTAssertNotEqual(lastEmphasisRange.location, NSNotFound)
        let trailingCaret = lastEmphasisRange.location + 1

        #if canImport(AppKit)
        let container = TypicaTextKit2View.makePlatformContainer(
            initialText: source,
            theme: .fallbackLight,
            keymapMode: .default
        )
        container.scrollView.frame = NSRect(x: 0, y: 0, width: 640, height: 320)
        let coordinator = MacTextViewRepresentable.Coordinator(
            itemId: "within-line-windowed",
            initialText: source,
            theme: .fallbackLight,
            keymapCoordinator: TypicaKeymapCoordinator(mode: .default),
            onTextChange: { _ in },
            onSelectionChange: { _, _ in },
            onScrollChange: { _ in },
            onFocusChange: { _ in },
            onCommand: { _ in }
        )
        coordinator.attach(container: container)
        coordinator.update(
            itemId: "within-line-windowed",
            text: source,
            selectionStart: 0,
            selectionLength: 0,
            scrollOffset: 0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default
        )

        let storage = try XCTUnwrap(container.textView.textStorage)
        XCTAssertNil(storage.attribute(TypicaAttributedKeys.markdownRole, at: trailingCaret, effectiveRange: nil))

        let restylesBeforeSmallMove = coordinator.restyleCount
        container.textView.setSelectedRange(NSRange(location: 1, length: 0))
        coordinator.textViewDidChangeSelection(
            Notification(name: NSTextView.didChangeSelectionNotification, object: container.textView)
        )
        XCTAssertEqual(coordinator.restyleCount, restylesBeforeSmallMove)

        container.textView.setSelectedRange(NSRange(location: ns.length, length: 0))
        coordinator.textViewDidChangeSelection(
            Notification(name: NSTextView.didChangeSelectionNotification, object: container.textView)
        )
        XCTAssertEqual(coordinator.restyleCount, restylesBeforeSmallMove + 1)

        let trailingRole = storage.attribute(
            TypicaAttributedKeys.markdownRole,
            at: trailingCaret,
            effectiveRange: nil
        ) as? String
        XCTAssertEqual(trailingRole, MarkdownSpanRole.emphasis.rawIdentifier)
        let trailingFont = storage.attribute(.font, at: trailingCaret, effectiveRange: nil) as? TypicaPlatformFont
        XCTAssertTrue(trailingFont?.fontDescriptor.symbolicTraits.contains(.italic) == true)

        container.textView.setSelectedRange(NSRange(location: 0, length: 0))
        coordinator.textViewDidChangeSelection(
            Notification(name: NSTextView.didChangeSelectionNotification, object: container.textView)
        )
        let leadingRole = storage.attribute(
            TypicaAttributedKeys.markdownRole,
            at: 1,
            effectiveRange: nil
        ) as? String
        XCTAssertEqual(leadingRole, MarkdownSpanRole.emphasis.rawIdentifier)

        let normalSource = "*a* *b* *c*"
        coordinator.update(
            itemId: "within-line-normal",
            text: normalSource,
            selectionStart: 0,
            selectionLength: 0,
            scrollOffset: 0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default
        )
        let normalRestyles = coordinator.restyleCount
        container.textView.setSelectedRange(NSRange(location: (normalSource as NSString).length, length: 0))
        coordinator.textViewDidChangeSelection(
            Notification(name: NSTextView.didChangeSelectionNotification, object: container.textView)
        )
        XCTAssertEqual(coordinator.restyleCount, normalRestyles)

        let denseSource = String(repeating: "*a* ", count: 25_000)
        coordinator.update(
            itemId: "within-line-dense",
            text: denseSource,
            selectionStart: 50_000,
            selectionLength: 0,
            scrollOffset: 0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default
        )
        XCTAssertNil(storage.attribute(TypicaAttributedKeys.markdownRole, at: 60_001, effectiveRange: nil))
        container.textView.setSelectedRange(NSRange(location: 60_001, length: 0))
        coordinator.textViewDidChangeSelection(
            Notification(name: NSTextView.didChangeSelectionNotification, object: container.textView)
        )
        XCTAssertEqual(
            storage.attribute(TypicaAttributedKeys.markdownRole, at: 60_001, effectiveRange: nil) as? String,
            MarkdownSpanRole.emphasis.rawIdentifier
        )
        #elseif canImport(UIKit)
        let container = TypicaTextKit2View.makePlatformContainer(
            initialText: source,
            theme: .fallbackLight,
            keymapMode: .default
        )
        container.textView.frame = CGRect(x: 0, y: 0, width: 390, height: 320)
        let coordinator = IOSTextViewRepresentable.Coordinator(
            itemId: "within-line-windowed",
            initialText: source,
            theme: .fallbackLight,
            keymapCoordinator: TypicaKeymapCoordinator(mode: .default),
            onTextChange: { _ in },
            onSelectionChange: { _, _ in },
            onScrollChange: { _ in },
            onFocusChange: { _ in },
            onCommand: { _ in }
        )
        coordinator.attach(container: container)
        coordinator.update(
            itemId: "within-line-windowed",
            text: source,
            selectionStart: 0,
            selectionLength: 0,
            scrollOffset: 0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default
        )

        let storage = container.textView.textStorage
        XCTAssertNil(storage.attribute(TypicaAttributedKeys.markdownRole, at: trailingCaret, effectiveRange: nil))

        let restylesBeforeSmallMove = coordinator.restyleCount
        container.textView.selectedRange = NSRange(location: 1, length: 0)
        coordinator.textViewDidChangeSelection(container.textView)
        XCTAssertEqual(coordinator.restyleCount, restylesBeforeSmallMove)

        container.textView.selectedRange = NSRange(location: ns.length, length: 0)
        coordinator.textViewDidChangeSelection(container.textView)
        XCTAssertEqual(coordinator.restyleCount, restylesBeforeSmallMove + 1)

        let trailingRole = storage.attribute(
            TypicaAttributedKeys.markdownRole,
            at: trailingCaret,
            effectiveRange: nil
        ) as? String
        XCTAssertEqual(trailingRole, MarkdownSpanRole.emphasis.rawIdentifier)
        let trailingFont = storage.attribute(.font, at: trailingCaret, effectiveRange: nil) as? TypicaPlatformFont
        XCTAssertTrue(trailingFont?.fontDescriptor.symbolicTraits.contains(.traitItalic) == true)

        container.textView.selectedRange = NSRange(location: 0, length: 0)
        coordinator.textViewDidChangeSelection(container.textView)
        let leadingRole = storage.attribute(
            TypicaAttributedKeys.markdownRole,
            at: 1,
            effectiveRange: nil
        ) as? String
        XCTAssertEqual(leadingRole, MarkdownSpanRole.emphasis.rawIdentifier)

        let normalSource = "*a* *b* *c*"
        coordinator.update(
            itemId: "within-line-normal",
            text: normalSource,
            selectionStart: 0,
            selectionLength: 0,
            scrollOffset: 0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default
        )
        let normalRestyles = coordinator.restyleCount
        container.textView.selectedRange = NSRange(location: (normalSource as NSString).length, length: 0)
        coordinator.textViewDidChangeSelection(container.textView)
        XCTAssertEqual(coordinator.restyleCount, normalRestyles)

        let denseSource = String(repeating: "*a* ", count: 25_000)
        coordinator.update(
            itemId: "within-line-dense",
            text: denseSource,
            selectionStart: 50_000,
            selectionLength: 0,
            scrollOffset: 0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default
        )
        XCTAssertNil(storage.attribute(TypicaAttributedKeys.markdownRole, at: 60_001, effectiveRange: nil))
        container.textView.selectedRange = NSRange(location: 60_001, length: 0)
        coordinator.textViewDidChangeSelection(container.textView)
        XCTAssertEqual(
            storage.attribute(TypicaAttributedKeys.markdownRole, at: 60_001, effectiveRange: nil) as? String,
            MarkdownSpanRole.emphasis.rawIdentifier
        )
        #endif
    }

    #if canImport(UIKit)
    func testIOSTextKit2ContainerAndTextViewEditing() {
        let initial = "# iOS Heading\n\nBody text"
        let container = TypicaTextKit2View.makePlatformContainer(
            initialText: initial,
            theme: .fallbackLight,
            keymapMode: .vim
        )
        let textView = container.textView
        XCTAssertEqual(textView.bufferText, initial)
        XCTAssertNil(textView.markedNSRange())

        textView.selectedUTF16Range = NSRange(location: 999, length: 50)
        XCTAssertEqual(textView.selectedUTF16Range, NSRange(location: (initial as NSString).length, length: 0))

        let targetRange = (initial as NSString).range(of: "Body")
        textView.replaceUTF16Range(targetRange, with: "Updated")
        XCTAssertEqual(textView.bufferText, "# iOS Heading\n\nUpdated text")
    }
    #endif

    @MainActor
    func testRemoteKeymapOverridesRejectsUnapprovedSensitiveCommandsAndPreservesPriorOverrides() throws {
        let safeOverrides = "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+p\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"Prior\",\"url\":\"https://prior.example\"}}]}"
        let sensitiveOverrides = "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+d\",\"command\":\"item.delete\"},{\"keys\":\"Ctrl+Alt+l\",\"command\":\"app.lock_vault\"}]}"

        XCTAssertEqual(try TypicaWorkspaceBridge.listSensitiveRemoteKeymapCommands(safeOverrides), [])
        XCTAssertEqual(
            try TypicaWorkspaceBridge.listSensitiveRemoteKeymapCommands(sensitiveOverrides),
            ["item.delete", "app.lock_vault"]
        )
        XCTAssertNoThrow(
            try TypicaWorkspaceBridge.validateRemoteKeymapOverridesJSON(safeOverrides, locallyApproved: false)
        )
        XCTAssertThrowsError(
            try TypicaWorkspaceBridge.validateRemoteKeymapOverridesJSON(sensitiveOverrides, locallyApproved: false)
        )
        XCTAssertNoThrow(
            try TypicaWorkspaceBridge.validateRemoteKeymapOverridesJSON(sensitiveOverrides, locallyApproved: true)
        )

        let coordinator = TypicaKeymapCoordinator(mode: .default)
        try coordinator.setRemoteOverridesJson(safeOverrides, locallyApproved: false)
        XCTAssertEqual(coordinator.overridesJson, safeOverrides)

        let target = TestableTextBuffer(text: "")
        var workspaceCommands: [String] = []
        let executor = TypicaCommandExecutor(onWorkspaceCommand: { workspaceCommands.append($0) })

        _ = try executor.handleKey(
            HardwareKeyInput(key: "p", ctrl: true, alt: true),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(target.text, "[Prior](https://prior.example)")

        XCTAssertThrowsError(
            try coordinator.setRemoteOverridesJson(sensitiveOverrides, locallyApproved: false)
        )
        XCTAssertEqual(coordinator.overridesJson, safeOverrides)

        target.text = ""
        target.selectedUTF16Range = NSRange(location: 0, length: 0)
        _ = try executor.handleKey(
            HardwareKeyInput(key: "p", ctrl: true, alt: true),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(target.text, "[Prior](https://prior.example)")

        let unapprovedResult = try executor.handleKey(
            HardwareKeyInput(key: "d", ctrl: true, alt: true),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertFalse(unapprovedResult.commands.contains("item.delete"))
        XCTAssertFalse(workspaceCommands.contains("item.delete"))

        try coordinator.setRemoteOverridesJson(sensitiveOverrides, locallyApproved: true)
        XCTAssertEqual(coordinator.overridesJson, sensitiveOverrides)

        let approvedDelete = try executor.handleKey(
            HardwareKeyInput(key: "d", ctrl: true, alt: true),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(approvedDelete.commands, ["item.delete"])
        XCTAssertTrue(workspaceCommands.contains("item.delete"))
    }

    func testDefaultSelectionBindingsPreserveCaretOnEditAndThemeUpdate() throws {
        #if canImport(AppKit)
        var text = "First line\nSecond line with more words"
        var theme = WorkspaceTheme.fallbackLight

        let initialView = TypicaTextKit2View(
            itemId: "theme-studio-preview",
            text: Binding(get: { text }, set: { text = $0 }),
            theme: theme,
            keymapMode: .default
        )
        let hosting = NSHostingView(rootView: initialView)
        hosting.frame = NSRect(x: 0, y: 0, width: 640, height: 320)
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.05))

        func findTextView(in view: NSView) -> TypicaMacTextView? {
            if let tv = view as? TypicaMacTextView {
                return tv
            }
            for sub in view.subviews {
                if let found = findTextView(in: sub) {
                    return found
                }
            }
            return nil
        }

        let textView = try XCTUnwrap(findTextView(in: hosting))
        textView.setSelectedRange(NSRange(location: 18, length: 0))
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.05))

        textView.replaceUTF16Range(NSRange(location: 18, length: 0), with: "inserted ")
        XCTAssertEqual(textView.selectedRange(), NSRange(location: 27, length: 0))
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.05))
        XCTAssertEqual(text, "First line\nSecond inserted line with more words")

        theme = WorkspaceTheme(
            version: theme.version,
            id: "\(theme.id)-updated",
            name: "\(theme.name) Updated",
            appearance: theme.appearance,
            tokens: theme.tokens,
            typography: theme.typography,
            syntax: theme.syntax
        )
        hosting.rootView = TypicaTextKit2View(
            itemId: "theme-studio-preview",
            text: Binding(get: { text }, set: { text = $0 }),
            theme: theme,
            keymapMode: .default
        )
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.05))

        XCTAssertEqual(textView.selectedRange(), NSRange(location: 27, length: 0))
        #endif
    }

    func testCoordinatorWithoutExternalSelectionSyncPreservesCaretAndResetsOnItemSwitch() throws {
        #if canImport(AppKit)
        let initialText = "Alpha line\nBeta line\nGamma line"
        let container = TypicaTextKit2View.makePlatformContainer(
            initialText: initialText,
            theme: .fallbackLight,
            keymapMode: .default
        )
        container.scrollView.frame = NSRect(x: 0, y: 0, width: 640, height: 320)
        var selectionCallbacks = 0
        let coordinator = MacTextViewRepresentable.Coordinator(
            itemId: "item-a",
            initialText: initialText,
            theme: .fallbackLight,
            syncExternalSelection: false,
            keymapCoordinator: TypicaKeymapCoordinator(mode: .default),
            onTextChange: { _ in },
            onSelectionChange: { _, _ in
                selectionCallbacks += 1
            },
            onScrollChange: { _ in },
            onFocusChange: { _ in },
            onCommand: { _ in }
        )
        coordinator.attach(container: container)
        coordinator.update(
            itemId: "item-a",
            text: initialText,
            selectionStart: 0,
            selectionLength: 0,
            scrollOffset: 0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default
        )

        container.textView.setSelectedRange(NSRange(location: 16, length: 4))
        coordinator.update(
            itemId: "item-a",
            text: initialText,
            selectionStart: 0,
            selectionLength: 0,
            scrollOffset: 0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default
        )
        XCTAssertEqual(container.textView.selectedRange(), NSRange(location: 16, length: 4))

        coordinator.update(
            itemId: "item-a",
            text: "Short",
            selectionStart: 0,
            selectionLength: 0,
            scrollOffset: 0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default
        )
        XCTAssertEqual(container.textView.selectedRange(), NSRange(location: 5, length: 0))

        coordinator.update(
            itemId: "item-b",
            text: "Another document body",
            selectionStart: 0,
            selectionLength: 0,
            scrollOffset: 0,
            isFocused: false,
            theme: .fallbackLight,
            keymapMode: .default
        )
        XCTAssertEqual(container.textView.selectedRange(), NSRange(location: 0, length: 0))
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.05))
        XCTAssertEqual(selectionCallbacks, 0)
        #endif
    }

    func testVimSearchCountsAndEmacsFindFileForwardToWorkspaceCommands() throws {
        var workspaceCommands: [String] = []
        let vimCoordinator = TypicaKeymapCoordinator(mode: .vim)
        let target = TestableTextBuffer(text: "alpha mid alpha tail alpha")
        let executor = TypicaCommandExecutor(onWorkspaceCommand: { workspaceCommands.append($0) })

        let forwardRes = try executor.handleKey(
            HardwareKeyInput(key: "/"),
            hasMarkedText: false,
            coordinator: vimCoordinator,
            target: target
        )
        XCTAssertEqual(forwardRes.invocations.first?.commandId, "vim.search_forward")

        let backwardRes = try executor.handleKey(
            HardwareKeyInput(key: "?"),
            hasMarkedText: false,
            coordinator: vimCoordinator,
            target: target
        )
        XCTAssertEqual(backwardRes.invocations.first?.commandId, "vim.search_backward")

        _ = try executor.handleKey(
            HardwareKeyInput(key: "3"),
            hasMarkedText: false,
            coordinator: vimCoordinator,
            target: target
        )
        let nextCountRes = try executor.handleKey(
            HardwareKeyInput(key: "n"),
            hasMarkedText: false,
            coordinator: vimCoordinator,
            target: target
        )
        XCTAssertEqual(nextCountRes.invocations.first?.commandId, "vim.search_next")
        XCTAssertEqual(nextCountRes.invocations.first?.count, 3)

        _ = try executor.handleKey(
            HardwareKeyInput(key: "2"),
            hasMarkedText: false,
            coordinator: vimCoordinator,
            target: target
        )
        let prevCountRes = try executor.handleKey(
            HardwareKeyInput(key: "N"),
            hasMarkedText: false,
            coordinator: vimCoordinator,
            target: target
        )
        XCTAssertEqual(prevCountRes.invocations.first?.commandId, "vim.search_prev")
        XCTAssertEqual(prevCountRes.invocations.first?.count, 2)

        let emacsCoordinator = TypicaKeymapCoordinator(mode: .emacs)
        _ = try executor.handleKey(
            HardwareKeyInput(key: "x", ctrl: true),
            hasMarkedText: false,
            coordinator: emacsCoordinator,
            target: target
        )
        let findFileRes = try executor.handleKey(
            HardwareKeyInput(key: "f", ctrl: true),
            hasMarkedText: false,
            coordinator: emacsCoordinator,
            target: target
        )
        XCTAssertEqual(findFileRes.invocations.first?.commandId, "emacs.find_file")

        XCTAssertEqual(
            workspaceCommands,
            [
                "vim.search_forward",
                "vim.search_backward",
                "vim.search_next",
                "vim.search_next",
                "vim.search_next",
                "vim.search_prev",
                "vim.search_prev",
                "emacs.find_file",
            ]
        )
    }

    func testVimDirectMoveLineNumberOverridesAndFallbacks() throws {
        let executor = TypicaCommandExecutor()
        let target = TestableTextBuffer(text: "  first\n    second\nthird\n  fourth")

        executor.execute(
            FfiCommandInvocation(
                commandId: "vim.move_line_number",
                count: 1,
                register: nil,
                operator: nil,
                target: nil,
                charArg: nil,
                textArg: nil,
                argsJson: "{\"line\":2}"
            ),
            on: target
        )
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 12, length: 0))

        executor.execute(
            FfiCommandInvocation(
                commandId: "vim.move_line_number",
                count: 1,
                register: nil,
                operator: nil,
                target: nil,
                charArg: nil,
                textArg: nil,
                argsJson: "{\"line\":1}"
            ),
            on: target
        )
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 2, length: 0))

        executor.execute(
            FfiCommandInvocation(
                commandId: "vim.move_line_number",
                count: 3,
                register: nil,
                operator: nil,
                target: nil,
                charArg: nil,
                textArg: nil,
                argsJson: nil
            ),
            on: target
        )
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 19, length: 0))

        executor.execute(
            FfiCommandInvocation(
                commandId: "vim.move_line_number",
                count: 1,
                register: nil,
                operator: nil,
                target: nil,
                charArg: nil,
                textArg: nil,
                argsJson: nil
            ),
            on: target
        )
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 27, length: 0))

        let overrides = "{\"version\":1,\"presets\":{\"vim\":{\"normal\":[{\"keys\":\"Ctrl+g\",\"command\":\"vim.move_line_number\",\"args\":{\"line\":2}},{\"keys\":\"Ctrl+e\",\"command\":\"vim.move_line_number\"}]}}}"
        let coordinator = TypicaKeymapCoordinator(mode: .vim, overridesJson: overrides)
        target.selectedUTF16Range = NSRange(location: 0, length: 0)

        _ = try executor.handleKey(
            HardwareKeyInput(key: "g", ctrl: true),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 12, length: 0))

        _ = try executor.handleKey(
            HardwareKeyInput(key: "e", ctrl: true),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 27, length: 0))

        target.text = "aa\nbb\ncc"
        target.selectedUTF16Range = NSRange(location: 0, length: 0)
        _ = try executor.handleKey(
            HardwareKeyInput(key: "v"),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        executor.execute(
            FfiCommandInvocation(
                commandId: "vim.move_line_number",
                count: 2,
                register: nil,
                operator: nil,
                target: nil,
                charArg: nil,
                textArg: nil,
                argsJson: nil
            ),
            on: target,
            keymapMode: .vim,
            previousVimMode: .visual,
            vimMode: .visual
        )
        XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 0, length: 4))
    }

    func testVimDirectLineAndToLineEndOperatorOverridesAndDotRepeat() throws {
        func simpleInvocation(_ id: String, count: UInt32 = 1, register: String? = nil) -> FfiCommandInvocation {
            FfiCommandInvocation(
                commandId: id,
                count: count,
                register: register,
                operator: nil,
                target: nil,
                charArg: nil,
                textArg: nil,
                argsJson: nil
            )
        }

        let executor = TypicaCommandExecutor()
        let target = TestableTextBuffer(text: "one\ntwo\nthree\nfour")

        executor.execute(simpleInvocation("vim.yank_line", count: 2, register: "a"), on: target)
        XCTAssertEqual(target.text, "one\ntwo\nthree\nfour")
        XCTAssertEqual(executor.registers["a"], "one\ntwo\n")
        XCTAssertEqual(executor.registers["\""], "one\ntwo\n")

        executor.execute(simpleInvocation("vim.delete_line"), on: target)
        XCTAssertEqual(target.text, "two\nthree\nfour")
        XCTAssertEqual(executor.registers["\""], "one\n")

        executor.execute(simpleInvocation("vim.repeat_last"), on: target)
        XCTAssertEqual(target.text, "three\nfour")

        executor.execute(simpleInvocation("vim.put_after", register: "a"), on: target)
        XCTAssertEqual(target.text, "three\none\ntwo\nfour")

        target.text = "alpha beta\ngamma delta"
        target.selectedUTF16Range = NSRange(location: 6, length: 0)
        executor.execute(simpleInvocation("vim.delete_to_line_end"), on: target)
        XCTAssertEqual(target.text, "alpha \ngamma delta")
        XCTAssertEqual(executor.registers["\""], "beta")

        target.selectedUTF16Range = NSRange(location: 13, length: 0)
        executor.execute(simpleInvocation("vim.repeat_last"), on: target)
        XCTAssertEqual(target.text, "alpha \ngamma ")

        let overrides = "{\"version\":1,\"presets\":{\"vim\":{\"normal\":[{\"keys\":\"Ctrl+l\",\"command\":\"vim.change_line\"},{\"keys\":\"Ctrl+k\",\"command\":\"vim.change_to_line_end\"}]}}}"
        let coordinator = TypicaKeymapCoordinator(mode: .vim, overridesJson: overrides)
        target.text = "first\nsecond\nthird"
        target.selectedUTF16Range = NSRange(location: 1, length: 0)

        let changeLineRes = try executor.handleKey(
            HardwareKeyInput(key: "l", ctrl: true),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(changeLineRes.vimMode, .insert)
        XCTAssertEqual(target.text, "\nsecond\nthird")
        target.replaceUTF16Range(target.selectedUTF16Range, with: "replaced")
        _ = try executor.handleKey(
            HardwareKeyInput(key: "escape"),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(coordinator.vimMode, .normal)
        XCTAssertEqual(target.text, "replaced\nsecond\nthird")

        _ = try executor.handleKey(
            HardwareKeyInput(key: "j"),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        _ = try executor.handleKey(
            HardwareKeyInput(key: "."),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(target.text, "replaced\nreplaced\nthird")

        target.text = "head tail1\nlead tail2"
        target.selectedUTF16Range = NSRange(location: 5, length: 0)
        let changeEndRes = try executor.handleKey(
            HardwareKeyInput(key: "k", ctrl: true),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(changeEndRes.vimMode, .insert)
        XCTAssertEqual(target.text, "head \nlead tail2")
        target.replaceUTF16Range(target.selectedUTF16Range, with: "NEW")
        _ = try executor.handleKey(
            HardwareKeyInput(key: "escape"),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(target.text, "head NEW\nlead tail2")

        target.selectedUTF16Range = NSRange(location: 14, length: 0)
        _ = try executor.handleKey(
            HardwareKeyInput(key: "."),
            hasMarkedText: false,
            coordinator: coordinator,
            target: target
        )
        XCTAssertEqual(target.text, "head NEW\nlead NEW")

        target.text = "a\nb\nc"
        target.selectedUTF16Range = NSRange(location: 0, length: 0)
        executor.execute(simpleInvocation("vim.indent_line", count: 2), on: target)
        XCTAssertEqual(target.text, "  a\n  b\nc")

        target.selectedUTF16Range = NSRange(location: 8, length: 0)
        executor.execute(simpleInvocation("vim.repeat_last", count: 1), on: target)
        XCTAssertEqual(target.text, "  a\n  b\n  c")

        target.selectedUTF16Range = NSRange(location: 0, length: 0)
        executor.execute(simpleInvocation("vim.outdent_line", count: 2), on: target)
        XCTAssertEqual(target.text, "a\nb\n  c")

        target.selectedUTF16Range = NSRange(location: 4, length: 0)
        executor.execute(simpleInvocation("vim.repeat_last", count: 1), on: target)
        XCTAssertEqual(target.text, "a\nb\nc")
    }

    func testVimDirectMotionOperatorsVisualSelectionFallbackAndNoTargetNoOp() throws {
        func simpleInvocation(_ id: String, register: String? = nil) -> FfiCommandInvocation {
            FfiCommandInvocation(
                commandId: id,
                count: 1,
                register: register,
                operator: nil,
                target: nil,
                charArg: nil,
                textArg: nil,
                argsJson: nil
            )
        }

        let executor = TypicaCommandExecutor()
        let target = TestableTextBuffer(text: "  hello\n  world", selectedUTF16Range: NSRange(location: 2, length: 0))

        executor.execute(simpleInvocation("vim.delete_line"), on: target)
        XCTAssertEqual(target.text, "  world")
        XCTAssertEqual(executor.registers["\""], "  hello\n")

        target.text = "  hello\n  world"
        target.selectedUTF16Range = NSRange(location: 2, length: 0)
        for cmd in [
            "vim.delete_motion",
            "vim.change_motion",
            "vim.yank_motion",
            "vim.indent_motion",
            "vim.outdent_motion",
        ] {
            executor.execute(simpleInvocation(cmd), on: target, previousVimMode: .normal, vimMode: .normal)
            XCTAssertEqual(target.text, "  hello\n  world")
            XCTAssertEqual(target.selectedUTF16Range, NSRange(location: 2, length: 0))
            XCTAssertEqual(executor.registers["\""], "  hello\n")
        }

        target.selectedUTF16Range = NSRange(location: 2, length: 5)
        executor.execute(simpleInvocation("vim.delete_motion"), on: target, previousVimMode: .normal, vimMode: .normal)
        XCTAssertEqual(target.text, "  hello\n  world")

        target.selectedUTF16Range = NSRange(location: 2, length: 0)
        executor.execute(simpleInvocation("vim.delete_motion"), on: target, previousVimMode: .visual, vimMode: .normal)
        XCTAssertEqual(target.text, "  hello\n  world")

        target.selectedUTF16Range = NSRange(location: 2, length: 5)
        executor.execute(simpleInvocation("vim.yank_motion"), on: target, previousVimMode: .visual, vimMode: .normal)
        XCTAssertEqual(target.text, "  hello\n  world")
        XCTAssertEqual(executor.registers["\""], "hello")

        target.selectedUTF16Range = NSRange(location: 2, length: 5)
        executor.execute(simpleInvocation("vim.delete_motion"), on: target, previousVimMode: .visual, vimMode: .normal)
        XCTAssertEqual(target.text, "  \n  world")
        XCTAssertEqual(executor.registers["\""], "hello")

        target.text = "alpha beta"
        target.selectedUTF16Range = NSRange(location: 6, length: 4)
        executor.execute(simpleInvocation("vim.change_motion"), on: target, keymapMode: .vim, previousVimMode: .visual, vimMode: .insert)
        XCTAssertEqual(target.text, "alpha ")
        target.replaceUTF16Range(target.selectedUTF16Range, with: "gamma")
        executor.execute(simpleInvocation("vim.enter_normal"), on: target, keymapMode: .vim, previousVimMode: .insert, vimMode: .normal)
        XCTAssertEqual(target.text, "alpha gamma")

        target.text = "one\ntwo\nthree"
        target.selectedUTF16Range = NSRange(location: 0, length: 6)
        executor.execute(simpleInvocation("vim.indent_motion"), on: target, previousVimMode: .visual, vimMode: .normal)
        XCTAssertEqual(target.text, "  one\n  two\nthree")

        target.selectedUTF16Range = NSRange(location: 0, length: 10)
        executor.execute(simpleInvocation("vim.outdent_motion"), on: target, previousVimMode: .visual, vimMode: .normal)
        XCTAssertEqual(target.text, "one\ntwo\nthree")

        target.selectedUTF16Range = NSRange(location: 0, length: 8)
        executor.execute(simpleInvocation("vim.yank_motion", register: "b"), on: target, previousVimMode: .visualLine, vimMode: .normal)
        XCTAssertEqual(executor.registers["b"], "one\ntwo\n")

        target.selectedUTF16Range = NSRange(location: 0, length: 4)
        executor.execute(simpleInvocation("vim.delete_motion"), on: target, previousVimMode: .visualLine, vimMode: .normal)
        XCTAssertEqual(target.text, "two\nthree")

        target.selectedUTF16Range = NSRange(location: 0, length: 0)
        executor.execute(simpleInvocation("vim.delete_motion"), on: target, previousVimMode: .visualLine, vimMode: .normal)
        XCTAssertEqual(target.text, "three")

        target.selectedUTF16Range = NSRange(location: 0, length: 0)
        executor.execute(simpleInvocation("vim.indent_motion"), on: target, previousVimMode: .visualLine, vimMode: .normal)
        XCTAssertEqual(target.text, "  three")

        target.selectedUTF16Range = NSRange(location: 0, length: 0)
        executor.execute(simpleInvocation("vim.outdent_motion"), on: target, previousVimMode: .visualLine, vimMode: .normal)
        XCTAssertEqual(target.text, "three")

        target.selectedUTF16Range = NSRange(location: 0, length: 5)
        executor.execute(simpleInvocation("vim.change_motion"), on: target, keymapMode: .vim, previousVimMode: .visualLine, vimMode: .insert)
        XCTAssertEqual(target.text, "")
    }
}

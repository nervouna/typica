import SwiftUI
import TypicaCore
import TypicaFFI

struct TypicaSelectionRestyleState {
    var lastActiveLineRange: NSRange?
    var lastStyledSpanWindow: MarkdownStyledSpanWindow?

    mutating func reset() {
        lastActiveLineRange = nil
        lastStyledSpanWindow = nil
    }

    mutating func shouldRestyleOnSelectionChange(in ns: NSString, selection: NSRange) -> Bool {
        let clampedLoc = max(0, min(selection.location, ns.length))
        let activeLine = ns.lineRange(for: NSRange(location: clampedLoc, length: 0))
        if activeLine != lastActiveLineRange {
            lastActiveLineRange = activeLine
            return true
        }
        if let window = lastStyledSpanWindow,
           window.needsRefresh(for: selection, utf16Length: ns.length) {
            return true
        }
        return false
    }
}

#if canImport(AppKit)
import AppKit

@MainActor
public final class TypicaMacTextView: NSTextView, TypicaTextEditingTarget {
    public let keymapCoordinator: TypicaKeymapCoordinator
    public let commandExecutor: TypicaCommandExecutor
    var onFocusChanged: ((Bool) -> Void)?

    public init(
        frame: NSRect,
        textContainer: NSTextContainer,
        keymapCoordinator: TypicaKeymapCoordinator,
        commandExecutor: TypicaCommandExecutor
    ) {
        self.keymapCoordinator = keymapCoordinator
        self.commandExecutor = commandExecutor
        super.init(frame: frame, textContainer: textContainer)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    public var bufferText: String {
        string
    }

    public var selectedUTF16Range: NSRange {
        get { selectedRange() }
        set {
            let ns = string as NSString
            let loc = max(0, min(newValue.location, ns.length))
            let len = max(0, min(newValue.length, ns.length - loc))
            setSelectedRange(NSRange(location: loc, length: len))
        }
    }

    public func replaceUTF16Range(_ range: NSRange, with replacement: String) {
        let ns = string as NSString
        let loc = max(0, min(range.location, ns.length))
        let len = max(0, min(range.length, ns.length - loc))
        let safeRange = NSRange(location: loc, length: len)
        if shouldChangeText(in: safeRange, replacementString: replacement) {
            textStorage?.replaceCharacters(in: safeRange, with: replacement)
            didChangeText()
            let replLen = (replacement as NSString).length
            let updatedLen = (string as NSString).length
            setSelectedRange(NSRange(location: min(loc + replLen, updatedLen), length: 0))
        }
    }

    public func performUndo() -> Bool {
        guard let undoManager, undoManager.canUndo else {
            return false
        }
        undoManager.undo()
        return true
    }

    public func performRedo() -> Bool {
        guard let undoManager, undoManager.canRedo else {
            return false
        }
        undoManager.redo()
        return true
    }

    public func copyToSystemClipboard(_ string: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(string, forType: .string)
    }

    public func pasteFromSystemClipboard() -> String? {
        NSPasteboard.general.string(forType: .string)
    }

    public func scrollPage(direction: Int) {
        if direction > 0 {
            scrollPageDown(nil)
        } else if direction < 0 {
            scrollPageUp(nil)
        }
    }

    public func recenterCursor() {
        scrollRangeToVisible(selectedRange())
    }

    public func selectAllText() {
        selectAll(nil)
    }

    public override func becomeFirstResponder() -> Bool {
        let ok = super.becomeFirstResponder()
        if ok {
            onFocusChanged?(true)
        }
        return ok
    }

    public override func resignFirstResponder() -> Bool {
        let ok = super.resignFirstResponder()
        if ok {
            onFocusChanged?(false)
        }
        return ok
    }

    public override func keyDown(with event: NSEvent) {
        if hasMarkedText() {
            super.keyDown(with: event)
            return
        }
        if let input = HardwareKeyInput.from(event: event),
           let result = try? commandExecutor.handleKey(
               input,
               hasMarkedText: false,
               coordinator: keymapCoordinator,
               target: self
           ),
           result.consumed {
            return
        }
        super.keyDown(with: event)
    }

    public override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if hasMarkedText() {
            return super.performKeyEquivalent(with: event)
        }
        guard window?.firstResponder === self else {
            return super.performKeyEquivalent(with: event)
        }
        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        guard flags.contains(.command) else {
            return super.performKeyEquivalent(with: event)
        }
        if let input = HardwareKeyInput.from(event: event) {
            let lower = input.key.lowercased()
            if !flags.contains(.control) && !flags.contains(.option) && !flags.contains(.shift) {
                if lower == "k" || lower == "n" || lower == "q" || lower == "w" || lower == "," {
                    return super.performKeyEquivalent(with: event)
                }
            }
            if let result = try? commandExecutor.handleKey(
                input,
                hasMarkedText: false,
                coordinator: keymapCoordinator,
                target: self
            ), result.consumed {
                return true
            }
        }
        return super.performKeyEquivalent(with: event)
    }
}

@MainActor
public struct TypicaMacEditorContainer {
    public let scrollView: NSScrollView
    public let textView: TypicaMacTextView
    public let textContentStorage: NSTextContentStorage
    public let textLayoutManager: NSTextLayoutManager
    public let textContainer: NSTextContainer
}

struct MacTextViewRepresentable: NSViewRepresentable {
    let itemId: String?
    @Binding var text: String
    @Binding var selectionStart: Int
    @Binding var selectionLength: Int
    @Binding var scrollOffset: Double
    @Binding var isFocused: Bool
    let theme: WorkspaceTheme
    let keymapMode: KeymapMode
    let keymapOverridesJson: String?
    let isLivePreviewEnabled: Bool
    let isEditable: Bool
    let revealActiveLineSyntax: Bool
    let isMarkdown: Bool
    let useReadableMeasure: Bool
    let useMonospaceFont: Bool?
    let keymapCoordinator: TypicaKeymapCoordinator
    let onCommand: (String) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(
            itemId: itemId,
            initialText: text,
            theme: theme,
            isLivePreviewEnabled: isLivePreviewEnabled,
            isEditable: isEditable,
            revealActiveLineSyntax: revealActiveLineSyntax,
            isMarkdown: isMarkdown,
            useReadableMeasure: useReadableMeasure,
            useMonospaceFont: useMonospaceFont,
            keymapCoordinator: keymapCoordinator,
            onTextChange: { updated in
                if text != updated {
                    text = updated
                }
            },
            onSelectionChange: { start, length in
                if selectionStart != start {
                    selectionStart = start
                }
                if selectionLength != length {
                    selectionLength = length
                }
            },
            onScrollChange: { offset in
                if abs(scrollOffset - offset) > 0.5 {
                    scrollOffset = offset
                }
            },
            onFocusChange: { focused in
                if isFocused != focused {
                    isFocused = focused
                }
            },
            onCommand: onCommand
        )
    }

    func makeNSView(context: Context) -> NSScrollView {
        let container = TypicaTextKit2View.makePlatformContainer(
            initialText: text,
            theme: theme,
            keymapMode: keymapMode,
            keymapOverridesJson: keymapOverridesJson,
            keymapCoordinator: keymapCoordinator,
            onCommand: onCommand
        )
        let coordinator = context.coordinator
        coordinator.attach(container: container)
        return container.scrollView
    }

    func updateNSView(_ scrollView: NSScrollView, context: Context) {
        context.coordinator.update(
            itemId: itemId,
            text: text,
            selectionStart: selectionStart,
            selectionLength: selectionLength,
            scrollOffset: scrollOffset,
            isFocused: isFocused,
            theme: theme,
            keymapMode: keymapMode,
            keymapOverridesJson: keymapOverridesJson,
            isLivePreviewEnabled: isLivePreviewEnabled,
            isEditable: isEditable,
            revealActiveLineSyntax: revealActiveLineSyntax,
            isMarkdown: isMarkdown,
            useReadableMeasure: useReadableMeasure,
            useMonospaceFont: useMonospaceFont
        )
    }

    @MainActor
    final class Coordinator: NSObject, NSTextViewDelegate, @preconcurrency NSTextStorageDelegate {
        private var currentItemId: String?
        private var markdownDocument: FfiMarkdownDocument?
        private var parsedSource: String?
        private let attributeMapper = MarkdownAttributeMapper()
        private let keymapCoordinator: TypicaKeymapCoordinator
        private var currentTheme: WorkspaceTheme
        private var currentLivePreviewEnabled: Bool
        private var currentIsEditable: Bool
        private var currentRevealActiveLineSyntax: Bool
        private var currentIsMarkdown: Bool
        private var currentUseReadableMeasure: Bool
        private var currentUseMonospaceFont: Bool?
        private weak var containerScrollView: NSScrollView?
        private weak var textView: TypicaMacTextView?
        private var selectionRestyleState = TypicaSelectionRestyleState()
        private(set) var restyleCount = 0
        private var lastContainerWidth: CGFloat = 0
        private var isSyncingFromView = false
        private var isSyncingFromSwiftUI = false
        private var isApplyingAttributes = false
        private var hasAppliedInitialState = false
        private var pendingSelectionFromView: NSRange?

        private let onTextChange: (String) -> Void
        private let onSelectionChange: (Int, Int) -> Void
        private let onScrollChange: (Double) -> Void
        private let onFocusChange: (Bool) -> Void
        private let onCommand: (String) -> Void

        init(
            itemId: String?,
            initialText: String,
            theme: WorkspaceTheme,
            isLivePreviewEnabled: Bool = true,
            isEditable: Bool = true,
            revealActiveLineSyntax: Bool = true,
            isMarkdown: Bool = true,
            useReadableMeasure: Bool = true,
            useMonospaceFont: Bool? = nil,
            keymapCoordinator: TypicaKeymapCoordinator,
            onTextChange: @escaping (String) -> Void,
            onSelectionChange: @escaping (Int, Int) -> Void,
            onScrollChange: @escaping (Double) -> Void,
            onFocusChange: @escaping (Bool) -> Void,
            onCommand: @escaping (String) -> Void
        ) {
            self.currentItemId = itemId
            if isMarkdown && isLivePreviewEnabled && (initialText as NSString).length <= MarkdownAttributeMapper.maxLivePreviewUTF16Length {
                self.markdownDocument = FfiMarkdownDocument.parse(source: initialText)
                self.parsedSource = initialText
            } else {
                self.markdownDocument = nil
                self.parsedSource = nil
            }
            self.currentTheme = theme
            self.currentLivePreviewEnabled = isLivePreviewEnabled
            self.currentIsEditable = isEditable
            self.currentRevealActiveLineSyntax = revealActiveLineSyntax
            self.currentIsMarkdown = isMarkdown
            self.currentUseReadableMeasure = useReadableMeasure
            self.currentUseMonospaceFont = useMonospaceFont
            self.keymapCoordinator = keymapCoordinator
            self.onTextChange = onTextChange
            self.onSelectionChange = onSelectionChange
            self.onScrollChange = onScrollChange
            self.onFocusChange = onFocusChange
            self.onCommand = onCommand
        }

        func attach(container: TypicaMacEditorContainer) {
            containerScrollView = container.scrollView
            textView = container.textView
            container.textView.isEditable = currentIsEditable
            container.textView.isSelectable = true
            container.textView.delegate = self
            container.textView.textStorage?.delegate = self
            container.textView.onFocusChanged = { [weak self] focused in
                self?.onFocusChange(focused)
            }

            let clipView = container.scrollView.contentView
            clipView.postsBoundsChangedNotifications = true
            NotificationCenter.default.addObserver(
                self,
                selector: #selector(clipBoundsDidChange(_:)),
                name: NSView.boundsDidChangeNotification,
                object: clipView
            )

            applyThemeAndMeasure()
            restyleDocument()
        }

        @objc private func clipBoundsDidChange(_ notification: Notification) {
            handleClipBoundsChanged()
        }

        func update(
            itemId: String?,
            text: String,
            selectionStart: Int,
            selectionLength: Int,
            scrollOffset: Double,
            isFocused: Bool,
            theme: WorkspaceTheme,
            keymapMode: KeymapMode,
            keymapOverridesJson: String? = nil,
            isLivePreviewEnabled: Bool = true,
            isEditable: Bool = true,
            revealActiveLineSyntax: Bool = true,
            isMarkdown: Bool = true,
            useReadableMeasure: Bool = true,
            useMonospaceFont: Bool? = nil
        ) {
            guard let textView else {
                return
            }
            if keymapCoordinator.keymapMode != keymapMode {
                keymapCoordinator.setMode(keymapMode)
            }
            if keymapCoordinator.overridesJson != keymapOverridesJson {
                try? keymapCoordinator.applyOverridesJson(keymapOverridesJson)
            }
            if currentIsEditable != isEditable {
                currentIsEditable = isEditable
                textView.isEditable = isEditable
                textView.isSelectable = true
            }
            if textView.hasMarkedText() {
                return
            }

            let needsInitialState = !hasAppliedInitialState
            let itemChanged = itemId != currentItemId
            let themeChanged = theme != currentTheme
            let textChanged = text != textView.string
            let styleModeChanged = isLivePreviewEnabled != currentLivePreviewEnabled
                || revealActiveLineSyntax != currentRevealActiveLineSyntax
                || isMarkdown != currentIsMarkdown
                || useReadableMeasure != currentUseReadableMeasure
                || useMonospaceFont != currentUseMonospaceFont

            if styleModeChanged {
                currentLivePreviewEnabled = isLivePreviewEnabled
                currentRevealActiveLineSyntax = revealActiveLineSyntax
                currentIsMarkdown = isMarkdown
                currentUseReadableMeasure = useReadableMeasure
                currentUseMonospaceFont = useMonospaceFont
                let usesMono = currentUseMonospaceFont ?? !(currentIsMarkdown && currentLivePreviewEnabled)
                textView.font = usesMono
                    ? attributeMapper.resolveMonoFont(typography: currentTheme.typography)
                    : attributeMapper.resolveBaseProseFont(typography: currentTheme.typography)
                applyReadableMeasureInset()
            }

            if themeChanged {
                currentTheme = theme
                applyThemeAndMeasure()
            } else if let width = containerScrollView?.contentView.bounds.width,
                      abs(width - lastContainerWidth) > 1 {
                applyReadableMeasureInset()
            }

            let ns = text as NSString
            let clampedLoc = max(0, min(selectionStart, ns.length))
            let clampedLen = max(0, min(selectionLength, ns.length - clampedLoc))
            let desiredSelection = NSRange(location: clampedLoc, length: clampedLen)

            if needsInitialState || itemChanged || (textChanged && !isSyncingFromView) {
                let previousSelection = textView.selectedRange()
                hasAppliedInitialState = true
                isSyncingFromSwiftUI = true
                currentItemId = itemId
                if itemChanged {
                    textView.undoManager?.removeAllActions()
                    selectionRestyleState.reset()
                }
                if textChanged {
                    textView.string = text
                    updateParsedDocument(for: text)
                }
                textView.setSelectedRange(desiredSelection)
                selectionRestyleState.lastActiveLineRange = ns.lineRange(for: NSRange(location: clampedLoc, length: 0))
                restyleDocument()
                let selectionChangedForMatch = desiredSelection.length > 0 && (itemChanged || desiredSelection != previousSelection)
                if selectionChangedForMatch && textChanged && !itemChanged {
                    restoreScrollOffset(scrollOffset)
                    textView.scrollRangeToVisible(desiredSelection)
                } else if scrollOffset > 0 {
                    restoreScrollOffset(scrollOffset)
                } else if desiredSelection.length > 0 {
                    textView.scrollRangeToVisible(desiredSelection)
                } else {
                    restoreScrollOffset(scrollOffset)
                }
                isSyncingFromSwiftUI = false
            } else {
                var needsRestyle = themeChanged || styleModeChanged
                if !isSyncingFromView,
                   pendingSelectionFromView == nil,
                   textView.selectedRange() != desiredSelection {
                    isSyncingFromSwiftUI = true
                    textView.setSelectedRange(desiredSelection)
                    if desiredSelection.length > 0 {
                        textView.scrollRangeToVisible(desiredSelection)
                    }
                    if selectionRestyleState.shouldRestyleOnSelectionChange(in: ns, selection: desiredSelection) {
                        needsRestyle = true
                    }
                    isSyncingFromSwiftUI = false
                }
                if needsRestyle {
                    restyleDocument()
                }
            }

            if isFocused, isEditable, let window = textView.window, window.firstResponder !== textView {
                window.makeFirstResponder(textView)
            }
        }

        func textStorage(
            _ textStorage: NSTextStorage,
            didProcessEditing editedMask: NSTextStorageEditActions,
            range editedRange: NSRange,
            changeInLength delta: Int
        ) {
            guard currentIsMarkdown,
                  currentLivePreviewEnabled,
                  !isApplyingAttributes,
                  !isSyncingFromSwiftUI,
                  editedMask.contains(.editedCharacters) else {
                return
            }
            let currentSource = textStorage.string
            guard (currentSource as NSString).length <= MarkdownAttributeMapper.maxLivePreviewUTF16Length else {
                markdownDocument = nil
                parsedSource = nil
                return
            }
            let oldEnd = editedRange.location + max(0, editedRange.length - delta)
            let replacement = (currentSource as NSString).substring(with: editedRange)
            if let existingDoc = markdownDocument,
               parsedSource != nil,
               let updated = try? existingDoc.applyUtf16Edit(
                   utf16Start: UInt32(editedRange.location),
                   utf16End: UInt32(oldEnd),
                   replacement: replacement
               ), updated.source == currentSource {
                parsedSource = currentSource
                return
            }
            markdownDocument = FfiMarkdownDocument.parse(source: currentSource)
            parsedSource = currentSource
        }

        func textDidChange(_ notification: Notification) {
            guard let textView, !isSyncingFromSwiftUI else {
                return
            }
            restyleDocument()
            let currentText = textView.string
            isSyncingFromView = true
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.onTextChange(currentText)
                self.isSyncingFromView = false
            }
        }

        func textViewDidChangeSelection(_ notification: Notification) {
            guard let textView, !isSyncingFromSwiftUI else {
                return
            }
            let sel = textView.selectedRange()
            let ns = textView.string as NSString
            if selectionRestyleState.shouldRestyleOnSelectionChange(in: ns, selection: sel) {
                restyleDocument()
            }
            pendingSelectionFromView = sel
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.onSelectionChange(sel.location, sel.length)
                if self.pendingSelectionFromView == sel {
                    self.pendingSelectionFromView = nil
                }
            }
        }

        private func handleClipBoundsChanged() {
            guard let scrollView = containerScrollView, !isSyncingFromSwiftUI else {
                return
            }
            applyReadableMeasureInset()
            let y = Double(scrollView.contentView.bounds.origin.y)
            onScrollChange(y)
        }

        private func restoreScrollOffset(_ offset: Double) {
            guard let scrollView = containerScrollView else {
                return
            }
            if offset > 0, let textView, let layoutManager = textView.textLayoutManager {
                layoutManager.ensureLayout(for: layoutManager.documentRange)
                textView.layoutSubtreeIfNeeded()
                scrollView.layoutSubtreeIfNeeded()
            }
            let targetY = max(0, CGFloat(offset))
            scrollView.contentView.scroll(to: NSPoint(x: 0, y: targetY))
            scrollView.reflectScrolledClipView(scrollView.contentView)
        }

        private func applyThemeAndMeasure() {
            guard let textView, let scrollView = containerScrollView else {
                return
            }
            let bg = TypicaColorParser.color(hex: currentTheme.tokens.bgPrimary)
            let accent = TypicaColorParser.color(hex: currentTheme.tokens.accent)
            scrollView.backgroundColor = bg
            textView.backgroundColor = bg
            textView.insertionPointColor = accent
            textView.textColor = TypicaColorParser.color(hex: currentTheme.tokens.fgPrimary)
            let usesMono = currentUseMonospaceFont ?? !(currentIsMarkdown && currentLivePreviewEnabled)
            textView.font = usesMono
                ? attributeMapper.resolveMonoFont(typography: currentTheme.typography)
                : attributeMapper.resolveBaseProseFont(typography: currentTheme.typography)
            applyReadableMeasureInset()
        }

        private func applyReadableMeasureInset() {
            guard let textView, let scrollView = containerScrollView else {
                return
            }
            let width = scrollView.contentView.bounds.width
            lastContainerWidth = width
            let horizontalInset: CGFloat
            if currentUseReadableMeasure {
                horizontalInset = width > 0
                    ? attributeMapper.horizontalContainerInset(
                        containerWidth: width,
                        typography: currentTheme.typography
                    )
                    : 24
            } else {
                horizontalInset = 16
            }
            textView.textContainerInset = NSSize(width: horizontalInset, height: 20)
        }

        private func updateParsedDocument(for source: String) {
            if currentIsMarkdown && currentLivePreviewEnabled && (source as NSString).length <= MarkdownAttributeMapper.maxLivePreviewUTF16Length {
                markdownDocument = FfiMarkdownDocument.parse(source: source)
                parsedSource = source
            } else {
                markdownDocument = nil
                parsedSource = nil
            }
        }

        private func restyleDocument() {
            guard let textView, let storage = textView.textStorage else {
                return
            }
            let currentText = textView.string
            let doc: FfiMarkdownDocument?
            let effectiveLivePreview = currentIsMarkdown && currentLivePreviewEnabled
            if effectiveLivePreview && (currentText as NSString).length <= MarkdownAttributeMapper.maxLivePreviewUTF16Length {
                if parsedSource != currentText || markdownDocument == nil {
                    let parsed = FfiMarkdownDocument.parse(source: currentText)
                    markdownDocument = parsed
                    parsedSource = currentText
                    doc = parsed
                } else {
                    doc = markdownDocument
                }
            } else {
                markdownDocument = nil
                parsedSource = nil
                doc = nil
            }
            let marked: NSRange? = textView.hasMarkedText() ? textView.markedRange() : nil
            isApplyingAttributes = true
            restyleCount += 1
            selectionRestyleState.lastStyledSpanWindow = attributeMapper.applyAttributesWithWindow(
                to: storage,
                document: doc,
                theme: currentTheme,
                activeSelection: textView.selectedRange(),
                preservingMarkedRange: marked,
                isLivePreviewEnabled: effectiveLivePreview,
                revealActiveLineSyntax: currentRevealActiveLineSyntax,
                useMonospaceFont: currentUseMonospaceFont
            )
            isApplyingAttributes = false
        }
    }
}

#elseif canImport(UIKit)
import UIKit

@MainActor
public final class TypicaIOSTextView: UITextView, TypicaTextEditingTarget {
    public let keymapCoordinator: TypicaKeymapCoordinator
    public let commandExecutor: TypicaCommandExecutor
    var onFocusChanged: ((Bool) -> Void)?

    public init(
        frame: CGRect,
        textContainer: NSTextContainer,
        keymapCoordinator: TypicaKeymapCoordinator,
        commandExecutor: TypicaCommandExecutor
    ) {
        self.keymapCoordinator = keymapCoordinator
        self.commandExecutor = commandExecutor
        super.init(frame: frame, textContainer: textContainer)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    public var bufferText: String {
        text ?? ""
    }

    public var selectedUTF16Range: NSRange {
        get { selectedRange }
        set {
            let ns = (text ?? "") as NSString
            let loc = max(0, min(newValue.location, ns.length))
            let len = max(0, min(newValue.length, ns.length - loc))
            selectedRange = NSRange(location: loc, length: len)
        }
    }

    public func replaceUTF16Range(_ range: NSRange, with replacement: String) {
        let ns = (text ?? "") as NSString
        let loc = max(0, min(range.location, ns.length))
        let len = max(0, min(range.length, ns.length - loc))
        if let start = position(from: beginningOfDocument, offset: loc),
           let end = position(from: start, offset: len),
           let textRange = textRange(from: start, to: end) {
            replace(textRange, withText: replacement)
        } else {
            let updated = ns.replacingCharacters(in: NSRange(location: loc, length: len), with: replacement)
            text = updated
        }
    }

    public func performUndo() -> Bool {
        guard let undoManager, undoManager.canUndo else {
            return false
        }
        undoManager.undo()
        return true
    }

    public func performRedo() -> Bool {
        guard let undoManager, undoManager.canRedo else {
            return false
        }
        undoManager.redo()
        return true
    }

    public func copyToSystemClipboard(_ string: String) {
        UIPasteboard.general.string = string
    }

    public func pasteFromSystemClipboard() -> String? {
        UIPasteboard.general.string
    }

    public func scrollPage(direction: Int) {
        let page = bounds.height * 0.85 * CGFloat(direction)
        let maxY = max(0, contentSize.height - bounds.height)
        let nextY = max(0, min(maxY, contentOffset.y + page))
        setContentOffset(CGPoint(x: contentOffset.x, y: nextY), animated: false)
    }

    public func recenterCursor() {
        scrollRangeToVisible(selectedRange)
    }

    public func selectAllText() {
        selectAll(nil)
    }

    public func markedNSRange() -> NSRange? {
        guard let markedTextRange else {
            return nil
        }
        let loc = offset(from: beginningOfDocument, to: markedTextRange.start)
        let len = offset(from: markedTextRange.start, to: markedTextRange.end)
        guard loc != NSNotFound, len > 0 else {
            return nil
        }
        return NSRange(location: loc, length: len)
    }

    public override func becomeFirstResponder() -> Bool {
        let ok = super.becomeFirstResponder()
        if ok {
            onFocusChanged?(true)
        }
        return ok
    }

    public override func resignFirstResponder() -> Bool {
        let ok = super.resignFirstResponder()
        if ok {
            onFocusChanged?(false)
        }
        return ok
    }

    public override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        if markedTextRange != nil {
            super.pressesBegan(presses, with: event)
            return
        }
        var consumed = false
        for press in presses {
            guard let key = press.key, let input = HardwareKeyInput.from(key: key) else {
                continue
            }
            if let result = try? commandExecutor.handleKey(
                input,
                hasMarkedText: false,
                coordinator: keymapCoordinator,
                target: self
            ), result.consumed {
                consumed = true
            }
        }
        if !consumed {
            super.pressesBegan(presses, with: event)
        }
    }
}

@MainActor
public struct TypicaIOSEditorContainer {
    public let textView: TypicaIOSTextView
    public let textContentStorage: NSTextContentStorage
    public let textLayoutManager: NSTextLayoutManager
    public let textContainer: NSTextContainer
}

struct IOSTextViewRepresentable: UIViewRepresentable {
    let itemId: String?
    @Binding var text: String
    @Binding var selectionStart: Int
    @Binding var selectionLength: Int
    @Binding var scrollOffset: Double
    @Binding var isFocused: Bool
    let theme: WorkspaceTheme
    let keymapMode: KeymapMode
    let keymapOverridesJson: String?
    let isLivePreviewEnabled: Bool
    let isEditable: Bool
    let revealActiveLineSyntax: Bool
    let isMarkdown: Bool
    let useReadableMeasure: Bool
    let useMonospaceFont: Bool?
    let keymapCoordinator: TypicaKeymapCoordinator
    let onCommand: (String) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(
            itemId: itemId,
            initialText: text,
            theme: theme,
            isLivePreviewEnabled: isLivePreviewEnabled,
            isEditable: isEditable,
            revealActiveLineSyntax: revealActiveLineSyntax,
            isMarkdown: isMarkdown,
            useReadableMeasure: useReadableMeasure,
            useMonospaceFont: useMonospaceFont,
            keymapCoordinator: keymapCoordinator,
            onTextChange: { updated in
                if text != updated {
                    text = updated
                }
            },
            onSelectionChange: { start, length in
                if selectionStart != start {
                    selectionStart = start
                }
                if selectionLength != length {
                    selectionLength = length
                }
            },
            onScrollChange: { offset in
                if abs(scrollOffset - offset) > 0.5 {
                    scrollOffset = offset
                }
            },
            onFocusChange: { focused in
                if isFocused != focused {
                    isFocused = focused
                }
            },
            onCommand: onCommand
        )
    }

    func makeUIView(context: Context) -> TypicaIOSTextView {
        let container = TypicaTextKit2View.makePlatformContainer(
            initialText: text,
            theme: theme,
            keymapMode: keymapMode,
            keymapOverridesJson: keymapOverridesJson,
            keymapCoordinator: keymapCoordinator,
            onCommand: onCommand
        )
        context.coordinator.attach(container: container)
        return container.textView
    }

    func updateUIView(_ textView: TypicaIOSTextView, context: Context) {
        context.coordinator.update(
            itemId: itemId,
            text: text,
            selectionStart: selectionStart,
            selectionLength: selectionLength,
            scrollOffset: scrollOffset,
            isFocused: isFocused,
            theme: theme,
            keymapMode: keymapMode,
            keymapOverridesJson: keymapOverridesJson,
            isLivePreviewEnabled: isLivePreviewEnabled,
            isEditable: isEditable,
            revealActiveLineSyntax: revealActiveLineSyntax,
            isMarkdown: isMarkdown,
            useReadableMeasure: useReadableMeasure,
            useMonospaceFont: useMonospaceFont
        )
    }

    @MainActor
    final class Coordinator: NSObject, UITextViewDelegate, @preconcurrency NSTextStorageDelegate {
        private var currentItemId: String?
        private var markdownDocument: FfiMarkdownDocument?
        private var parsedSource: String?
        private let attributeMapper = MarkdownAttributeMapper()
        private let keymapCoordinator: TypicaKeymapCoordinator
        private var currentTheme: WorkspaceTheme
        private var currentLivePreviewEnabled: Bool
        private var currentIsEditable: Bool
        private var currentRevealActiveLineSyntax: Bool
        private var currentIsMarkdown: Bool
        private var currentUseReadableMeasure: Bool
        private var currentUseMonospaceFont: Bool?
        private weak var textView: TypicaIOSTextView?
        private var selectionRestyleState = TypicaSelectionRestyleState()
        private(set) var restyleCount = 0
        private var lastContainerWidth: CGFloat = 0
        private var isSyncingFromView = false
        private var isSyncingFromSwiftUI = false
        private var isApplyingAttributes = false
        private var hasAppliedInitialState = false
        private var pendingSelectionFromView: NSRange?

        private let onTextChange: (String) -> Void
        private let onSelectionChange: (Int, Int) -> Void
        private let onScrollChange: (Double) -> Void
        private let onFocusChange: (Bool) -> Void
        private let onCommand: (String) -> Void

        init(
            itemId: String?,
            initialText: String,
            theme: WorkspaceTheme,
            isLivePreviewEnabled: Bool = true,
            isEditable: Bool = true,
            revealActiveLineSyntax: Bool = true,
            isMarkdown: Bool = true,
            useReadableMeasure: Bool = true,
            useMonospaceFont: Bool? = nil,
            keymapCoordinator: TypicaKeymapCoordinator,
            onTextChange: @escaping (String) -> Void,
            onSelectionChange: @escaping (Int, Int) -> Void,
            onScrollChange: @escaping (Double) -> Void,
            onFocusChange: @escaping (Bool) -> Void,
            onCommand: @escaping (String) -> Void
        ) {
            self.currentItemId = itemId
            if isMarkdown && isLivePreviewEnabled && (initialText as NSString).length <= MarkdownAttributeMapper.maxLivePreviewUTF16Length {
                self.markdownDocument = FfiMarkdownDocument.parse(source: initialText)
                self.parsedSource = initialText
            } else {
                self.markdownDocument = nil
                self.parsedSource = nil
            }
            self.currentTheme = theme
            self.currentLivePreviewEnabled = isLivePreviewEnabled
            self.currentIsEditable = isEditable
            self.currentRevealActiveLineSyntax = revealActiveLineSyntax
            self.currentIsMarkdown = isMarkdown
            self.currentUseReadableMeasure = useReadableMeasure
            self.currentUseMonospaceFont = useMonospaceFont
            self.keymapCoordinator = keymapCoordinator
            self.onTextChange = onTextChange
            self.onSelectionChange = onSelectionChange
            self.onScrollChange = onScrollChange
            self.onFocusChange = onFocusChange
            self.onCommand = onCommand
        }

        func attach(container: TypicaIOSEditorContainer) {
            textView = container.textView
            container.textView.isEditable = currentIsEditable
            container.textView.isSelectable = true
            container.textView.delegate = self
            container.textView.textStorage.delegate = self
            container.textView.onFocusChanged = { [weak self] focused in
                self?.onFocusChange(focused)
            }
            applyThemeAndMeasure()
            restyleDocument()
        }

        func update(
            itemId: String?,
            text: String,
            selectionStart: Int,
            selectionLength: Int,
            scrollOffset: Double,
            isFocused: Bool,
            theme: WorkspaceTheme,
            keymapMode: KeymapMode,
            keymapOverridesJson: String? = nil,
            isLivePreviewEnabled: Bool = true,
            isEditable: Bool = true,
            revealActiveLineSyntax: Bool = true,
            isMarkdown: Bool = true,
            useReadableMeasure: Bool = true,
            useMonospaceFont: Bool? = nil
        ) {
            guard let textView else {
                return
            }
            if keymapCoordinator.keymapMode != keymapMode {
                keymapCoordinator.setMode(keymapMode)
            }
            if keymapCoordinator.overridesJson != keymapOverridesJson {
                try? keymapCoordinator.applyOverridesJson(keymapOverridesJson)
            }
            if currentIsEditable != isEditable {
                currentIsEditable = isEditable
                textView.isEditable = isEditable
                textView.isSelectable = true
            }
            if textView.markedTextRange != nil {
                return
            }

            let needsInitialState = !hasAppliedInitialState
            let itemChanged = itemId != currentItemId
            let themeChanged = theme != currentTheme
            let textChanged = text != (textView.text ?? "")
            let styleModeChanged = isLivePreviewEnabled != currentLivePreviewEnabled
                || revealActiveLineSyntax != currentRevealActiveLineSyntax
                || isMarkdown != currentIsMarkdown
                || useReadableMeasure != currentUseReadableMeasure
                || useMonospaceFont != currentUseMonospaceFont

            if styleModeChanged {
                currentLivePreviewEnabled = isLivePreviewEnabled
                currentRevealActiveLineSyntax = revealActiveLineSyntax
                currentIsMarkdown = isMarkdown
                currentUseReadableMeasure = useReadableMeasure
                currentUseMonospaceFont = useMonospaceFont
            }

            if themeChanged {
                currentTheme = theme
            }
            applyThemeAndMeasure()

            let ns = text as NSString
            let clampedLoc = max(0, min(selectionStart, ns.length))
            let clampedLen = max(0, min(selectionLength, ns.length - clampedLoc))
            let desiredSelection = NSRange(location: clampedLoc, length: clampedLen)

            if needsInitialState || itemChanged || (textChanged && !isSyncingFromView) {
                let previousSelection = textView.selectedRange
                hasAppliedInitialState = true
                isSyncingFromSwiftUI = true
                currentItemId = itemId
                if itemChanged {
                    textView.undoManager?.removeAllActions()
                    selectionRestyleState.reset()
                }
                if textChanged {
                    textView.text = text
                    updateParsedDocument(for: text)
                }
                textView.selectedRange = desiredSelection
                selectionRestyleState.lastActiveLineRange = ns.lineRange(for: NSRange(location: clampedLoc, length: 0))
                restyleDocument()
                if scrollOffset > 0 {
                    if let layoutManager = textView.textLayoutManager {
                        layoutManager.ensureLayout(for: layoutManager.documentRange)
                    }
                    textView.layoutIfNeeded()
                }
                let selectionChangedForMatch = desiredSelection.length > 0 && (itemChanged || desiredSelection != previousSelection)
                if selectionChangedForMatch && textChanged && !itemChanged {
                    textView.setContentOffset(CGPoint(x: 0, y: max(0, CGFloat(scrollOffset))), animated: false)
                    textView.scrollRangeToVisible(desiredSelection)
                } else if scrollOffset <= 0 && desiredSelection.length > 0 {
                    textView.scrollRangeToVisible(desiredSelection)
                } else {
                    textView.setContentOffset(CGPoint(x: 0, y: max(0, CGFloat(scrollOffset))), animated: false)
                }
                isSyncingFromSwiftUI = false
            } else {
                var needsRestyle = themeChanged || styleModeChanged
                if !isSyncingFromView,
                   pendingSelectionFromView == nil,
                   textView.selectedRange != desiredSelection {
                    isSyncingFromSwiftUI = true
                    textView.selectedRange = desiredSelection
                    if desiredSelection.length > 0 {
                        textView.scrollRangeToVisible(desiredSelection)
                    }
                    if selectionRestyleState.shouldRestyleOnSelectionChange(in: ns, selection: desiredSelection) {
                        needsRestyle = true
                    }
                    isSyncingFromSwiftUI = false
                }
                if needsRestyle {
                    restyleDocument()
                }
            }

            if isFocused, isEditable, !textView.isFirstResponder {
                _ = textView.becomeFirstResponder()
            }
        }

        func textStorage(
            _ textStorage: NSTextStorage,
            didProcessEditing editedMask: NSTextStorage.EditActions,
            range editedRange: NSRange,
            changeInLength delta: Int
        ) {
            guard currentIsMarkdown,
                  currentLivePreviewEnabled,
                  !isApplyingAttributes,
                  !isSyncingFromSwiftUI,
                  editedMask.contains(.editedCharacters) else {
                return
            }
            let currentSource = textStorage.string
            guard (currentSource as NSString).length <= MarkdownAttributeMapper.maxLivePreviewUTF16Length else {
                markdownDocument = nil
                parsedSource = nil
                return
            }
            let oldEnd = editedRange.location + max(0, editedRange.length - delta)
            let replacement = (currentSource as NSString).substring(with: editedRange)
            if let existingDoc = markdownDocument,
               parsedSource != nil,
               let updated = try? existingDoc.applyUtf16Edit(
                   utf16Start: UInt32(editedRange.location),
                   utf16End: UInt32(oldEnd),
                   replacement: replacement
               ), updated.source == currentSource {
                parsedSource = currentSource
                return
            }
            markdownDocument = FfiMarkdownDocument.parse(source: currentSource)
            parsedSource = currentSource
        }

        func textViewDidChange(_ textView: UITextView) {
            guard !isSyncingFromSwiftUI else {
                return
            }
            restyleDocument()
            let currentText = textView.text ?? ""
            isSyncingFromView = true
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.onTextChange(currentText)
                self.isSyncingFromView = false
            }
        }

        func textViewDidChangeSelection(_ textView: UITextView) {
            guard !isSyncingFromSwiftUI else {
                return
            }
            let sel = textView.selectedRange
            let ns = (textView.text ?? "") as NSString
            if selectionRestyleState.shouldRestyleOnSelectionChange(in: ns, selection: sel) {
                restyleDocument()
            }
            pendingSelectionFromView = sel
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.onSelectionChange(sel.location, sel.length)
                if self.pendingSelectionFromView == sel {
                    self.pendingSelectionFromView = nil
                }
            }
        }

        func scrollViewDidScroll(_ scrollView: UIScrollView) {
            guard !isSyncingFromSwiftUI else {
                return
            }
            onScrollChange(Double(scrollView.contentOffset.y))
        }

        private func applyThemeAndMeasure() {
            guard let textView else {
                return
            }
            let bg = TypicaColorParser.color(hex: currentTheme.tokens.bgPrimary)
            let accent = TypicaColorParser.color(hex: currentTheme.tokens.accent)
            textView.backgroundColor = bg
            textView.tintColor = accent
            textView.textColor = TypicaColorParser.color(hex: currentTheme.tokens.fgPrimary)
            let usesMono = currentUseMonospaceFont ?? !(currentIsMarkdown && currentLivePreviewEnabled)
            textView.font = usesMono
                ? attributeMapper.resolveMonoFont(typography: currentTheme.typography)
                : attributeMapper.resolveBaseProseFont(typography: currentTheme.typography)
            let width = textView.bounds.width
            let horizontalInset: CGFloat
            if currentUseReadableMeasure {
                horizontalInset = width > 0
                    ? attributeMapper.horizontalContainerInset(
                        containerWidth: width,
                        typography: currentTheme.typography
                    )
                    : 16
            } else {
                horizontalInset = 12
            }
            textView.textContainerInset = UIEdgeInsets(
                top: 16,
                left: horizontalInset,
                bottom: 16,
                right: horizontalInset
            )
        }

        private func updateParsedDocument(for source: String) {
            if currentIsMarkdown && currentLivePreviewEnabled && (source as NSString).length <= MarkdownAttributeMapper.maxLivePreviewUTF16Length {
                markdownDocument = FfiMarkdownDocument.parse(source: source)
                parsedSource = source
            } else {
                markdownDocument = nil
                parsedSource = nil
            }
        }

        private func restyleDocument() {
            guard let textView else {
                return
            }
            let currentText = textView.text ?? ""
            let doc: FfiMarkdownDocument?
            let effectiveLivePreview = currentIsMarkdown && currentLivePreviewEnabled
            if effectiveLivePreview && (currentText as NSString).length <= MarkdownAttributeMapper.maxLivePreviewUTF16Length {
                if parsedSource != currentText || markdownDocument == nil {
                    let parsed = FfiMarkdownDocument.parse(source: currentText)
                    markdownDocument = parsed
                    parsedSource = currentText
                    doc = parsed
                } else {
                    doc = markdownDocument
                }
            } else {
                markdownDocument = nil
                parsedSource = nil
                doc = nil
            }
            isApplyingAttributes = true
            restyleCount += 1
            selectionRestyleState.lastStyledSpanWindow = attributeMapper.applyAttributesWithWindow(
                to: textView.textStorage,
                document: doc,
                theme: currentTheme,
                activeSelection: textView.selectedRange,
                preservingMarkedRange: textView.markedNSRange(),
                isLivePreviewEnabled: effectiveLivePreview,
                revealActiveLineSyntax: currentRevealActiveLineSyntax,
                useMonospaceFont: currentUseMonospaceFont
            )
            isApplyingAttributes = false
        }
    }
}
#endif

public struct TypicaTextKit2View: View {
    private let itemId: String?
    @Binding private var text: String
    @Binding private var selectionStart: Int
    @Binding private var selectionLength: Int
    @Binding private var scrollOffset: Double
    @Binding private var isFocused: Bool
    private let theme: WorkspaceTheme
    private let keymapMode: KeymapMode
    private let keymapOverridesJson: String?
    private let isLivePreviewEnabled: Bool
    private let isEditable: Bool
    private let revealActiveLineSyntax: Bool
    private let isMarkdown: Bool
    private let useReadableMeasure: Bool
    private let useMonospaceFont: Bool?
    private let onCommand: (String) -> Void
    @State private var keymapCoordinator: TypicaKeymapCoordinator

    public init(
        itemId: String? = nil,
        text: Binding<String>,
        selectionStart: Binding<Int> = .constant(0),
        selectionLength: Binding<Int> = .constant(0),
        scrollOffset: Binding<Double> = .constant(0),
        isFocused: Binding<Bool> = .constant(false),
        theme: WorkspaceTheme = .fallbackLight,
        keymapMode: KeymapMode = .default,
        keymapOverridesJson: String? = nil,
        isLivePreviewEnabled: Bool = true,
        isEditable: Bool = true,
        revealActiveLineSyntax: Bool = true,
        isMarkdown: Bool = true,
        useReadableMeasure: Bool = true,
        useMonospaceFont: Bool? = nil,
        onCommand: @escaping (String) -> Void = { _ in }
    ) {
        self.itemId = itemId
        self._text = text
        self._selectionStart = selectionStart
        self._selectionLength = selectionLength
        self._scrollOffset = scrollOffset
        self._isFocused = isFocused
        self.theme = theme
        self.keymapMode = keymapMode
        self.keymapOverridesJson = keymapOverridesJson
        self.isLivePreviewEnabled = isLivePreviewEnabled
        self.isEditable = isEditable
        self.revealActiveLineSyntax = revealActiveLineSyntax
        self.isMarkdown = isMarkdown
        self.useReadableMeasure = useReadableMeasure
        self.useMonospaceFont = useMonospaceFont
        self.onCommand = onCommand
        self._keymapCoordinator = State(
            initialValue: TypicaKeymapCoordinator(mode: keymapMode, overridesJson: keymapOverridesJson)
        )
    }

    public var body: some View {
        VStack(spacing: 0) {
            #if canImport(AppKit)
            MacTextViewRepresentable(
                itemId: itemId,
                text: $text,
                selectionStart: $selectionStart,
                selectionLength: $selectionLength,
                scrollOffset: $scrollOffset,
                isFocused: $isFocused,
                theme: theme,
                keymapMode: keymapMode,
                keymapOverridesJson: keymapOverridesJson,
                isLivePreviewEnabled: isLivePreviewEnabled,
                isEditable: isEditable,
                revealActiveLineSyntax: revealActiveLineSyntax,
                isMarkdown: isMarkdown,
                useReadableMeasure: useReadableMeasure,
                useMonospaceFont: useMonospaceFont,
                keymapCoordinator: keymapCoordinator,
                onCommand: onCommand
            )
            #elseif canImport(UIKit)
            IOSTextViewRepresentable(
                itemId: itemId,
                text: $text,
                selectionStart: $selectionStart,
                selectionLength: $selectionLength,
                scrollOffset: $scrollOffset,
                isFocused: $isFocused,
                theme: theme,
                keymapMode: keymapMode,
                keymapOverridesJson: keymapOverridesJson,
                isLivePreviewEnabled: isLivePreviewEnabled,
                isEditable: isEditable,
                revealActiveLineSyntax: revealActiveLineSyntax,
                isMarkdown: isMarkdown,
                useReadableMeasure: useReadableMeasure,
                useMonospaceFont: useMonospaceFont,
                keymapCoordinator: keymapCoordinator,
                onCommand: onCommand
            )
            #endif

            if isEditable && (keymapMode != .default || keymapCoordinator.pendingHint != nil) {
                statusBar
            }
        }
    }

    private var statusBar: some View {
        HStack(spacing: 10) {
            Text(modeBadgeLabel)
                .font(.caption.monospaced().weight(.semibold))
                .foregroundStyle(Color(typicaColorHex: theme.tokens.accent))
            if !keymapCoordinator.commandBuffer.isEmpty && keymapCoordinator.vimMode == .command {
                Text(":\(keymapCoordinator.commandBuffer)")
                    .font(.caption.monospaced())
                    .foregroundStyle(Color(typicaColorHex: theme.tokens.fgPrimary))
            } else if let hint = keymapCoordinator.pendingHint, !hint.isEmpty {
                Text(hint)
                    .font(.caption.monospaced())
                    .foregroundStyle(Color(typicaColorHex: theme.tokens.fgSecondary))
            }
            Spacer()
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(Color(typicaColorHex: theme.tokens.bgSecondary))
    }

    private var modeBadgeLabel: String {
        switch keymapMode {
        case .default:
            return "DEFAULT"
        case .vim:
            return "VIM • \(keymapCoordinator.vimMode.displayBadge)"
        case .emacs:
            return "EMACS"
        }
    }

    #if canImport(AppKit)
    @MainActor
    public static func makePlatformContainer(
        initialText: String,
        theme: WorkspaceTheme,
        keymapMode: KeymapMode = .default,
        keymapOverridesJson: String? = nil,
        keymapCoordinator: TypicaKeymapCoordinator? = nil,
        onCommand: @escaping (String) -> Void = { _ in }
    ) -> TypicaMacEditorContainer {
        let textContentStorage = NSTextContentStorage()
        let textLayoutManager = NSTextLayoutManager()
        textContentStorage.addTextLayoutManager(textLayoutManager)
        let textContainer = NSTextContainer(size: NSSize(width: 800, height: CGFloat.greatestFiniteMagnitude))
        textContainer.widthTracksTextView = true
        textLayoutManager.textContainer = textContainer

        let coordinator = keymapCoordinator ?? TypicaKeymapCoordinator(
            mode: keymapMode,
            overridesJson: keymapOverridesJson
        )
        let executor = TypicaCommandExecutor(onWorkspaceCommand: onCommand)
        let textView = TypicaMacTextView(
            frame: NSRect(x: 0, y: 0, width: 800, height: 600),
            textContainer: textContainer,
            keymapCoordinator: coordinator,
            commandExecutor: executor
        )
        textView.minSize = NSSize(width: 0, height: 0)
        textView.maxSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)
        textView.isVerticallyResizable = true
        textView.isHorizontallyResizable = false
        textView.autoresizingMask = [.width]
        textView.allowsUndo = true
        textView.isRichText = true
        textView.importsGraphics = false
        textView.usesFontPanel = false
        textView.usesRuler = false
        textView.isAutomaticQuoteSubstitutionEnabled = false
        textView.isAutomaticDashSubstitutionEnabled = false
        textView.isAutomaticTextReplacementEnabled = false
        textView.isAutomaticSpellingCorrectionEnabled = false
        textView.string = initialText

        let scrollView = NSScrollView()
        scrollView.hasVerticalScroller = true
        scrollView.hasHorizontalScroller = false
        scrollView.drawsBackground = true
        scrollView.borderType = .noBorder
        scrollView.documentView = textView

        return TypicaMacEditorContainer(
            scrollView: scrollView,
            textView: textView,
            textContentStorage: textContentStorage,
            textLayoutManager: textLayoutManager,
            textContainer: textContainer
        )
    }
    #elseif canImport(UIKit)
    @MainActor
    public static func makePlatformContainer(
        initialText: String,
        theme: WorkspaceTheme,
        keymapMode: KeymapMode = .default,
        keymapOverridesJson: String? = nil,
        keymapCoordinator: TypicaKeymapCoordinator? = nil,
        onCommand: @escaping (String) -> Void = { _ in }
    ) -> TypicaIOSEditorContainer {
        let textContentStorage = NSTextContentStorage()
        let textLayoutManager = NSTextLayoutManager()
        textContentStorage.addTextLayoutManager(textLayoutManager)
        let textContainer = NSTextContainer(size: CGSize(width: 390, height: CGFloat.greatestFiniteMagnitude))
        textContainer.widthTracksTextView = true
        textLayoutManager.textContainer = textContainer

        let coordinator = keymapCoordinator ?? TypicaKeymapCoordinator(
            mode: keymapMode,
            overridesJson: keymapOverridesJson
        )
        let executor = TypicaCommandExecutor(onWorkspaceCommand: onCommand)
        let textView = TypicaIOSTextView(
            frame: CGRect(x: 0, y: 0, width: 390, height: 600),
            textContainer: textContainer,
            keymapCoordinator: coordinator,
            commandExecutor: executor
        )
        textView.autocorrectionType = .default
        textView.smartQuotesType = .no
        textView.smartDashesType = .no
        textView.text = initialText

        return TypicaIOSEditorContainer(
            textView: textView,
            textContentStorage: textContentStorage,
            textLayoutManager: textLayoutManager,
            textContainer: textContainer
        )
    }
    #endif
}

private extension Color {
    init(typicaColorHex hex: String) {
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

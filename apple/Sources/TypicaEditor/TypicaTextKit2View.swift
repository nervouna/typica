import SwiftUI
import TypicaCore
import TypicaFFI

@MainActor
public protocol TypicaUndoableTextEditor: AnyObject {
    var editorItemId: String? { get }
    var editorText: String { get }
    var isEditorEditable: Bool { get }
    func applyUndoableReplacements(
        ranges: [NSRange],
        with replacement: String,
        actionName: String,
        resultingSelection: NSRange?
    ) -> Bool
}

@MainActor
public final class TypicaEditorReplaceBridge {
    private final class WeakEditor {
        weak var editor: (any TypicaUndoableTextEditor)?
        init(_ editor: any TypicaUndoableTextEditor) {
            self.editor = editor
        }
    }

    private var entries: [ObjectIdentifier: WeakEditor] = [:]
    private var order: [ObjectIdentifier] = []

    public init() {}

    public func register(_ editor: any TypicaUndoableTextEditor) {
        let id = ObjectIdentifier(editor)
        entries[id] = WeakEditor(editor)
        order.removeAll { $0 == id }
        order.append(id)
        prune()
    }

    public func unregister(_ editor: any TypicaUndoableTextEditor) {
        let id = ObjectIdentifier(editor)
        entries.removeValue(forKey: id)
        order.removeAll { $0 == id }
        prune()
    }

    @discardableResult
    public func applyReplacements(
        itemId: String,
        expectedText: String,
        ranges: [NSRange],
        with replacement: String,
        actionName: String,
        resultingSelection: NSRange?
    ) -> Bool {
        prune()
        for id in order.reversed() {
            guard let editor = entries[id]?.editor,
                  editor.isEditorEditable,
                  editor.editorItemId == itemId,
                  editor.editorText == expectedText else {
                continue
            }
            if editor.applyUndoableReplacements(
                ranges: ranges,
                with: replacement,
                actionName: actionName,
                resultingSelection: resultingSelection
            ) {
                return true
            }
        }
        return false
    }

    private func prune() {
        order.removeAll { entries[$0]?.editor == nil }
        entries = entries.filter { $0.value.editor != nil }
    }
}

private struct TypicaEditorReplaceBridgeKey: EnvironmentKey {
    static let defaultValue: TypicaEditorReplaceBridge? = nil
}

public extension EnvironmentValues {
    var typicaEditorReplaceBridge: TypicaEditorReplaceBridge? {
        get { self[TypicaEditorReplaceBridgeKey.self] }
        set { self[TypicaEditorReplaceBridgeKey.self] = newValue }
    }
}

private func validatedDescendingRanges(_ ranges: [NSRange], utf16Length: Int) -> [NSRange]? {
    guard !ranges.isEmpty else {
        return nil
    }
    let sorted = ranges.sorted { lhs, rhs in
        if lhs.location != rhs.location {
            return lhs.location > rhs.location
        }
        return lhs.length > rhs.length
    }
    var previousLocation = utf16Length
    for range in sorted {
        guard range.location >= 0,
              range.length >= 0,
              NSMaxRange(range) <= previousLocation else {
            return nil
        }
        previousLocation = range.location
    }
    return sorted
}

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
    let selectionStart: Binding<Int>?
    let selectionLength: Binding<Int>?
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
        let syncExternalSelection = selectionStart != nil || selectionLength != nil
        return Coordinator(
            itemId: itemId,
            initialText: text,
            theme: theme,
            syncExternalSelection: syncExternalSelection,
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
                if let selectionStart, selectionStart.wrappedValue != start {
                    selectionStart.wrappedValue = start
                }
                if let selectionLength, selectionLength.wrappedValue != length {
                    selectionLength.wrappedValue = length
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
        coordinator.updateReplaceBridge(context.environment.typicaEditorReplaceBridge)
        return container.scrollView
    }

    func updateNSView(_ scrollView: NSScrollView, context: Context) {
        context.coordinator.updateReplaceBridge(context.environment.typicaEditorReplaceBridge)
        context.coordinator.update(
            itemId: itemId,
            text: text,
            selectionStart: selectionStart?.wrappedValue ?? 0,
            selectionLength: selectionLength?.wrappedValue ?? 0,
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

    static func dismantleNSView(_ scrollView: NSScrollView, coordinator: Coordinator) {
        coordinator.detachReplaceBridge()
    }

    @MainActor
    final class Coordinator: NSObject, NSTextViewDelegate, @preconcurrency NSTextStorageDelegate, TypicaUndoableTextEditor {
        private var currentItemId: String?
        private var markdownDocument: FfiMarkdownDocument?
        private var parsedSource: String?
        private let attributeMapper = MarkdownAttributeMapper()
        private let keymapCoordinator: TypicaKeymapCoordinator
        private let syncExternalSelection: Bool
        private var currentTheme: WorkspaceTheme
        private var currentLivePreviewEnabled: Bool
        private var currentIsEditable: Bool
        private var currentRevealActiveLineSyntax: Bool
        private var currentIsMarkdown: Bool
        private var currentUseReadableMeasure: Bool
        private var currentUseMonospaceFont: Bool?
        private weak var containerScrollView: NSScrollView?
        private weak var textView: TypicaMacTextView?
        private weak var replaceBridge: TypicaEditorReplaceBridge?
        private var selectionRestyleState = TypicaSelectionRestyleState()
        private(set) var restyleCount = 0
        private var lastContainerWidth: CGFloat = 0
        private var pendingViewTextSyncCount = 0
        private var isSyncingFromView: Bool { pendingViewTextSyncCount > 0 }
        private var isSyncingFromSwiftUI = false
        private var isApplyingUndoableReplacements = false
        private var hasPendingUndoTextSync = false
        private var isApplyingAttributes = false
        private var hasAppliedInitialState = false
        private var pendingSelectionFromView: NSRange?

        private let onTextChange: (String) -> Void
        private let onSelectionChange: (Int, Int) -> Void
        private let onScrollChange: (Double) -> Void
        private let onFocusChange: (Bool) -> Void
        private let onCommand: (String) -> Void

        var editorItemId: String? { currentItemId }
        var editorText: String { textView?.string ?? "" }
        var isEditorEditable: Bool { currentIsEditable && (textView?.isEditable ?? false) }

        init(
            itemId: String?,
            initialText: String,
            theme: WorkspaceTheme,
            syncExternalSelection: Bool = true,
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
            self.syncExternalSelection = syncExternalSelection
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

        func updateReplaceBridge(_ bridge: TypicaEditorReplaceBridge?) {
            if replaceBridge !== bridge {
                replaceBridge?.unregister(self)
                replaceBridge = bridge
            }
            if currentIsEditable {
                replaceBridge?.register(self)
            } else {
                replaceBridge?.unregister(self)
            }
        }

        func detachReplaceBridge() {
            replaceBridge?.unregister(self)
            replaceBridge = nil
        }

        func applyUndoableReplacements(
            ranges: [NSRange],
            with replacement: String,
            actionName: String,
            resultingSelection: NSRange?
        ) -> Bool {
            guard currentIsEditable,
                  let textView,
                  textView.isEditable,
                  !textView.hasMarkedText() else {
                return false
            }
            let ns = textView.string as NSString
            guard let sortedRanges = validatedDescendingRanges(ranges, utf16Length: ns.length) else {
                return false
            }
            let undoManager = textView.undoManager
            let shouldToggleGroupsByEvent = (undoManager?.groupsByEvent == true && undoManager?.groupingLevel == 0)
            textView.breakUndoCoalescing()
            if shouldToggleGroupsByEvent {
                undoManager?.groupsByEvent = false
            }
            isApplyingUndoableReplacements = true
            undoManager?.beginUndoGrouping()
            var appliedAny = false
            for range in sortedRanges {
                if textView.shouldChangeText(in: range, replacementString: replacement) {
                    textView.textStorage?.replaceCharacters(in: range, with: replacement)
                    textView.didChangeText()
                    appliedAny = true
                }
            }
            if appliedAny {
                undoManager?.setActionName(actionName)
            }
            undoManager?.endUndoGrouping()
            if shouldToggleGroupsByEvent {
                undoManager?.groupsByEvent = true
            }
            textView.breakUndoCoalescing()
            isApplyingUndoableReplacements = false
            if appliedAny {
                if let resultingSelection {
                    let updatedNS = textView.string as NSString
                    let loc = max(0, min(resultingSelection.location, updatedNS.length))
                    let len = max(0, min(resultingSelection.length, updatedNS.length - loc))
                    let clamped = NSRange(location: loc, length: len)
                    pendingSelectionFromView = nil
                    isSyncingFromSwiftUI = true
                    textView.setSelectedRange(clamped)
                    if clamped.length > 0 {
                        textView.scrollRangeToVisible(clamped)
                    }
                    isSyncingFromSwiftUI = false
                }
                restyleDocument()
            }
            return appliedAny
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
                if isEditable {
                    replaceBridge?.register(self)
                } else {
                    replaceBridge?.unregister(self)
                }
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
                let targetSelection: NSRange
                if syncExternalSelection {
                    targetSelection = desiredSelection
                    textView.setSelectedRange(targetSelection)
                } else if itemChanged {
                    targetSelection = NSRange(location: 0, length: 0)
                    textView.setSelectedRange(targetSelection)
                } else {
                    let prevLoc = max(0, min(previousSelection.location, ns.length))
                    let prevLen = max(0, min(previousSelection.length, ns.length - prevLoc))
                    targetSelection = NSRange(location: prevLoc, length: prevLen)
                    if textChanged {
                        textView.setSelectedRange(targetSelection)
                    }
                }
                selectionRestyleState.lastActiveLineRange = ns.lineRange(for: NSRange(location: targetSelection.location, length: 0))
                restyleDocument()
                let selectionChangedForMatch = syncExternalSelection && targetSelection.length > 0 && (itemChanged || targetSelection != previousSelection)
                if selectionChangedForMatch && textChanged && !itemChanged {
                    restoreScrollOffset(scrollOffset)
                    textView.scrollRangeToVisible(targetSelection)
                } else if scrollOffset > 0 {
                    restoreScrollOffset(scrollOffset)
                } else if syncExternalSelection && targetSelection.length > 0 {
                    textView.scrollRangeToVisible(targetSelection)
                } else {
                    restoreScrollOffset(scrollOffset)
                }
                isSyncingFromSwiftUI = false
            } else {
                var needsRestyle = themeChanged || styleModeChanged
                if syncExternalSelection,
                   !isSyncingFromView,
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
            guard !isApplyingAttributes,
                  !isSyncingFromSwiftUI,
                  !isApplyingUndoableReplacements,
                  editedMask.contains(.editedCharacters) else {
                return
            }
            if let undoManager = textView?.undoManager,
               undoManager.isUndoing || undoManager.isRedoing {
                scheduleUndoRedoSync()
            }
            guard currentIsMarkdown, currentLivePreviewEnabled else {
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

        private func scheduleUndoRedoSync() {
            guard !hasPendingUndoTextSync else {
                return
            }
            hasPendingUndoTextSync = true
            pendingViewTextSyncCount += 1
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.hasPendingUndoTextSync = false
                if let textView = self.textView {
                    self.restyleDocument()
                    self.onTextChange(textView.string)
                }
                self.pendingViewTextSyncCount = max(0, self.pendingViewTextSyncCount - 1)
            }
        }

        func textDidChange(_ notification: Notification) {
            guard let textView, !isSyncingFromSwiftUI, !isApplyingUndoableReplacements else {
                return
            }
            restyleDocument()
            let currentText = textView.string
            pendingViewTextSyncCount += 1
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.onTextChange(currentText)
                self.pendingViewTextSyncCount = max(0, self.pendingViewTextSyncCount - 1)
            }
        }

        func textViewDidChangeSelection(_ notification: Notification) {
            guard let textView, !isSyncingFromSwiftUI, !isApplyingUndoableReplacements else {
                return
            }
            let sel = textView.selectedRange()
            let ns = textView.string as NSString
            if selectionRestyleState.shouldRestyleOnSelectionChange(in: ns, selection: sel) {
                restyleDocument()
            }
            guard syncExternalSelection else {
                return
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
    let selectionStart: Binding<Int>?
    let selectionLength: Binding<Int>?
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
        let syncExternalSelection = selectionStart != nil || selectionLength != nil
        return Coordinator(
            itemId: itemId,
            initialText: text,
            theme: theme,
            syncExternalSelection: syncExternalSelection,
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
                if let selectionStart, selectionStart.wrappedValue != start {
                    selectionStart.wrappedValue = start
                }
                if let selectionLength, selectionLength.wrappedValue != length {
                    selectionLength.wrappedValue = length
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
        context.coordinator.updateReplaceBridge(context.environment.typicaEditorReplaceBridge)
        return container.textView
    }

    func updateUIView(_ textView: TypicaIOSTextView, context: Context) {
        context.coordinator.updateReplaceBridge(context.environment.typicaEditorReplaceBridge)
        context.coordinator.update(
            itemId: itemId,
            text: text,
            selectionStart: selectionStart?.wrappedValue ?? 0,
            selectionLength: selectionLength?.wrappedValue ?? 0,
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

    static func dismantleUIView(_ textView: TypicaIOSTextView, coordinator: Coordinator) {
        coordinator.detachReplaceBridge()
    }

    @MainActor
    final class Coordinator: NSObject, UITextViewDelegate, @preconcurrency NSTextStorageDelegate, TypicaUndoableTextEditor {
        private var currentItemId: String?
        private var markdownDocument: FfiMarkdownDocument?
        private var parsedSource: String?
        private let attributeMapper = MarkdownAttributeMapper()
        private let keymapCoordinator: TypicaKeymapCoordinator
        private let syncExternalSelection: Bool
        private var currentTheme: WorkspaceTheme
        private var currentLivePreviewEnabled: Bool
        private var currentIsEditable: Bool
        private var currentRevealActiveLineSyntax: Bool
        private var currentIsMarkdown: Bool
        private var currentUseReadableMeasure: Bool
        private var currentUseMonospaceFont: Bool?
        private weak var textView: TypicaIOSTextView?
        private weak var replaceBridge: TypicaEditorReplaceBridge?
        private var selectionRestyleState = TypicaSelectionRestyleState()
        private(set) var restyleCount = 0
        private var lastContainerWidth: CGFloat = 0
        private var pendingViewTextSyncCount = 0
        private var isSyncingFromView: Bool { pendingViewTextSyncCount > 0 }
        private var isSyncingFromSwiftUI = false
        private var isApplyingUndoableReplacements = false
        private var isApplyingAttributes = false
        private var hasAppliedInitialState = false
        private var pendingSelectionFromView: NSRange?

        private let onTextChange: (String) -> Void
        private let onSelectionChange: (Int, Int) -> Void
        private let onScrollChange: (Double) -> Void
        private let onFocusChange: (Bool) -> Void
        private let onCommand: (String) -> Void

        var editorItemId: String? { currentItemId }
        var editorText: String { textView?.text ?? "" }
        var isEditorEditable: Bool { currentIsEditable && (textView?.isEditable ?? false) }

        init(
            itemId: String?,
            initialText: String,
            theme: WorkspaceTheme,
            syncExternalSelection: Bool = true,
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
            self.syncExternalSelection = syncExternalSelection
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

        func updateReplaceBridge(_ bridge: TypicaEditorReplaceBridge?) {
            if replaceBridge !== bridge {
                replaceBridge?.unregister(self)
                replaceBridge = bridge
            }
            if currentIsEditable {
                replaceBridge?.register(self)
            } else {
                replaceBridge?.unregister(self)
            }
        }

        func detachReplaceBridge() {
            replaceBridge?.unregister(self)
            replaceBridge = nil
        }

        func applyUndoableReplacements(
            ranges: [NSRange],
            with replacement: String,
            actionName: String,
            resultingSelection: NSRange?
        ) -> Bool {
            guard currentIsEditable,
                  let textView,
                  textView.isEditable,
                  textView.markedTextRange == nil else {
                return false
            }
            let ns = (textView.text ?? "") as NSString
            guard let sortedRanges = validatedDescendingRanges(ranges, utf16Length: ns.length) else {
                return false
            }
            let undoManager = textView.undoManager
            let shouldToggleGroupsByEvent = (undoManager?.groupsByEvent == true && undoManager?.groupingLevel == 0)
            if shouldToggleGroupsByEvent {
                undoManager?.groupsByEvent = false
            }
            isApplyingUndoableReplacements = true
            undoManager?.beginUndoGrouping()
            var appliedAny = false
            for range in sortedRanges {
                if let start = textView.position(from: textView.beginningOfDocument, offset: range.location),
                   let end = textView.position(from: start, offset: range.length),
                   let textRange = textView.textRange(from: start, to: end) {
                    textView.replace(textRange, withText: replacement)
                    appliedAny = true
                }
            }
            if appliedAny {
                undoManager?.setActionName(actionName)
            }
            undoManager?.endUndoGrouping()
            if shouldToggleGroupsByEvent {
                undoManager?.groupsByEvent = true
            }
            isApplyingUndoableReplacements = false
            if appliedAny {
                if let resultingSelection {
                    let updatedNS = (textView.text ?? "") as NSString
                    let loc = max(0, min(resultingSelection.location, updatedNS.length))
                    let len = max(0, min(resultingSelection.length, updatedNS.length - loc))
                    let clamped = NSRange(location: loc, length: len)
                    pendingSelectionFromView = nil
                    isSyncingFromSwiftUI = true
                    textView.selectedRange = clamped
                    if clamped.length > 0 {
                        textView.scrollRangeToVisible(clamped)
                    }
                    isSyncingFromSwiftUI = false
                }
                restyleDocument()
            }
            return appliedAny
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
                if isEditable {
                    replaceBridge?.register(self)
                } else {
                    replaceBridge?.unregister(self)
                }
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
                let targetSelection: NSRange
                if syncExternalSelection {
                    targetSelection = desiredSelection
                    textView.selectedRange = targetSelection
                } else if itemChanged {
                    targetSelection = NSRange(location: 0, length: 0)
                    textView.selectedRange = targetSelection
                } else {
                    let prevLoc = max(0, min(previousSelection.location, ns.length))
                    let prevLen = max(0, min(previousSelection.length, ns.length - prevLoc))
                    targetSelection = NSRange(location: prevLoc, length: prevLen)
                    if textChanged {
                        textView.selectedRange = targetSelection
                    }
                }
                selectionRestyleState.lastActiveLineRange = ns.lineRange(for: NSRange(location: targetSelection.location, length: 0))
                restyleDocument()
                if scrollOffset > 0 {
                    if let layoutManager = textView.textLayoutManager {
                        layoutManager.ensureLayout(for: layoutManager.documentRange)
                    }
                    textView.layoutIfNeeded()
                }
                let selectionChangedForMatch = syncExternalSelection && targetSelection.length > 0 && (itemChanged || targetSelection != previousSelection)
                if selectionChangedForMatch && textChanged && !itemChanged {
                    textView.setContentOffset(CGPoint(x: 0, y: max(0, CGFloat(scrollOffset))), animated: false)
                    textView.scrollRangeToVisible(targetSelection)
                } else if scrollOffset <= 0 && syncExternalSelection && targetSelection.length > 0 {
                    textView.scrollRangeToVisible(targetSelection)
                } else {
                    textView.setContentOffset(CGPoint(x: 0, y: max(0, CGFloat(scrollOffset))), animated: false)
                }
                isSyncingFromSwiftUI = false
            } else {
                var needsRestyle = themeChanged || styleModeChanged
                if syncExternalSelection,
                   !isSyncingFromView,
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
                  !isApplyingUndoableReplacements,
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
            guard !isSyncingFromSwiftUI, !isApplyingUndoableReplacements else {
                return
            }
            restyleDocument()
            let currentText = textView.text ?? ""
            pendingViewTextSyncCount += 1
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.onTextChange(currentText)
                self.pendingViewTextSyncCount = max(0, self.pendingViewTextSyncCount - 1)
            }
        }

        func textViewDidChangeSelection(_ textView: UITextView) {
            guard !isSyncingFromSwiftUI, !isApplyingUndoableReplacements else {
                return
            }
            let sel = textView.selectedRange
            let ns = (textView.text ?? "") as NSString
            if selectionRestyleState.shouldRestyleOnSelectionChange(in: ns, selection: sel) {
                restyleDocument()
            }
            guard syncExternalSelection else {
                return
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
    private let selectionStartBinding: Binding<Int>?
    private let selectionLengthBinding: Binding<Int>?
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
        selectionStart: Binding<Int>? = nil,
        selectionLength: Binding<Int>? = nil,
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
        self.selectionStartBinding = selectionStart
        self.selectionLengthBinding = selectionLength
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
                selectionStart: selectionStartBinding,
                selectionLength: selectionLengthBinding,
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
                selectionStart: selectionStartBinding,
                selectionLength: selectionLengthBinding,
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

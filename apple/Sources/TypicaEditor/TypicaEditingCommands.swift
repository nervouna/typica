import Foundation
import TypicaCore
import TypicaFFI

#if canImport(AppKit)
import AppKit
#elseif canImport(UIKit)
import UIKit
#endif

@MainActor
public protocol TypicaTextEditingTarget: AnyObject {
    var bufferText: String { get }
    var selectedUTF16Range: NSRange { get set }
    func replaceUTF16Range(_ range: NSRange, with replacement: String)
    func performUndo() -> Bool
    func performRedo() -> Bool
    func copyToSystemClipboard(_ string: String)
    func pasteFromSystemClipboard() -> String?
    func scrollPage(direction: Int)
    func recenterCursor()
    func selectAllText()
}

@MainActor
public final class TestableTextBuffer: TypicaTextEditingTarget {
    private struct UndoSnapshot {
        let text: String
        let selection: NSRange
    }

    public var text: String
    public var bufferText: String { text }
    public var selectedUTF16Range: NSRange
    public private(set) var clipboard: String?
    public private(set) var scrollEvents: [Int] = []
    public private(set) var recenterCount: Int = 0
    private var undoStack: [UndoSnapshot] = []
    private var redoStack: [UndoSnapshot] = []

    public init(text: String, selectedUTF16Range: NSRange = NSRange(location: 0, length: 0)) {
        self.text = text
        self.selectedUTF16Range = selectedUTF16Range
    }

    public func replaceUTF16Range(_ range: NSRange, with replacement: String) {
        let ns = text as NSString
        let safeLoc = max(0, min(range.location, ns.length))
        let safeLen = max(0, min(range.length, ns.length - safeLoc))
        let safeRange = NSRange(location: safeLoc, length: safeLen)

        undoStack.append(UndoSnapshot(text: text, selection: selectedUTF16Range))
        redoStack.removeAll()

        let updated = ns.replacingCharacters(in: safeRange, with: replacement)
        text = updated
        let replLen = (replacement as NSString).length
        let newLen = (updated as NSString).length
        selectedUTF16Range = NSRange(location: min(safeLoc + replLen, newLen), length: 0)
    }

    public func performUndo() -> Bool {
        guard let prev = undoStack.popLast() else {
            return false
        }
        redoStack.append(UndoSnapshot(text: text, selection: selectedUTF16Range))
        text = prev.text
        selectedUTF16Range = prev.selection
        return true
    }

    public func performRedo() -> Bool {
        guard let next = redoStack.popLast() else {
            return false
        }
        undoStack.append(UndoSnapshot(text: text, selection: selectedUTF16Range))
        text = next.text
        selectedUTF16Range = next.selection
        return true
    }

    public func copyToSystemClipboard(_ string: String) {
        clipboard = string
    }

    public func pasteFromSystemClipboard() -> String? {
        clipboard
    }

    public func scrollPage(direction: Int) {
        scrollEvents.append(direction)
    }

    public func recenterCursor() {
        recenterCount += 1
    }

    public func selectAllText() {
        selectedUTF16Range = NSRange(location: 0, length: (text as NSString).length)
    }
}

private struct RegisterValue {
    let text: String
    let linewise: Bool
}

private struct RepeatableEdit {
    var invocation: FfiCommandInvocation
    var deletedBeforeInsert: Int
    var deletedAfterInsert: Int
    var insertedText: String?
}

private struct InsertRecordingSession {
    let entryInvocation: FfiCommandInvocation
    let isMutatingEntry: Bool
    let startBuffer: String
    let startLocation: Int
}

@MainActor
public final class TypicaCommandExecutor {
    private static let directLineOperators: [String: (op: FfiVimOperator, target: FfiCommandTarget)] = [
        "vim.delete_line": (.delete, .line),
        "vim.delete_to_line_end": (.delete, .motion(motion: .lineEnd)),
        "vim.change_line": (.change, .line),
        "vim.change_to_line_end": (.change, .motion(motion: .lineEnd)),
        "vim.yank_line": (.yank, .line),
        "vim.indent_line": (.indent, .line),
        "vim.outdent_line": (.outdent, .line),
    ]

    private static let directMotionOperators: [String: FfiVimOperator] = [
        "vim.delete_motion": .delete,
        "vim.change_motion": .change,
        "vim.yank_motion": .yank,
        "vim.indent_motion": .indent,
        "vim.outdent_motion": .outdent,
    ]

    private var registerEntries: [String: RegisterValue] = [:]
    private var killRing: [String] = []
    private var markRing: [Int] = []
    private var isMarkActive: Bool = false
    private var visualAnchor: Int?
    private var visualHead: Int?
    private var lastFindChar: (char: String, forward: Bool, till: Bool)?
    private var lastRepeatableEdit: RepeatableEdit?
    private var pendingInsertSession: InsertRecordingSession?
    private var isReplayingRepeat: Bool = false
    private var lastYankRange: NSRange?

    public var registers: [String: String] {
        registerEntries.mapValues(\.text)
    }

    public private(set) var lastInvocation: FfiCommandInvocation?
    private let onWorkspaceCommand: (String) -> Void
    private let onInvocation: ((FfiCommandInvocation, [String: Any]?) -> Void)?

    public init(
        onWorkspaceCommand: @escaping (String) -> Void = { _ in },
        onInvocation: ((FfiCommandInvocation, [String: Any]?) -> Void)? = nil
    ) {
        self.onWorkspaceCommand = onWorkspaceCommand
        self.onInvocation = onInvocation
    }

    @discardableResult
    public func handleKey(
        _ input: HardwareKeyInput,
        hasMarkedText: Bool,
        coordinator: TypicaKeymapCoordinator,
        target: any TypicaTextEditingTarget
    ) throws -> KeymapInterceptResult {
        let prevMode = coordinator.vimMode
        let result = try coordinator.processKey(input, hasMarkedText: hasMarkedText)
        guard !hasMarkedText else {
            return result
        }
        for invocation in result.invocations {
            execute(
                invocation,
                on: target,
                keymapMode: coordinator.keymapMode,
                previousVimMode: prevMode,
                vimMode: result.vimMode
            )
        }
        return result
    }

    public func executeAll(
        _ invocations: [FfiCommandInvocation],
        on target: any TypicaTextEditingTarget,
        keymapMode: KeymapMode = .vim,
        previousVimMode: EditorVimMode = .normal,
        vimMode: EditorVimMode = .normal
    ) {
        for inv in invocations {
            execute(
                inv,
                on: target,
                keymapMode: keymapMode,
                previousVimMode: previousVimMode,
                vimMode: vimMode
            )
        }
    }

    public func execute(
        _ invocation: FfiCommandInvocation,
        on target: any TypicaTextEditingTarget,
        keymapMode: KeymapMode = .vim,
        previousVimMode: EditorVimMode = .normal,
        vimMode: EditorVimMode = .normal
    ) {
        lastInvocation = invocation
        let parsedArgs = parseArgsJson(invocation.argsJson)
        onInvocation?(invocation, parsedArgs)

        let count = max(1, Int(invocation.count))
        let commandId = invocation.commandId

        if isWorkspaceOrExternalCommand(commandId) {
            if commandId == "vim.search_next" || commandId == "vim.search_prev" {
                for _ in 0..<count {
                    onWorkspaceCommand(commandId)
                }
            } else {
                onWorkspaceCommand(commandId)
            }
            return
        }

        if let charArg = invocation.charArg,
           commandId == "vim.find_char_forward"
            || commandId == "vim.find_char_backward"
            || commandId == "vim.till_char_forward"
            || commandId == "vim.till_char_backward" {
            lastFindChar = (
                char: charArg,
                forward: commandId == "vim.find_char_forward" || commandId == "vim.till_char_forward",
                till: commandId == "vim.till_char_forward" || commandId == "vim.till_char_backward"
            )
        } else if case .motion(let m) = invocation.target {
            switch m {
            case .findCharForward(let ch):
                lastFindChar = (ch, true, false)
            case .findCharBackward(let ch):
                lastFindChar = (ch, false, false)
            case .tillCharForward(let ch):
                lastFindChar = (ch, true, true)
            case .tillCharBackward(let ch):
                lastFindChar = (ch, false, true)
            default:
                break
            }
        }

        if keymapMode != .vim {
            pendingInsertSession = nil
        }

        if let (op, resolvedInvocation) = resolveOperatorInvocation(invocation, previousVimMode: previousVimMode) {
            let applied = executeOperator(op, invocation: resolvedInvocation, count: count, on: target, previousVimMode: previousVimMode)
            if applied && op != .yank && !isReplayingRepeat {
                lastRepeatableEdit = RepeatableEdit(
                    invocation: resolvedInvocation,
                    deletedBeforeInsert: 0,
                    deletedAfterInsert: 0,
                    insertedText: op == .change ? "" : nil
                )
                if op == .change {
                    beginInsertRecording(entryInvocation: resolvedInvocation, isMutatingEntry: true, keymapMode: keymapMode, target: target)
                }
            }
            clearVisualSelection()
            return
        }

        switch commandId {
        case "vim.enter_normal", "editor.cancel":
            if previousVimMode == .insert {
                finishInsertRecording(on: target)
                retreatCursorAfterLeavingInsert(on: target)
            } else {
                target.selectedUTF16Range = NSRange(location: target.selectedUTF16Range.location, length: 0)
            }
            clearVisualSelection()

        case "vim.enter_insert":
            clearVisualSelection()
            target.selectedUTF16Range = NSRange(location: target.selectedUTF16Range.location, length: 0)
            beginInsertRecording(entryInvocation: invocation, isMutatingEntry: false, keymapMode: keymapMode, target: target)

        case "vim.enter_insert_after":
            clearVisualSelection()
            let ns = target.bufferText as NSString
            let loc = min(target.selectedUTF16Range.location, ns.length)
            let line = lineContentRange(in: ns, at: loc)
            let nextLoc = loc < NSMaxRange(line) ? NSMaxRange(ns.rangeOfComposedCharacterSequence(at: loc)) : loc
            target.selectedUTF16Range = NSRange(location: nextLoc, length: 0)
            beginInsertRecording(entryInvocation: invocation, isMutatingEntry: false, keymapMode: keymapMode, target: target)

        case "vim.enter_insert_line_start":
            clearVisualSelection()
            let loc = firstNonBlankLocation(in: target.bufferText as NSString, at: target.selectedUTF16Range.location)
            target.selectedUTF16Range = NSRange(location: loc, length: 0)
            beginInsertRecording(entryInvocation: invocation, isMutatingEntry: false, keymapMode: keymapMode, target: target)

        case "vim.enter_insert_line_end":
            clearVisualSelection()
            let ns = target.bufferText as NSString
            let line = lineContentRange(in: ns, at: target.selectedUTF16Range.location)
            target.selectedUTF16Range = NSRange(location: NSMaxRange(line), length: 0)
            beginInsertRecording(entryInvocation: invocation, isMutatingEntry: false, keymapMode: keymapMode, target: target)

        case "vim.open_line_below":
            if !isReplayingRepeat {
                lastRepeatableEdit = RepeatableEdit(invocation: invocation, deletedBeforeInsert: 0, deletedAfterInsert: 0, insertedText: "")
            }
            clearVisualSelection()
            let ns = target.bufferText as NSString
            let line = lineContentRange(in: ns, at: target.selectedUTF16Range.location)
            let endLoc = NSMaxRange(line)
            target.replaceUTF16Range(NSRange(location: endLoc, length: 0), with: "\n")
            target.selectedUTF16Range = NSRange(location: endLoc + 1, length: 0)
            beginInsertRecording(entryInvocation: invocation, isMutatingEntry: true, keymapMode: keymapMode, target: target)

        case "vim.open_line_above":
            if !isReplayingRepeat {
                lastRepeatableEdit = RepeatableEdit(invocation: invocation, deletedBeforeInsert: 0, deletedAfterInsert: 0, insertedText: "")
            }
            clearVisualSelection()
            let ns = target.bufferText as NSString
            let line = lineContentRange(in: ns, at: target.selectedUTF16Range.location)
            target.replaceUTF16Range(NSRange(location: line.location, length: 0), with: "\n")
            target.selectedUTF16Range = NSRange(location: line.location, length: 0)
            beginInsertRecording(entryInvocation: invocation, isMutatingEntry: true, keymapMode: keymapMode, target: target)

        case "vim.enter_visual":
            let ns = target.bufferText as NSString
            if case .textObject(let obj) = invocation.target,
               let range = resolveTextObjectRange(obj, in: ns, at: target.selectedUTF16Range.location, count: count) {
                visualAnchor = range.location
                let end = NSMaxRange(range)
                visualHead = end > range.location
                    ? retreatComposedChars(in: ns, from: end, steps: 1, limit: range.location)
                    : range.location
                target.selectedUTF16Range = range
            } else if (previousVimMode == .visual || previousVimMode == .visualLine),
                      let anchor = visualAnchor,
                      let head = visualHead {
                target.selectedUTF16Range = inclusiveVisualRange(anchor: anchor, head: head, in: ns)
            } else {
                let loc = min(target.selectedUTF16Range.location, ns.length)
                visualAnchor = loc
                visualHead = loc
                let len = loc < ns.length ? ns.rangeOfComposedCharacterSequence(at: loc).length : 0
                target.selectedUTF16Range = NSRange(location: loc, length: len)
            }

        case "vim.enter_visual_line":
            let ns = target.bufferText as NSString
            let loc = min(target.selectedUTF16Range.location, ns.length)
            if (previousVimMode == .visual || previousVimMode == .visualLine),
               let anchor = visualAnchor,
               let head = visualHead {
                target.selectedUTF16Range = linewiseVisualRange(anchor: anchor, head: head, in: ns)
            } else {
                let line = ns.lineRange(for: NSRange(location: loc, length: 0))
                visualAnchor = loc
                visualHead = loc
                target.selectedUTF16Range = line
            }

        case "vim.enter_command":
            break

        case "vim.ex_command":
            handleExCommand(invocation.textArg ?? "", parsedArgs: parsedArgs, on: target)

        case "vim.delete_char":
            recordNonInsertRepeatable(invocation)
            let ns = target.bufferText as NSString
            let loc = min(target.selectedUTF16Range.location, ns.length)
            let line = lineContentRange(in: ns, at: loc)
            let end = advanceComposedChars(in: ns, from: loc, steps: count, limit: NSMaxRange(line))
            if end > loc {
                let delRange = NSRange(location: loc, length: end - loc)
                let deleted = ns.substring(with: delRange)
                storeRegister(invocation.register, value: RegisterValue(text: deleted, linewise: false), isYank: false, target: target)
                target.replaceUTF16Range(delRange, with: "")
                target.selectedUTF16Range = NSRange(location: loc, length: 0)
            }

        case "vim.delete_char_backward":
            recordNonInsertRepeatable(invocation)
            let ns = target.bufferText as NSString
            let loc = min(target.selectedUTF16Range.location, ns.length)
            let line = lineContentRange(in: ns, at: loc)
            let start = retreatComposedChars(in: ns, from: loc, steps: count, limit: line.location)
            if loc > start {
                let delRange = NSRange(location: start, length: loc - start)
                let deleted = ns.substring(with: delRange)
                storeRegister(invocation.register, value: RegisterValue(text: deleted, linewise: false), isYank: false, target: target)
                target.replaceUTF16Range(delRange, with: "")
                target.selectedUTF16Range = NSRange(location: start, length: 0)
            }

        case "vim.replace_char":
            guard let ch = invocation.charArg, !ch.isEmpty else {
                return
            }
            recordNonInsertRepeatable(invocation)
            let ns = target.bufferText as NSString
            let loc = min(target.selectedUTF16Range.location, ns.length)
            let line = lineContentRange(in: ns, at: loc)
            let end = advanceComposedChars(in: ns, from: loc, steps: count, limit: NSMaxRange(line))
            if end > loc {
                let repl = String(repeating: ch, count: count)
                target.replaceUTF16Range(NSRange(location: loc, length: end - loc), with: repl)
                target.selectedUTF16Range = NSRange(location: loc, length: 0)
            }

        case "vim.put_after":
            recordNonInsertRepeatable(invocation)
            putFromRegister(invocation, after: true, on: target)

        case "vim.put_before":
            recordNonInsertRepeatable(invocation)
            putFromRegister(invocation, after: false, on: target)

        case "vim.join_lines":
            recordNonInsertRepeatable(invocation)
            joinLines(count: count, on: target)

        case "vim.repeat_last":
            if let last = lastRepeatableEdit {
                replayRepeatableEdit(
                    last,
                    repeatCount: count,
                    hasExplicitCount: invocation.count > 1,
                    on: target,
                    keymapMode: keymapMode,
                    previousVimMode: previousVimMode,
                    vimMode: vimMode
                )
            }

        case "vim.undo", "editor.undo", "emacs.undo":
            for _ in 0..<count {
                _ = target.performUndo()
            }

        case "vim.redo", "editor.redo":
            for _ in 0..<count {
                _ = target.performRedo()
            }

        case "editor.select_all":
            target.selectAllText()

        case "editor.copy":
            let sel = target.selectedUTF16Range
            if sel.length > 0 {
                let ns = target.bufferText as NSString
                target.copyToSystemClipboard(ns.substring(with: sel))
            }

        case "editor.cut":
            let sel = target.selectedUTF16Range
            if sel.length > 0 {
                let ns = target.bufferText as NSString
                target.copyToSystemClipboard(ns.substring(with: sel))
                target.replaceUTF16Range(sel, with: "")
            }

        case "editor.paste":
            if let pasted = target.pasteFromSystemClipboard() {
                target.replaceUTF16Range(target.selectedUTF16Range, with: pasted)
            }

        case "editor.insert_newline":
            target.replaceUTF16Range(target.selectedUTF16Range, with: "\n")

        case "editor.delete_backward":
            let sel = target.selectedUTF16Range
            if sel.length > 0 {
                target.replaceUTF16Range(sel, with: "")
            } else if sel.location > 0 {
                let ns = target.bufferText as NSString
                let prev = ns.rangeOfComposedCharacterSequence(at: sel.location - 1)
                target.replaceUTF16Range(prev, with: "")
            }

        case "editor.delete_forward", "emacs.delete_forward_char":
            let sel = target.selectedUTF16Range
            if sel.length > 0 {
                target.replaceUTF16Range(sel, with: "")
            } else {
                let ns = target.bufferText as NSString
                if sel.location < ns.length {
                    let end = advanceComposedChars(in: ns, from: sel.location, steps: count, limit: ns.length)
                    target.replaceUTF16Range(NSRange(location: sel.location, length: end - sel.location), with: "")
                }
            }

        case "editor.indent":
            indentLines(in: target.selectedUTF16Range, indent: true, count: count, on: target)

        case "editor.outdent":
            indentLines(in: target.selectedUTF16Range, indent: false, count: count, on: target)

        case "editor.toggle_bold":
            wrapSelection(prefix: "**", suffix: "**", on: target)

        case "editor.toggle_italic":
            wrapSelection(prefix: "*", suffix: "*", on: target)

        case "editor.toggle_code":
            wrapSelection(prefix: "`", suffix: "`", on: target)

        case "editor.insert_link":
            if let linkText = parsedArgs?["text"] as? String,
               let linkUrl = parsedArgs?["url"] as? String {
                target.replaceUTF16Range(target.selectedUTF16Range, with: "[\(linkText)](\(linkUrl))")
            } else if let rawText = parsedArgs?["text"] as? String {
                target.replaceUTF16Range(target.selectedUTF16Range, with: rawText)
            } else {
                wrapSelection(prefix: "[", suffix: "](url)", on: target)
            }

        case "emacs.set_mark":
            markRing.append(target.selectedUTF16Range.location)
            if markRing.count > 16 {
                markRing.removeFirst()
            }
            isMarkActive = true

        case "emacs.pop_mark":
            if let popped = markRing.popLast() {
                target.selectedUTF16Range = NSRange(location: min(popped, (target.bufferText as NSString).length), length: 0)
            }
            if markRing.isEmpty {
                isMarkActive = false
            }

        case "emacs.exchange_point_and_mark":
            if let mark = markRing.last {
                let point = target.selectedUTF16Range.location
                markRing[markRing.count - 1] = point
                target.selectedUTF16Range = NSRange(location: min(mark, (target.bufferText as NSString).length), length: 0)
                isMarkActive = true
            }

        case "emacs.keyboard_quit":
            isMarkActive = false
            target.selectedUTF16Range = NSRange(location: target.selectedUTF16Range.location, length: 0)

        case "emacs.kill_line":
            let ns = target.bufferText as NSString
            let loc = min(target.selectedUTF16Range.location, ns.length)
            let line = lineContentRange(in: ns, at: loc)
            let endLoc = NSMaxRange(line)
            let killRange: NSRange
            if loc < endLoc {
                killRange = NSRange(location: loc, length: endLoc - loc)
            } else if endLoc < ns.length {
                killRange = NSRange(location: loc, length: 1)
            } else {
                killRange = NSRange(location: loc, length: 0)
            }
            if killRange.length > 0 {
                let killed = ns.substring(with: killRange)
                killRing.append(killed)
                target.copyToSystemClipboard(killed)
                target.replaceUTF16Range(killRange, with: "")
                target.selectedUTF16Range = NSRange(location: loc, length: 0)
            }

        case "emacs.kill_region":
            if let region = emacsActiveRegion(on: target), region.length > 0 {
                let killed = (target.bufferText as NSString).substring(with: region)
                killRing.append(killed)
                target.copyToSystemClipboard(killed)
                target.replaceUTF16Range(region, with: "")
                isMarkActive = false
            }

        case "emacs.copy_region":
            if let region = emacsActiveRegion(on: target), region.length > 0 {
                let copied = (target.bufferText as NSString).substring(with: region)
                killRing.append(copied)
                target.copyToSystemClipboard(copied)
                isMarkActive = false
            }

        case "emacs.yank":
            if let text = killRing.last ?? target.pasteFromSystemClipboard() {
                let start = target.selectedUTF16Range.location
                target.replaceUTF16Range(target.selectedUTF16Range, with: text)
                lastYankRange = NSRange(location: start, length: (text as NSString).length)
            }

        case "emacs.yank_pop":
            if killRing.count > 1, let lastYank = lastYankRange {
                let rotated = killRing.removeLast()
                killRing.insert(rotated, at: 0)
                if let next = killRing.last {
                    target.replaceUTF16Range(lastYank, with: next)
                    lastYankRange = NSRange(location: lastYank.location, length: (next as NSString).length)
                }
            }

        case "editor.page_up", "emacs.scroll_down":
            target.scrollPage(direction: -count)

        case "editor.page_down", "emacs.scroll_up":
            target.scrollPage(direction: count)

        case "emacs.recenter":
            target.recenterCursor()

        default:
            if let motion = resolveMotion(from: invocation, parsedArgs: parsedArgs) {
                let ns = target.bufferText as NSString
                let baseLoc = (vimMode == .visual || vimMode == .visualLine)
                    ? (visualHead ?? target.selectedUTF16Range.location)
                    : target.selectedUTF16Range.location
                let currentLoc = min(baseLoc, ns.length)
                let newLoc = moveLocation(
                    from: currentLoc,
                    motion: motion,
                    count: count,
                    in: ns,
                    clampToLineEnd: keymapMode == .vim && vimMode == .normal
                )
                if vimMode == .visual, let anchor = visualAnchor {
                    visualHead = newLoc
                    target.selectedUTF16Range = inclusiveVisualRange(anchor: anchor, head: newLoc, in: ns)
                } else if vimMode == .visualLine, let anchor = visualAnchor {
                    visualHead = newLoc
                    target.selectedUTF16Range = linewiseVisualRange(anchor: anchor, head: newLoc, in: ns)
                } else {
                    target.selectedUTF16Range = NSRange(location: newLoc, length: 0)
                }
                return
            }

            if let textArg = parsedArgs?["text"] as? String {
                target.replaceUTF16Range(target.selectedUTF16Range, with: textArg)
            } else if let lineNum = parsedArgs?["line"] as? Int {
                let loc = moveLocation(from: 0, motion: .lineNumber(line: UInt32(max(1, lineNum))), count: 1, in: target.bufferText as NSString, clampToLineEnd: false)
                target.selectedUTF16Range = NSRange(location: loc, length: 0)
            }
        }
    }

    private func clearVisualSelection() {
        visualAnchor = nil
        visualHead = nil
    }

    private func isWorkspaceOrExternalCommand(_ commandId: String) -> Bool {
        if commandId.hasPrefix("nav.")
            || commandId.hasPrefix("item.")
            || commandId.hasPrefix("sync.")
            || commandId.hasPrefix("app.") {
            return true
        }
        switch commandId {
        case "editor.toggle_preview",
             "editor.toggle_split",
             "editor.find",
             "editor.find_next",
             "editor.find_prev",
             "editor.replace",
             "emacs.isearch_forward",
             "emacs.isearch_backward",
             "emacs.execute_extended_command",
             "emacs.save_buffer",
             "emacs.find_file",
             "emacs.switch_buffer",
             "emacs.kill_buffer",
             "emacs.split_window_below",
             "emacs.split_window_right",
             "emacs.delete_other_windows",
             "emacs.other_window",
             "emacs.toggle_preview",
             "vim.search_forward",
             "vim.search_backward",
             "vim.search_next",
             "vim.search_prev":
            return true
        default:
            return false
        }
    }

    private func parseArgsJson(_ json: String?) -> [String: Any]? {
        guard let json, let data = json.data(using: .utf8) else {
            return nil
        }
        return (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
    }

    private func recordNonInsertRepeatable(_ invocation: FfiCommandInvocation) {
        if !isReplayingRepeat {
            lastRepeatableEdit = RepeatableEdit(
                invocation: invocation,
                deletedBeforeInsert: 0,
                deletedAfterInsert: 0,
                insertedText: nil
            )
        }
    }

    private func beginInsertRecording(
        entryInvocation: FfiCommandInvocation,
        isMutatingEntry: Bool,
        keymapMode: KeymapMode,
        target: any TypicaTextEditingTarget
    ) {
        guard keymapMode == .vim && !isReplayingRepeat else {
            return
        }
        let len = (target.bufferText as NSString).length
        let loc = max(0, min(target.selectedUTF16Range.location, len))
        pendingInsertSession = InsertRecordingSession(
            entryInvocation: entryInvocation,
            isMutatingEntry: isMutatingEntry,
            startBuffer: target.bufferText,
            startLocation: loc
        )
    }

    private func finishInsertRecording(on target: any TypicaTextEditingTarget) {
        guard let session = pendingInsertSession else {
            return
        }
        pendingInsertSession = nil
        if target.bufferText == session.startBuffer && !session.isMutatingEntry {
            return
        }
        let delta = extractInsertSessionDelta(
            startBuffer: session.startBuffer,
            startLocation: session.startLocation,
            endBuffer: target.bufferText,
            endLocation: target.selectedUTF16Range.location
        )
        if session.isMutatingEntry || delta.deletedBefore > 0 || delta.deletedAfter > 0 || !delta.insertedText.isEmpty {
            lastRepeatableEdit = RepeatableEdit(
                invocation: session.entryInvocation,
                deletedBeforeInsert: delta.deletedBefore,
                deletedAfterInsert: delta.deletedAfter,
                insertedText: delta.insertedText
            )
        }
    }

    private func extractInsertSessionDelta(
        startBuffer: String,
        startLocation: Int,
        endBuffer: String,
        endLocation: Int
    ) -> (deletedBefore: Int, deletedAfter: Int, insertedText: String) {
        if startBuffer == endBuffer {
            return (0, 0, "")
        }
        let startNS = startBuffer as NSString
        let endNS = endBuffer as NSString
        let safeStartLoc = max(0, min(startLocation, startNS.length))
        let safeEndLoc = max(0, min(endLocation, endNS.length))

        let startSuffixLen = startNS.length - safeStartLoc
        let endSuffixLen = endNS.length - safeEndLoc
        if startSuffixLen == endSuffixLen,
           endNS.substring(from: safeEndLoc) == startNS.substring(from: safeStartLoc) {
            let maxPrefix = min(safeStartLoc, safeEndLoc)
            let commonPrefix = alignedCommonPrefixLength(startNS, endNS, limit: maxPrefix)
            let deletedBefore = composedCharacterCount(
                in: startNS,
                range: NSRange(location: commonPrefix, length: max(0, safeStartLoc - commonPrefix))
            )
            let inserted = endNS.substring(with: NSRange(location: commonPrefix, length: safeEndLoc - commonPrefix))
            return (deletedBefore, 0, inserted)
        }

        let maxPrefix = min(safeStartLoc, safeEndLoc)
        let commonPrefix = alignedCommonPrefixLength(startNS, endNS, limit: maxPrefix)
        let remainingLimit = min(startNS.length - commonPrefix, endNS.length - commonPrefix)
        var commonSuffix = 0
        while commonSuffix < remainingLimit
                && startNS.character(at: startNS.length - 1 - commonSuffix)
                    == endNS.character(at: endNS.length - 1 - commonSuffix) {
            commonSuffix += 1
        }
        while commonSuffix > 0 {
            let startPos = startNS.length - commonSuffix
            let endPos = endNS.length - commonSuffix
            let startSeq = startNS.rangeOfComposedCharacterSequence(at: startPos)
            let endSeq = endNS.rangeOfComposedCharacterSequence(at: endPos)
            if startSeq.location < startPos || endSeq.location < endPos {
                commonSuffix -= 1
            } else {
                break
            }
        }
        let startChangedEnd = startNS.length - commonSuffix
        let deletedBefore = composedCharacterCount(
            in: startNS,
            range: NSRange(location: commonPrefix, length: max(0, safeStartLoc - commonPrefix))
        )
        let deletedAfter = composedCharacterCount(
            in: startNS,
            range: NSRange(location: safeStartLoc, length: max(0, startChangedEnd - safeStartLoc))
        )
        let inserted = endNS.substring(
            with: NSRange(location: commonPrefix, length: max(0, endNS.length - commonPrefix - commonSuffix))
        )
        return (deletedBefore, deletedAfter, inserted)
    }

    private func composedCharacterCount(in ns: NSString, range: NSRange) -> Int {
        let safeStart = max(0, min(range.location, ns.length))
        let safeEnd = max(safeStart, min(NSMaxRange(range), ns.length))
        var count = 0
        var pos = safeStart
        while pos < safeEnd {
            let seq = ns.rangeOfComposedCharacterSequence(at: pos)
            let next = max(pos + 1, min(safeEnd, NSMaxRange(seq)))
            count += 1
            pos = next
        }
        return count
    }

    private func alignedCommonPrefixLength(_ a: NSString, _ b: NSString, limit: Int) -> Int {
        var prefix = 0
        while prefix < limit && a.character(at: prefix) == b.character(at: prefix) {
            prefix += 1
        }
        while prefix > 0 {
            let aSeq = a.rangeOfComposedCharacterSequence(at: prefix - 1)
            let bSeq = b.rangeOfComposedCharacterSequence(at: prefix - 1)
            if NSMaxRange(aSeq) > prefix || NSMaxRange(bSeq) > prefix {
                prefix = min(aSeq.location, bSeq.location)
            } else {
                break
            }
        }
        return prefix
    }

    private func replayRepeatableEdit(
        _ edit: RepeatableEdit,
        repeatCount: Int,
        hasExplicitCount: Bool,
        on target: any TypicaTextEditingTarget,
        keymapMode: KeymapMode,
        previousVimMode: EditorVimMode,
        vimMode: EditorVimMode
    ) {
        isReplayingRepeat = true
        defer { isReplayingRepeat = false }

        var replayed = edit.invocation
        if hasExplicitCount {
            replayed.count = UInt32(repeatCount)
        }

        guard let inserted = edit.insertedText else {
            execute(replayed, on: target, keymapMode: keymapMode, previousVimMode: previousVimMode, vimMode: vimMode)
            return
        }

        if let op = replayed.`operator` {
            let opCount = max(1, Int(replayed.count))
            let applied = executeOperator(op, invocation: replayed, count: opCount, on: target, previousVimMode: previousVimMode)
            clearVisualSelection()
            guard applied else {
                return
            }
            applyRecordedInsert(
                deletedBefore: edit.deletedBeforeInsert,
                deletedAfter: edit.deletedAfterInsert,
                insertedText: inserted,
                on: target
            )
            retreatCursorAfterLeavingInsert(on: target)
            return
        }

        let cmdId = replayed.commandId
        if cmdId == "vim.open_line_below" || cmdId == "vim.open_line_above" {
            let times = hasExplicitCount ? repeatCount : 1
            for _ in 0..<times {
                execute(replayed, on: target, keymapMode: keymapMode, previousVimMode: previousVimMode, vimMode: .insert)
                applyRecordedInsert(
                    deletedBefore: edit.deletedBeforeInsert,
                    deletedAfter: edit.deletedAfterInsert,
                    insertedText: inserted,
                    on: target
                )
                retreatCursorAfterLeavingInsert(on: target)
            }
            return
        }

        execute(replayed, on: target, keymapMode: keymapMode, previousVimMode: previousVimMode, vimMode: .insert)
        let times = hasExplicitCount ? repeatCount : max(1, Int(replayed.count))
        if edit.deletedBeforeInsert > 0 || edit.deletedAfterInsert > 0 || !inserted.isEmpty {
            for _ in 0..<times {
                applyRecordedInsert(
                    deletedBefore: edit.deletedBeforeInsert,
                    deletedAfter: edit.deletedAfterInsert,
                    insertedText: inserted,
                    on: target
                )
            }
        }
        retreatCursorAfterLeavingInsert(on: target)
    }

    private func applyRecordedInsert(
        deletedBefore: Int,
        deletedAfter: Int,
        insertedText: String,
        on target: any TypicaTextEditingTarget
    ) {
        let ns = target.bufferText as NSString
        let curLoc = max(0, min(target.selectedUTF16Range.location, ns.length))
        let rawStart = deletedBefore > 0
            ? retreatComposedChars(in: ns, from: curLoc, steps: deletedBefore, limit: 0)
            : curLoc
        let rawEnd = deletedAfter > 0
            ? advanceComposedChars(in: ns, from: curLoc, steps: deletedAfter, limit: ns.length)
            : curLoc
        if rawEnd > rawStart {
            let safeRange = ns.rangeOfComposedCharacterSequences(
                for: NSRange(location: rawStart, length: rawEnd - rawStart)
            )
            target.replaceUTF16Range(safeRange, with: insertedText)
        } else if !insertedText.isEmpty {
            target.replaceUTF16Range(NSRange(location: curLoc, length: 0), with: insertedText)
        }
    }

    private func retreatCursorAfterLeavingInsert(on target: any TypicaTextEditingTarget) {
        let ns = target.bufferText as NSString
        let loc = max(0, min(target.selectedUTF16Range.location, ns.length))
        guard loc > 0 else {
            target.selectedUTF16Range = NSRange(location: 0, length: 0)
            return
        }
        let line = ns.lineRange(for: NSRange(location: loc, length: 0))
        if loc > line.location {
            let prev = ns.rangeOfComposedCharacterSequences(for: NSRange(location: loc - 1, length: 1))
            target.selectedUTF16Range = NSRange(location: prev.location, length: 0)
        } else {
            target.selectedUTF16Range = NSRange(location: loc, length: 0)
        }
    }

    @discardableResult
    private func executeOperator(
        _ op: FfiVimOperator,
        invocation: FfiCommandInvocation,
        count: Int,
        on target: any TypicaTextEditingTarget,
        previousVimMode: EditorVimMode
    ) -> Bool {
        let ns = target.bufferText as NSString
        let currentLoc = min(target.selectedUTF16Range.location, ns.length)

        let affected: (range: NSRange, linewise: Bool)?
        if (previousVimMode == .visual || previousVimMode == .visualLine),
           target.selectedUTF16Range.length > 0,
           invocation.target == nil || invocation.target == .line {
            affected = (target.selectedUTF16Range, previousVimMode == .visualLine)
        } else if let cmdTarget = invocation.target {
            switch cmdTarget {
            case .line:
                affected = (linewiseRange(in: ns, startingAt: currentLoc, lineCount: count), true)
            case .textObject(let obj):
                if let range = resolveTextObjectRange(obj, in: ns, at: currentLoc, count: count) {
                    let isLinewise = obj.kind == .paragraph
                    affected = (range, isLinewise)
                } else {
                    affected = nil
                }
            case .motion(let motion):
                affected = resolveOperatorMotionRange(motion, op: op, count: count, from: currentLoc, in: ns)
            }
        } else {
            affected = nil
        }

        guard let affected, affected.range.length > 0 || op == .indent || op == .outdent else {
            return false
        }

        let range = affected.range
        switch op {
        case .yank:
            let yanked = ns.substring(with: range)
            storeRegister(invocation.register, value: RegisterValue(text: yanked, linewise: affected.linewise), isYank: true, target: target)
            target.selectedUTF16Range = NSRange(location: range.location, length: 0)

        case .delete, .change:
            let deleted = ns.substring(with: range)
            storeRegister(invocation.register, value: RegisterValue(text: deleted, linewise: affected.linewise), isYank: false, target: target)
            if op == .change && affected.linewise {
                let replacement = deleted.hasSuffix("\n") ? "\n" : ""
                target.replaceUTF16Range(range, with: replacement)
                target.selectedUTF16Range = NSRange(location: range.location, length: 0)
            } else {
                target.replaceUTF16Range(range, with: "")
                target.selectedUTF16Range = NSRange(location: min(range.location, (target.bufferText as NSString).length), length: 0)
            }

        case .indent:
            indentLines(in: range, indent: true, count: 1, on: target)

        case .outdent:
            indentLines(in: range, indent: false, count: 1, on: target)
        }
        return true
    }

    private func storeRegister(
        _ registerName: String?,
        value: RegisterValue,
        isYank: Bool,
        target: any TypicaTextEditingTarget
    ) {
        registerEntries["\""] = value
        if isYank {
            registerEntries["0"] = value
        }
        if let registerName, !registerName.isEmpty {
            registerEntries[registerName] = value
            if registerName == "+" || registerName == "*" {
                target.copyToSystemClipboard(value.text)
            }
        }
    }

    private func putFromRegister(
        _ invocation: FfiCommandInvocation,
        after: Bool,
        on target: any TypicaTextEditingTarget
    ) {
        let regKey = invocation.register ?? "\""
        let entry: RegisterValue?
        if let textArg = invocation.textArg {
            entry = RegisterValue(text: textArg, linewise: textArg.hasSuffix("\n"))
        } else if regKey == "+" || regKey == "*" {
            entry = target.pasteFromSystemClipboard().map { RegisterValue(text: $0, linewise: $0.hasSuffix("\n")) }
        } else {
            entry = registerEntries[regKey] ?? registerEntries["\""]
        }

        guard let entry, !entry.text.isEmpty else {
            return
        }
        let count = max(1, Int(invocation.count))
        let payload = String(repeating: entry.text, count: count)
        let ns = target.bufferText as NSString
        let loc = min(target.selectedUTF16Range.location, ns.length)

        if entry.linewise {
            let line = ns.lineRange(for: NSRange(location: loc, length: 0))
            let insertAt = after ? NSMaxRange(line) : line.location
            let normalized = (after && insertAt == ns.length && insertAt > 0 && ns.character(at: insertAt - 1) != 0x000A)
                ? "\n" + payload
                : (payload.hasSuffix("\n") ? payload : payload + "\n")
            target.replaceUTF16Range(NSRange(location: insertAt, length: 0), with: normalized)
            target.selectedUTF16Range = NSRange(location: insertAt, length: 0)
        } else {
            let line = lineContentRange(in: ns, at: loc)
            let insertAt: Int
            if after && loc < NSMaxRange(line) {
                insertAt = NSMaxRange(ns.rangeOfComposedCharacterSequence(at: loc))
            } else {
                insertAt = loc
            }
            target.replaceUTF16Range(NSRange(location: insertAt, length: 0), with: payload)
        }
    }

    private func joinLines(count: Int, on target: any TypicaTextEditingTarget) {
        let joins = max(1, count == 1 ? 1 : count - 1)
        for _ in 0..<joins {
            let ns = target.bufferText as NSString
            let loc = min(target.selectedUTF16Range.location, ns.length)
            let line = ns.lineRange(for: NSRange(location: loc, length: 0))
            let lineEnd = NSMaxRange(line)
            guard lineEnd <= ns.length else {
                break
            }
            let contentEnd = lineContentRange(in: ns, at: loc)
            let endOfLine = NSMaxRange(contentEnd)
            guard endOfLine < lineEnd else {
                break
            }
            let nextStart = lineEnd
            var nextNonBlank = nextStart
            while nextNonBlank < ns.length {
                let ch = ns.character(at: nextNonBlank)
                if ch == 0x0020 || ch == 0x0009 {
                    nextNonBlank += 1
                } else {
                    break
                }
            }
            let replaceRange = NSRange(location: endOfLine, length: nextNonBlank - endOfLine)
            target.replaceUTF16Range(replaceRange, with: " ")
            target.selectedUTF16Range = NSRange(location: endOfLine, length: 0)
        }
    }

    private func indentLines(in range: NSRange, indent: Bool, count: Int, on target: any TypicaTextEditingTarget) {
        let ns = target.bufferText as NSString
        let safeLoc = max(0, min(range.location, ns.length))
        let safeEnd = max(safeLoc, min(NSMaxRange(range), ns.length))
        let span = ns.lineRange(for: NSRange(location: safeLoc, length: safeEnd - safeLoc))
        let block = ns.substring(with: span)
        let prefix = String(repeating: "  ", count: max(1, count))
        let lines = block.components(separatedBy: "\n")
        let transformed = lines.map { line -> String in
            if line.isEmpty {
                return line
            }
            if indent {
                return prefix + line
            }
            if line.hasPrefix("\t") {
                return String(line.dropFirst())
            }
            if line.hasPrefix("  ") {
                return String(line.dropFirst(2))
            }
            return line.trimmingCharacters(in: .whitespaces).isEmpty ? "" : String(line.drop(while: { $0 == " " }))
        }.joined(separator: "\n")
        target.replaceUTF16Range(span, with: transformed)
    }

    private func wrapSelection(prefix: String, suffix: String, on target: any TypicaTextEditingTarget) {
        let ns = target.bufferText as NSString
        let sel = target.selectedUTF16Range
        let safeLoc = max(0, min(sel.location, ns.length))
        let safeLen = max(0, min(sel.length, ns.length - safeLoc))
        let safeRange = NSRange(location: safeLoc, length: safeLen)
        let inner = ns.substring(with: safeRange)
        if inner.hasPrefix(prefix) && inner.hasSuffix(suffix) && inner.count >= prefix.count + suffix.count {
            let unwrapped = String(inner.dropFirst(prefix.count).dropLast(suffix.count))
            target.replaceUTF16Range(safeRange, with: unwrapped)
            target.selectedUTF16Range = NSRange(location: safeLoc, length: (unwrapped as NSString).length)
        } else {
            let wrapped = prefix + inner + suffix
            target.replaceUTF16Range(safeRange, with: wrapped)
            let prefixLen = (prefix as NSString).length
            let innerLen = (inner as NSString).length
            if safeLen == 0 {
                target.selectedUTF16Range = NSRange(location: safeLoc + prefixLen, length: 0)
            } else {
                target.selectedUTF16Range = NSRange(location: safeLoc + prefixLen, length: innerLen)
            }
        }
    }

    private func emacsActiveRegion(on target: any TypicaTextEditingTarget) -> NSRange? {
        let sel = target.selectedUTF16Range
        if sel.length > 0 {
            return sel
        }
        if isMarkActive, let mark = markRing.last {
            let nsLen = (target.bufferText as NSString).length
            let a = max(0, min(mark, nsLen))
            let b = max(0, min(sel.location, nsLen))
            let start = min(a, b)
            return NSRange(location: start, length: max(a, b) - start)
        }
        return nil
    }

    private func handleExCommand(_ raw: String, parsedArgs: [String: Any]?, on target: any TypicaTextEditingTarget) {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        switch trimmed {
        case "w", "write":
            onWorkspaceCommand("item.save")
        case "q", "quit":
            onWorkspaceCommand("nav.close_tab")
        case "wq", "x":
            onWorkspaceCommand("item.save")
            onWorkspaceCommand("nav.close_tab")
        default:
            if let lineNum = UInt32(trimmed), lineNum > 0 {
                let loc = moveLocation(
                    from: 0,
                    motion: .lineNumber(line: lineNum),
                    count: 1,
                    in: target.bufferText as NSString,
                    clampToLineEnd: true
                )
                target.selectedUTF16Range = NSRange(location: loc, length: 0)
            } else if let cmd = parsedArgs?["command"] as? String {
                onWorkspaceCommand(cmd)
            }
        }
    }

    private func resolveOperatorInvocation(
        _ invocation: FfiCommandInvocation,
        previousVimMode: EditorVimMode
    ) -> (op: FfiVimOperator, invocation: FfiCommandInvocation)? {
        if let op = invocation.`operator` {
            return (op, invocation)
        }
        if let entry = Self.directLineOperators[invocation.commandId] {
            var resolved = invocation
            resolved.`operator` = entry.op
            if resolved.target == nil {
                resolved.target = entry.target
            }
            return (entry.op, resolved)
        }
        if let op = Self.directMotionOperators[invocation.commandId] {
            var resolved = invocation
            resolved.`operator` = op
            if resolved.target == nil && previousVimMode == .visualLine {
                resolved.target = .line
            }
            return (op, resolved)
        }
        return nil
    }

    private func resolveMotion(
        from invocation: FfiCommandInvocation,
        parsedArgs: [String: Any]? = nil
    ) -> FfiVimMotion? {
        if case .motion(let m) = invocation.target {
            return m
        }
        switch invocation.commandId {
        case "vim.move_left", "editor.move_left", "emacs.move_backward_char":
            return .left
        case "vim.move_right", "editor.move_right", "emacs.move_forward_char":
            return .right
        case "vim.move_up", "editor.move_up", "emacs.move_prev_line":
            return .up
        case "vim.move_down", "editor.move_down", "emacs.move_next_line":
            return .down
        case "vim.move_word_forward", "editor.move_word_forward", "emacs.move_forward_word":
            return .wordForward
        case "vim.move_word_backward", "editor.move_word_backward", "emacs.move_backward_word":
            return .wordBackward
        case "vim.move_word_end":
            return .wordEnd
        case "vim.move_big_word_forward":
            return .bigWordForward
        case "vim.move_big_word_backward":
            return .bigWordBackward
        case "vim.move_big_word_end":
            return .bigWordEnd
        case "vim.move_line_start", "editor.move_line_start", "emacs.move_line_start":
            return .lineStart
        case "vim.move_first_non_blank":
            return .firstNonBlank
        case "vim.move_line_end", "editor.move_line_end", "emacs.move_line_end":
            return .lineEnd
        case "vim.move_doc_start", "editor.move_doc_start", "emacs.move_doc_start":
            return .docStart
        case "vim.move_doc_end", "editor.move_doc_end", "emacs.move_doc_end":
            return .docEnd
        case "vim.move_line_number":
            if let lineNum = parsedArgs?["line"] as? Int {
                return .lineNumber(line: UInt32(max(1, lineNum)))
            }
            if invocation.count > 1 {
                return .lineNumber(line: invocation.count)
            }
            return .docEnd
        case "vim.move_paragraph_forward":
            return .paragraphForward
        case "vim.move_paragraph_backward":
            return .paragraphBackward
        case "vim.move_matching_bracket":
            return .matchingBracket
        case "vim.repeat_find":
            return .repeatFind
        case "vim.repeat_find_reverse":
            return .repeatFindReverse
        case "vim.find_char_forward":
            return invocation.charArg.map { .findCharForward(ch: $0) }
        case "vim.find_char_backward":
            return invocation.charArg.map { .findCharBackward(ch: $0) }
        case "vim.till_char_forward":
            return invocation.charArg.map { .tillCharForward(ch: $0) }
        case "vim.till_char_backward":
            return invocation.charArg.map { .tillCharBackward(ch: $0) }
        default:
            return nil
        }
    }

    private func resolveOperatorMotionRange(
        _ motion: FfiVimMotion,
        op: FfiVimOperator,
        count: Int,
        from loc: Int,
        in ns: NSString
    ) -> (range: NSRange, linewise: Bool)? {
        switch motion {
        case .up, .down, .docStart, .docEnd, .lineNumber, .paragraphForward, .paragraphBackward:
            let dest = moveLocation(from: loc, motion: motion, count: count, in: ns, clampToLineEnd: false)
            let startLine = ns.lineRange(for: NSRange(location: min(loc, dest), length: 0))
            let endLine = ns.lineRange(for: NSRange(location: max(loc, dest), length: 0))
            return (NSRange(location: startLine.location, length: NSMaxRange(endLine) - startLine.location), true)

        case .wordForward where op == .change:
            var end = moveLocation(from: loc, motion: .wordForward, count: count, in: ns, clampToLineEnd: false)
            while end > loc {
                let ch = ns.character(at: end - 1)
                if ch == 0x0020 || ch == 0x0009 || ch == 0x000A {
                    end -= 1
                } else {
                    break
                }
            }
            return (NSRange(location: loc, length: max(0, end - loc)), false)

        case .wordForward, .bigWordForward:
            let mid = count > 1
                ? moveLocation(from: loc, motion: motion, count: count - 1, in: ns, clampToLineEnd: false)
                : loc
            let midLineEnd = NSMaxRange(lineContentRange(in: ns, at: mid))
            var dest = moveLocation(from: mid, motion: motion, count: 1, in: ns, clampToLineEnd: false)
            if mid < midLineEnd && dest > midLineEnd {
                dest = midLineEnd
            }
            return (NSRange(location: loc, length: max(0, dest - loc)), false)

        case .wordEnd, .bigWordEnd:
            let dest = moveLocation(from: loc, motion: motion, count: count, in: ns, clampToLineEnd: false)
            let end = dest < ns.length ? NSMaxRange(ns.rangeOfComposedCharacterSequence(at: dest)) : dest
            let start = min(loc, end)
            return (NSRange(location: start, length: max(0, max(loc, end) - start)), false)

        case .findCharForward, .tillCharForward:
            guard let dest = resolveSearchLocation(from: loc, motion: motion, count: count, in: ns) else {
                return nil
            }
            let end = dest < ns.length ? NSMaxRange(ns.rangeOfComposedCharacterSequence(at: dest)) : dest
            let start = min(loc, end)
            return (NSRange(location: start, length: max(0, max(loc, end) - start)), false)

        case .findCharBackward, .tillCharBackward:
            guard let dest = resolveSearchLocation(from: loc, motion: motion, count: count, in: ns) else {
                return nil
            }
            let start = min(loc, dest)
            let end = max(loc, dest)
            return (NSRange(location: start, length: end - start), false)

        case .matchingBracket:
            guard let dest = resolveSearchLocation(from: loc, motion: motion, count: count, in: ns) else {
                return nil
            }
            let lower = min(loc, dest)
            let upper = max(loc, dest)
            let end = upper < ns.length ? NSMaxRange(ns.rangeOfComposedCharacterSequence(at: upper)) : upper
            return (NSRange(location: lower, length: max(0, end - lower)), false)

        case .repeatFind:
            if let last = lastFindChar {
                let mapped: FfiVimMotion = last.forward
                    ? (last.till ? .tillCharForward(ch: last.char) : .findCharForward(ch: last.char))
                    : (last.till ? .tillCharBackward(ch: last.char) : .findCharBackward(ch: last.char))
                return resolveOperatorMotionRange(mapped, op: op, count: count, from: loc, in: ns)
            }
            return nil

        case .repeatFindReverse:
            if let last = lastFindChar {
                let mapped: FfiVimMotion = !last.forward
                    ? (last.till ? .tillCharForward(ch: last.char) : .findCharForward(ch: last.char))
                    : (last.till ? .tillCharBackward(ch: last.char) : .findCharBackward(ch: last.char))
                return resolveOperatorMotionRange(mapped, op: op, count: count, from: loc, in: ns)
            }
            return nil

        case .lineEnd:
            let lineEnd = NSMaxRange(lineContentRange(in: ns, at: loc))
            return (NSRange(location: loc, length: max(0, lineEnd - loc)), false)

        default:
            let dest = moveLocation(from: loc, motion: motion, count: count, in: ns, clampToLineEnd: false)
            let start = min(loc, dest)
            let end = max(loc, dest)
            return (NSRange(location: start, length: end - start), false)
        }
    }

    private func moveLocation(
        from loc: Int,
        motion: FfiVimMotion,
        count: Int,
        in ns: NSString,
        clampToLineEnd: Bool
    ) -> Int {
        let len = ns.length
        let clamped = max(0, min(loc, len))

        switch motion {
        case .left:
            return retreatComposedChars(in: ns, from: clamped, steps: count, limit: clampToLineEnd ? lineContentRange(in: ns, at: clamped).location : 0)

        case .right:
            let limit = clampToLineEnd ? NSMaxRange(lineContentRange(in: ns, at: clamped)) : len
            return advanceComposedChars(in: ns, from: clamped, steps: count, limit: limit)

        case .down:
            return moveVertical(from: clamped, deltaLines: count, in: ns)

        case .up:
            return moveVertical(from: clamped, deltaLines: -count, in: ns)

        case .lineStart:
            return lineContentRange(in: ns, at: clamped).location

        case .firstNonBlank:
            return firstNonBlankLocation(in: ns, at: clamped)

        case .lineEnd:
            let end = NSMaxRange(lineContentRange(in: ns, at: clamped))
            if clampToLineEnd {
                let lineStart = lineContentRange(in: ns, at: clamped).location
                return end > lineStart ? retreatComposedChars(in: ns, from: end, steps: 1, limit: lineStart) : lineStart
            }
            return end

        case .docStart:
            return 0

        case .docEnd:
            let line = ns.lineRange(for: NSRange(location: len, length: 0))
            return firstNonBlankLocation(in: ns, at: line.location)

        case .lineNumber(let lineNum):
            return locationOfLine(number: Int(lineNum), in: ns)

        case .wordForward:
            return moveWordForward(from: clamped, count: count, bigWord: false, in: ns)

        case .bigWordForward:
            return moveWordForward(from: clamped, count: count, bigWord: true, in: ns)

        case .wordBackward:
            return moveWordBackward(from: clamped, count: count, bigWord: false, in: ns)

        case .bigWordBackward:
            return moveWordBackward(from: clamped, count: count, bigWord: true, in: ns)

        case .wordEnd:
            return moveWordEnd(from: clamped, count: count, bigWord: false, in: ns)

        case .bigWordEnd:
            return moveWordEnd(from: clamped, count: count, bigWord: true, in: ns)

        case .paragraphForward:
            return moveParagraph(from: clamped, forward: true, count: count, in: ns)

        case .paragraphBackward:
            return moveParagraph(from: clamped, forward: false, count: count, in: ns)

        case .matchingBracket, .findCharForward, .findCharBackward, .tillCharForward, .tillCharBackward, .repeatFind, .repeatFindReverse:
            return resolveSearchLocation(from: clamped, motion: motion, count: count, in: ns) ?? clamped
        }
    }

    private func resolveSearchLocation(
        from loc: Int,
        motion: FfiVimMotion,
        count: Int,
        in ns: NSString
    ) -> Int? {
        let clamped = max(0, min(loc, ns.length))
        switch motion {
        case .matchingBracket:
            return findMatchingBracket(from: clamped, in: ns)
        case .findCharForward(let ch):
            return findCharOnLine(ch, from: clamped, forward: true, till: false, count: count, in: ns)
        case .findCharBackward(let ch):
            return findCharOnLine(ch, from: clamped, forward: false, till: false, count: count, in: ns)
        case .tillCharForward(let ch):
            return findCharOnLine(ch, from: clamped, forward: true, till: true, count: count, in: ns)
        case .tillCharBackward(let ch):
            return findCharOnLine(ch, from: clamped, forward: false, till: true, count: count, in: ns)
        case .repeatFind:
            guard let last = lastFindChar else {
                return nil
            }
            return findCharOnLine(last.char, from: clamped, forward: last.forward, till: last.till, count: count, in: ns)
        case .repeatFindReverse:
            guard let last = lastFindChar else {
                return nil
            }
            return findCharOnLine(last.char, from: clamped, forward: !last.forward, till: last.till, count: count, in: ns)
        default:
            return nil
        }
    }

    private func lineContentRange(in ns: NSString, at loc: Int) -> NSRange {
        let clamped = max(0, min(loc, ns.length))
        let full = ns.lineRange(for: NSRange(location: clamped, length: 0))
        var len = full.length
        while len > 0 {
            let ch = ns.character(at: full.location + len - 1)
            if ch == 0x000A || ch == 0x000D {
                len -= 1
            } else {
                break
            }
        }
        return NSRange(location: full.location, length: len)
    }

    private func firstNonBlankLocation(in ns: NSString, at loc: Int) -> Int {
        let line = lineContentRange(in: ns, at: loc)
        var pos = line.location
        let end = NSMaxRange(line)
        while pos < end {
            let ch = ns.character(at: pos)
            if ch == 0x0020 || ch == 0x0009 {
                pos += 1
            } else {
                break
            }
        }
        return pos
    }

    private func advanceComposedChars(in ns: NSString, from loc: Int, steps: Int, limit: Int) -> Int {
        var pos = max(0, min(loc, limit))
        for _ in 0..<steps {
            guard pos < limit else {
                break
            }
            pos = min(limit, NSMaxRange(ns.rangeOfComposedCharacterSequence(at: pos)))
        }
        return pos
    }

    private func retreatComposedChars(in ns: NSString, from loc: Int, steps: Int, limit: Int) -> Int {
        var pos = max(limit, min(loc, ns.length))
        for _ in 0..<steps {
            guard pos > limit else {
                break
            }
            pos = max(limit, ns.rangeOfComposedCharacterSequence(at: pos - 1).location)
        }
        return pos
    }

    private func moveVertical(from loc: Int, deltaLines: Int, in ns: NSString) -> Int {
        let currentLine = ns.lineRange(for: NSRange(location: loc, length: 0))
        let col = loc - currentLine.location
        var lineStart = currentLine.location

        if deltaLines > 0 {
            for _ in 0..<deltaLines {
                let nextStart = NSMaxRange(ns.lineRange(for: NSRange(location: lineStart, length: 0)))
                if nextStart >= ns.length {
                    break
                }
                lineStart = nextStart
            }
        } else if deltaLines < 0 {
            for _ in 0..<(-deltaLines) {
                if lineStart == 0 {
                    break
                }
                lineStart = ns.lineRange(for: NSRange(location: lineStart - 1, length: 0)).location
            }
        }

        let targetContent = lineContentRange(in: ns, at: lineStart)
        return min(targetContent.location + col, NSMaxRange(targetContent))
    }

    private func locationOfLine(number: Int, in ns: NSString) -> Int {
        var currentLine = 1
        var pos = 0
        while currentLine < number && pos < ns.length {
            let line = ns.lineRange(for: NSRange(location: pos, length: 0))
            let next = NSMaxRange(line)
            if next >= ns.length {
                break
            }
            pos = next
            currentLine += 1
        }
        return firstNonBlankLocation(in: ns, at: pos)
    }

    private func linewiseRange(in ns: NSString, startingAt loc: Int, lineCount: Int) -> NSRange {
        let firstLine = ns.lineRange(for: NSRange(location: loc, length: 0))
        var endLoc = NSMaxRange(firstLine)
        for _ in 1..<lineCount where endLoc < ns.length {
            let nextLine = ns.lineRange(for: NSRange(location: endLoc, length: 0))
            endLoc = NSMaxRange(nextLine)
        }
        return NSRange(location: firstLine.location, length: endLoc - firstLine.location)
    }

    private enum WordClass {
        case whitespace
        case word
        case punctuation
    }

    private func classifyChar(_ unit: unichar, bigWord: Bool) -> WordClass {
        if unit == 0x0020 || unit == 0x0009 || unit == 0x000A || unit == 0x000D {
            return .whitespace
        }
        if bigWord {
            return .word
        }
        if let scalar = UnicodeScalar(unit),
           CharacterSet.alphanumerics.contains(scalar) || unit == 0x005F {
            return .word
        }
        if unit >= 0xD800 && unit <= 0xDFFF {
            return .word
        }
        return .punctuation
    }

    private func moveWordForward(from loc: Int, count: Int, bigWord: Bool, in ns: NSString) -> Int {
        var pos = loc
        let len = ns.length
        for _ in 0..<count {
            guard pos < len else {
                break
            }
            let initial = classifyChar(ns.character(at: pos), bigWord: bigWord)
            if initial != .whitespace {
                while pos < len && classifyChar(ns.character(at: pos), bigWord: bigWord) == initial {
                    pos += 1
                }
            }
            while pos < len && classifyChar(ns.character(at: pos), bigWord: bigWord) == .whitespace {
                pos += 1
            }
        }
        return pos
    }

    private func moveWordBackward(from loc: Int, count: Int, bigWord: Bool, in ns: NSString) -> Int {
        var pos = loc
        for _ in 0..<count {
            guard pos > 0 else {
                break
            }
            pos -= 1
            while pos > 0 && classifyChar(ns.character(at: pos), bigWord: bigWord) == .whitespace {
                pos -= 1
            }
            let cls = classifyChar(ns.character(at: pos), bigWord: bigWord)
            while pos > 0 && classifyChar(ns.character(at: pos - 1), bigWord: bigWord) == cls {
                pos -= 1
            }
        }
        return pos
    }

    private func moveWordEnd(from loc: Int, count: Int, bigWord: Bool, in ns: NSString) -> Int {
        var pos = loc
        let len = ns.length
        for _ in 0..<count {
            guard pos + 1 < len else {
                pos = max(0, len - 1)
                break
            }
            pos += 1
            while pos < len && classifyChar(ns.character(at: pos), bigWord: bigWord) == .whitespace {
                pos += 1
            }
            if pos >= len {
                pos = max(0, len - 1)
                break
            }
            let cls = classifyChar(ns.character(at: pos), bigWord: bigWord)
            while pos + 1 < len && classifyChar(ns.character(at: pos + 1), bigWord: bigWord) == cls {
                pos += 1
            }
        }
        return pos
    }

    private func moveParagraph(from loc: Int, forward: Bool, count: Int, in ns: NSString) -> Int {
        var pos = loc
        for _ in 0..<count {
            if forward {
                while pos < ns.length {
                    let line = ns.lineRange(for: NSRange(location: pos, length: 0))
                    let trimmed = ns.substring(with: line).trimmingCharacters(in: .whitespacesAndNewlines)
                    pos = NSMaxRange(line)
                    if trimmed.isEmpty {
                        break
                    }
                }
            } else {
                while pos > 0 {
                    let line = ns.lineRange(for: NSRange(location: pos - 1, length: 0))
                    let trimmed = ns.substring(with: line).trimmingCharacters(in: .whitespacesAndNewlines)
                    pos = line.location
                    if trimmed.isEmpty {
                        break
                    }
                }
            }
        }
        return pos
    }

    private func findCharOnLine(
        _ ch: String,
        from loc: Int,
        forward: Bool,
        till: Bool,
        count: Int,
        in ns: NSString
    ) -> Int? {
        guard let targetUnit = ch.utf16.first else {
            return nil
        }
        let line = lineContentRange(in: ns, at: loc)
        let lineStart = line.location
        let lineEnd = NSMaxRange(line)
        var remaining = count

        if forward {
            var pos = loc + 1
            while pos < lineEnd {
                if ns.character(at: pos) == targetUnit {
                    remaining -= 1
                    if remaining == 0 {
                        return till ? max(lineStart, pos - 1) : pos
                    }
                }
                pos += 1
            }
        } else {
            var pos = loc - 1
            while pos >= lineStart {
                if ns.character(at: pos) == targetUnit {
                    remaining -= 1
                    if remaining == 0 {
                        return till ? min(lineEnd, pos + 1) : pos
                    }
                }
                pos -= 1
            }
        }
        return nil
    }

    private func findMatchingBracket(from loc: Int, in ns: NSString) -> Int? {
        let pairs: [(unichar, unichar)] = [
            (0x0028, 0x0029),
            (0x005B, 0x005D),
            (0x007B, 0x007D),
            (0x003C, 0x003E),
        ]
        let lineEnd = NSMaxRange(lineContentRange(in: ns, at: loc))
        var scan = loc
        var foundPair: (open: unichar, close: unichar, isForward: Bool)?
        while scan < lineEnd {
            let ch = ns.character(at: scan)
            for (open, close) in pairs {
                if ch == open {
                    foundPair = (open, close, true)
                    break
                }
                if ch == close {
                    foundPair = (open, close, false)
                    break
                }
            }
            if foundPair != nil {
                break
            }
            scan += 1
        }
        guard let pair = foundPair else {
            return nil
        }
        var depth = 0
        if pair.isForward {
            var i = scan
            while i < ns.length {
                let ch = ns.character(at: i)
                if ch == pair.open {
                    depth += 1
                } else if ch == pair.close {
                    depth -= 1
                    if depth == 0 {
                        return i
                    }
                }
                i += 1
            }
        } else {
            var i = scan
            while i >= 0 {
                let ch = ns.character(at: i)
                if ch == pair.close {
                    depth += 1
                } else if ch == pair.open {
                    depth -= 1
                    if depth == 0 {
                        return i
                    }
                }
                i -= 1
            }
        }
        return nil
    }

    private func resolveTextObjectRange(
        _ obj: FfiVimTextObject,
        in ns: NSString,
        at loc: Int,
        count: Int
    ) -> NSRange? {
        let clamped = max(0, min(loc, ns.length))
        let isAround = obj.scope == .around

        switch obj.kind {
        case .word, .bigWord:
            let big = obj.kind == .bigWord
            guard clamped < ns.length else {
                return nil
            }
            let cls = classifyChar(ns.character(at: clamped), bigWord: big)
            var start = clamped
            while start > 0 && classifyChar(ns.character(at: start - 1), bigWord: big) == cls {
                start -= 1
            }
            var end = clamped + 1
            var remaining = max(0, count - 1)
            while end < ns.length {
                if classifyChar(ns.character(at: end), bigWord: big) == cls {
                    end += 1
                } else if remaining > 0 {
                    while end < ns.length && classifyChar(ns.character(at: end), bigWord: big) == .whitespace {
                        end += 1
                    }
                    if end < ns.length {
                        let nextCls = classifyChar(ns.character(at: end), bigWord: big)
                        while end < ns.length && classifyChar(ns.character(at: end), bigWord: big) == nextCls {
                            end += 1
                        }
                    }
                    remaining -= 1
                } else {
                    break
                }
            }
            if isAround {
                var trailing = end
                while trailing < ns.length && (ns.character(at: trailing) == 0x0020 || ns.character(at: trailing) == 0x0009) {
                    trailing += 1
                }
                if trailing > end {
                    end = trailing
                } else {
                    while start > 0 && (ns.character(at: start - 1) == 0x0020 || ns.character(at: start - 1) == 0x0009) {
                        start -= 1
                    }
                }
            }
            return NSRange(location: start, length: end - start)

        case .parens:
            return enclosingDelimiterRange(open: 0x0028, close: 0x0029, around: isAround, in: ns, at: clamped)
        case .brackets:
            return enclosingDelimiterRange(open: 0x005B, close: 0x005D, around: isAround, in: ns, at: clamped)
        case .braces:
            return enclosingDelimiterRange(open: 0x007B, close: 0x007D, around: isAround, in: ns, at: clamped)
        case .angleBrackets:
            return enclosingDelimiterRange(open: 0x003C, close: 0x003E, around: isAround, in: ns, at: clamped)
        case .singleQuote:
            return enclosingQuoteRange(quote: 0x0027, around: isAround, in: ns, at: clamped)
        case .doubleQuote:
            return enclosingQuoteRange(quote: 0x0022, around: isAround, in: ns, at: clamped)
        case .backtick:
            return enclosingQuoteRange(quote: 0x0060, around: isAround, in: ns, at: clamped)
        case .paragraph:
            return paragraphObjectRange(around: isAround, in: ns, at: clamped)
        case .sentence:
            return sentenceObjectRange(around: isAround, in: ns, at: clamped)
        }
    }

    private func enclosingDelimiterRange(
        open: unichar,
        close: unichar,
        around: Bool,
        in ns: NSString,
        at loc: Int
    ) -> NSRange? {
        var depth = 0
        var openPos: Int?
        var i = min(loc, max(0, ns.length - 1))
        while i >= 0 {
            let ch = ns.character(at: i)
            if ch == close && i != loc {
                depth += 1
            } else if ch == open {
                if depth == 0 {
                    openPos = i
                    break
                }
                depth -= 1
            }
            i -= 1
        }
        guard let start = openPos else {
            return nil
        }
        depth = 0
        var j = start + 1
        while j < ns.length {
            let ch = ns.character(at: j)
            if ch == open {
                depth += 1
            } else if ch == close {
                if depth == 0 {
                    let rangeStart = around ? start : start + 1
                    let rangeEnd = around ? j + 1 : j
                    return NSRange(location: rangeStart, length: max(0, rangeEnd - rangeStart))
                }
                depth -= 1
            }
            j += 1
        }
        return nil
    }

    private func enclosingQuoteRange(
        quote: unichar,
        around: Bool,
        in ns: NSString,
        at loc: Int
    ) -> NSRange? {
        let line = lineContentRange(in: ns, at: loc)
        let lineStart = line.location
        let lineEnd = NSMaxRange(line)
        var quotePositions: [Int] = []
        var i = lineStart
        while i < lineEnd {
            if ns.character(at: i) == quote {
                quotePositions.append(i)
            }
            i += 1
        }
        var pairIdx = 0
        while pairIdx + 1 < quotePositions.count {
            let first = quotePositions[pairIdx]
            let second = quotePositions[pairIdx + 1]
            if loc <= second {
                let start = around ? first : first + 1
                let end = around ? second + 1 : second
                return NSRange(location: start, length: max(0, end - start))
            }
            pairIdx += 2
        }
        return nil
    }

    private func paragraphObjectRange(around: Bool, in ns: NSString, at loc: Int) -> NSRange? {
        guard ns.length > 0 else {
            return nil
        }
        var start = ns.lineRange(for: NSRange(location: loc, length: 0)).location
        while start > 0 {
            let prevLine = ns.lineRange(for: NSRange(location: start - 1, length: 0))
            if ns.substring(with: prevLine).trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                break
            }
            start = prevLine.location
        }
        var end = NSMaxRange(ns.lineRange(for: NSRange(location: loc, length: 0)))
        while end < ns.length {
            let nextLine = ns.lineRange(for: NSRange(location: end, length: 0))
            if ns.substring(with: nextLine).trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                break
            }
            end = NSMaxRange(nextLine)
        }
        if around {
            while end < ns.length {
                let nextLine = ns.lineRange(for: NSRange(location: end, length: 0))
                if !ns.substring(with: nextLine).trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    break
                }
                end = NSMaxRange(nextLine)
            }
        }
        return NSRange(location: start, length: max(0, end - start))
    }

    private func sentenceObjectRange(around: Bool, in ns: NSString, at loc: Int) -> NSRange? {
        guard ns.length > 0 else {
            return nil
        }
        func isSentenceEnd(_ ch: unichar) -> Bool {
            ch == 0x002E || ch == 0x0021 || ch == 0x003F
        }
        var start = loc
        while start > 0 && !isSentenceEnd(ns.character(at: start - 1)) {
            start -= 1
        }
        while start < ns.length && (ns.character(at: start) == 0x0020 || ns.character(at: start) == 0x000A) {
            start += 1
        }
        var end = loc
        while end < ns.length && !isSentenceEnd(ns.character(at: end)) {
            end += 1
        }
        if end < ns.length {
            end += 1
        }
        if around {
            while end < ns.length && ns.character(at: end) == 0x0020 {
                end += 1
            }
        }
        return NSRange(location: min(start, end), length: max(0, end - start))
    }

    private func inclusiveVisualRange(anchor: Int, head: Int, in ns: NSString) -> NSRange {
        let len = ns.length
        let a = max(0, min(anchor, len))
        let h = max(0, min(head, len))
        let start = min(a, h)
        let endBase = max(a, h)
        let end = endBase < len ? NSMaxRange(ns.rangeOfComposedCharacterSequence(at: endBase)) : endBase
        return NSRange(location: start, length: max(0, end - start))
    }

    private func linewiseVisualRange(anchor: Int, head: Int, in ns: NSString) -> NSRange {
        let len = ns.length
        let aLine = ns.lineRange(for: NSRange(location: max(0, min(anchor, len)), length: 0))
        let hLine = ns.lineRange(for: NSRange(location: max(0, min(head, len)), length: 0))
        let start = min(aLine.location, hLine.location)
        let end = max(NSMaxRange(aLine), NSMaxRange(hLine))
        return NSRange(location: start, length: max(0, end - start))
    }
}

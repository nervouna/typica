import Foundation
import Observation
import TypicaCore
import TypicaFFI

#if canImport(AppKit)
import AppKit
#elseif canImport(UIKit)
import UIKit
#endif

public enum EditorVimMode: String, Equatable, Hashable, Sendable {
    case normal
    case insert
    case visual
    case visualLine
    case command

    init(ffi: FfiVimMode) {
        switch ffi {
        case .normal: self = .normal
        case .insert: self = .insert
        case .visual: self = .visual
        case .visualLine: self = .visualLine
        case .command: self = .command
        }
    }

    public var displayBadge: String {
        switch self {
        case .normal: return "NORMAL"
        case .insert: return "INSERT"
        case .visual: return "VISUAL"
        case .visualLine: return "V-LINE"
        case .command: return "COMMAND"
        }
    }
}

public struct HardwareKeyInput: Equatable, Sendable {
    public let key: String
    public let modifiers: FfiKeyModifiers

    public init(
        key: String,
        ctrl: Bool = false,
        alt: Bool = false,
        shift: Bool = false,
        meta: Bool = false
    ) {
        self.key = key
        self.modifiers = FfiKeyModifiers(ctrl: ctrl, alt: alt, shift: shift, meta: meta)
    }

    public init(key: String, modifiers: FfiKeyModifiers) {
        self.key = key
        self.modifiers = modifiers
    }

    #if canImport(AppKit)
    public static func from(event: NSEvent) -> HardwareKeyInput? {
        guard event.type == .keyDown else {
            return nil
        }
        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        let ctrl = flags.contains(.control)
        let alt = flags.contains(.option)
        let shift = flags.contains(.shift)
        let meta = flags.contains(.command)
        let mods = FfiKeyModifiers(ctrl: ctrl, alt: alt, shift: shift, meta: meta)

        if let special = mapMacSpecialKeyCode(event.keyCode) {
            return HardwareKeyInput(key: special, modifiers: mods)
        }

        let hasNonShift = ctrl || alt || meta
        let rawChars: String?
        if hasNonShift {
            rawChars = event.charactersIgnoringModifiers ?? event.characters
        } else {
            rawChars = event.characters ?? event.charactersIgnoringModifiers
        }

        if let rawChars, let first = rawChars.unicodeScalars.first {
            if first.value >= 0x20 && first.value != 0x7F {
                let charStr = String(Character(first))
                if charStr == " " {
                    return HardwareKeyInput(key: "space", modifiers: mods)
                }
                return HardwareKeyInput(key: charStr, modifiers: mods)
            }
        }

        if let fallback = mapMacControlSymbolKeyCode(event.keyCode, shift: shift) {
            return HardwareKeyInput(key: fallback, modifiers: mods)
        }

        return nil
    }

    private static func mapMacSpecialKeyCode(_ keyCode: UInt16) -> String? {
        switch keyCode {
        case 53: return "escape"
        case 36, 76: return "enter"
        case 48: return "tab"
        case 51: return "backspace"
        case 117: return "delete"
        case 49: return "space"
        case 123: return "left"
        case 124: return "right"
        case 125: return "down"
        case 126: return "up"
        case 115: return "home"
        case 119: return "end"
        case 116: return "pageup"
        case 121: return "pagedown"
        case 122: return "f1"
        case 120: return "f2"
        case 99: return "f3"
        case 118: return "f4"
        case 96: return "f5"
        case 97: return "f6"
        case 98: return "f7"
        case 100: return "f8"
        case 101: return "f9"
        case 109: return "f10"
        case 103: return "f11"
        case 111: return "f12"
        default: return nil
        }
    }

    private static func mapMacControlSymbolKeyCode(_ keyCode: UInt16, shift: Bool) -> String? {
        switch keyCode {
        case 33: return shift ? "{" : "["
        case 30: return shift ? "}" : "]"
        case 42: return shift ? "|" : "\\"
        case 44: return shift ? "?" : "/"
        case 43: return shift ? "<" : ","
        case 47: return shift ? ">" : "."
        case 41: return shift ? ":" : ";"
        case 39: return shift ? "\"" : "'"
        case 27: return shift ? "_" : "-"
        case 24: return shift ? "+" : "="
        case 50: return shift ? "~" : "`"
        default: return nil
        }
    }
    #elseif canImport(UIKit)
    @MainActor
    public static func from(key: UIKey) -> HardwareKeyInput? {
        let flags = key.modifierFlags
        let ctrl = flags.contains(.control)
        let alt = flags.contains(.alternate)
        let shift = flags.contains(.shift)
        let meta = flags.contains(.command)
        let mods = FfiKeyModifiers(ctrl: ctrl, alt: alt, shift: shift, meta: meta)

        if let special = mapIOSKeyCode(key.keyCode) {
            return HardwareKeyInput(key: special, modifiers: mods)
        }

        let hasNonShift = ctrl || alt || meta
        let raw = hasNonShift ? key.charactersIgnoringModifiers : key.characters
        if let first = raw.unicodeScalars.first, first.value >= 0x20 && first.value != 0x7F {
            let charStr = String(Character(first))
            if charStr == " " {
                return HardwareKeyInput(key: "space", modifiers: mods)
            }
            return HardwareKeyInput(key: charStr, modifiers: mods)
        }
        return nil
    }

    private static func mapIOSKeyCode(_ usage: UIKeyboardHIDUsage) -> String? {
        switch usage {
        case .keyboardEscape: return "escape"
        case .keyboardReturnOrEnter, .keyboardReturn: return "enter"
        case .keyboardTab: return "tab"
        case .keyboardDeleteOrBackspace: return "backspace"
        case .keyboardDeleteForward: return "delete"
        case .keyboardSpacebar: return "space"
        case .keyboardLeftArrow: return "left"
        case .keyboardRightArrow: return "right"
        case .keyboardDownArrow: return "down"
        case .keyboardUpArrow: return "up"
        case .keyboardHome: return "home"
        case .keyboardEnd: return "end"
        case .keyboardPageUp: return "pageup"
        case .keyboardPageDown: return "pagedown"
        case .keyboardF1: return "f1"
        case .keyboardF2: return "f2"
        case .keyboardF3: return "f3"
        case .keyboardF4: return "f4"
        case .keyboardF5: return "f5"
        case .keyboardF6: return "f6"
        case .keyboardF7: return "f7"
        case .keyboardF8: return "f8"
        case .keyboardF9: return "f9"
        case .keyboardF10: return "f10"
        case .keyboardF11: return "f11"
        case .keyboardF12: return "f12"
        default: return nil
        }
    }
    #endif
}

public struct KeymapInterceptResult: Equatable, Sendable {
    public let consumed: Bool
    public let commands: [String]
    public let invocations: [FfiCommandInvocation]
    public let pendingHint: String?
    public let imeSignal: FfiImeSignal?
    public let vimMode: EditorVimMode
    public let commandBuffer: String

    public init(
        consumed: Bool,
        commands: [String],
        invocations: [FfiCommandInvocation],
        pendingHint: String?,
        imeSignal: FfiImeSignal?,
        vimMode: EditorVimMode,
        commandBuffer: String
    ) {
        self.consumed = consumed
        self.commands = commands
        self.invocations = invocations
        self.pendingHint = pendingHint
        self.imeSignal = imeSignal
        self.vimMode = vimMode
        self.commandBuffer = commandBuffer
    }

    init(ffi output: FfiKeymapOutput) {
        self.consumed = output.consumed
        self.commands = output.commands
        self.invocations = output.invocations
        self.pendingHint = output.pendingHint
        self.imeSignal = output.imeSignal
        self.vimMode = EditorVimMode(ffi: output.vimMode)
        self.commandBuffer = output.commandBuffer
    }

    public static func passThrough(vimMode: EditorVimMode, commandBuffer: String) -> KeymapInterceptResult {
        KeymapInterceptResult(
            consumed: false,
            commands: [],
            invocations: [],
            pendingHint: nil,
            imeSignal: nil,
            vimMode: vimMode,
            commandBuffer: commandBuffer
        )
    }
}

@MainActor
@Observable
public final class TypicaKeymapCoordinator: TypicaWorkspaceStoreObserver {
    private let engine: FfiKeymapEngine
    public let inputSourceCoordinator: VimInputSourceCoordinator

    public private(set) var keymapMode: KeymapMode
    public private(set) var overridesJson: String?
    public private(set) var overridesAreLocallyApproved: Bool
    public private(set) var vimMode: EditorVimMode
    public private(set) var pendingHint: String?
    public private(set) var commandBuffer: String

    public init(
        mode: KeymapMode = .default,
        overridesJson: String? = nil,
        inputSourceCoordinator: VimInputSourceCoordinator = VimInputSourceCoordinator()
    ) {
        let ffiEngine = FfiKeymapEngine(mode: mode.ffiValue)
        self.engine = ffiEngine
        self.inputSourceCoordinator = inputSourceCoordinator
        self.keymapMode = mode
        self.overridesJson = nil
        self.overridesAreLocallyApproved = false
        self.vimMode = EditorVimMode(ffi: ffiEngine.vimMode())
        self.pendingHint = nil
        self.commandBuffer = ffiEngine.commandBuffer()
        if let overridesJson {
            try? applyOverridesJson(overridesJson)
        }
    }

    public func bind(to store: TypicaWorkspaceStore) {
        store.addObserver(self)
        try? apply(
            mode: store.keymapMode,
            remoteOverridesJson: store.keymapOverridesJson,
            locallyApproved: store.isActiveKeymapOverridesLocallyApproved
        )
    }

    public func setMode(_ mode: KeymapMode) {
        guard keymapMode != mode else {
            return
        }
        if keymapMode == .vim && mode != .vim {
            inputSourceCoordinator.restoreSavedIfNeeded()
        }
        engine.setMode(mode: mode.ffiValue)
        keymapMode = mode
        vimMode = EditorVimMode(ffi: engine.vimMode())
        pendingHint = nil
        commandBuffer = engine.commandBuffer()
    }

    public func setOverridesJson(_ json: String) throws {
        try engine.setOverridesJson(json: json)
        overridesJson = json
        overridesAreLocallyApproved = true
    }

    public func setRemoteOverridesJson(_ json: String, locallyApproved: Bool) throws {
        try engine.setRemoteOverridesJson(json: json, locallyApproved: locallyApproved)
        overridesJson = json
        overridesAreLocallyApproved = locallyApproved
    }

    public func applyOverridesJson(_ json: String?) throws {
        let trimmed = json?.trimmingCharacters(in: .whitespacesAndNewlines)
        if let trimmed, !trimmed.isEmpty, trimmed != "null" {
            guard overridesJson != trimmed || !overridesAreLocallyApproved else {
                return
            }
            try engine.setOverridesJson(json: trimmed)
            overridesJson = trimmed
            overridesAreLocallyApproved = true
        } else {
            guard overridesJson != nil else {
                return
            }
            try engine.setOverridesJson(json: "{\"version\":1}")
            overridesJson = nil
            overridesAreLocallyApproved = false
        }
    }

    public func applyRemoteOverridesJson(_ json: String?, locallyApproved: Bool) throws {
        let trimmed = json?.trimmingCharacters(in: .whitespacesAndNewlines)
        if let trimmed, !trimmed.isEmpty, trimmed != "null" {
            if overridesJson == trimmed && overridesAreLocallyApproved == locallyApproved {
                return
            }
            try engine.setRemoteOverridesJson(json: trimmed, locallyApproved: locallyApproved)
            overridesJson = trimmed
            overridesAreLocallyApproved = locallyApproved
        } else {
            guard overridesJson != nil else {
                return
            }
            try engine.setRemoteOverridesJson(json: "{\"version\":1}", locallyApproved: locallyApproved)
            overridesJson = nil
            overridesAreLocallyApproved = false
        }
    }

    public func apply(mode: KeymapMode, overridesJson: String?) throws {
        setMode(mode)
        try applyOverridesJson(overridesJson)
    }

    public func apply(
        mode: KeymapMode,
        remoteOverridesJson: String?,
        locallyApproved: Bool
    ) throws {
        setMode(mode)
        try applyRemoteOverridesJson(remoteOverridesJson, locallyApproved: locallyApproved)
    }

    public func workspaceStore(
        _ store: TypicaWorkspaceStore,
        didUpdateKeymapMode mode: KeymapMode,
        overridesJson: String?
    ) {
        try? apply(
            mode: mode,
            remoteOverridesJson: overridesJson,
            locallyApproved: store.isActiveKeymapOverridesLocallyApproved
        )
    }

    public func processKey(
        _ input: HardwareKeyInput,
        hasMarkedText: Bool
    ) throws -> KeymapInterceptResult {
        if hasMarkedText {
            return .passThrough(vimMode: vimMode, commandBuffer: commandBuffer)
        }
        let output = try engine.processKey(key: input.key, modifiers: input.modifiers)
        vimMode = EditorVimMode(ffi: output.vimMode)
        pendingHint = output.pendingHint
        commandBuffer = output.commandBuffer
        if let signal = output.imeSignal {
            inputSourceCoordinator.handleImeSignal(signal)
        }
        return KeymapInterceptResult(ffi: output)
    }
}

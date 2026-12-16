import Foundation
import TypicaFFI

#if canImport(Carbon)
import Carbon.HIToolbox
#endif

public struct InputSourceDescriptor: Equatable, Sendable {
    public let id: String
    public let isASCIICapable: Bool
    public let isKeyboardLayout: Bool

    public var isASCIIInputSource: Bool {
        isASCIICapable && isKeyboardLayout
    }

    public init(id: String, isASCIICapable: Bool, isKeyboardLayout: Bool) {
        self.id = id
        self.isASCIICapable = isASCIICapable
        self.isKeyboardLayout = isKeyboardLayout
    }
}

@MainActor
public protocol InputSourceControlling: AnyObject {
    func currentInputSource() -> InputSourceDescriptor?
    func asciiInputSourceID() -> String?
    @discardableResult
    func selectInputSource(id: String) -> Bool
}

@MainActor
public final class NoOpInputSourceController: InputSourceControlling {
    public init() {}

    public func currentInputSource() -> InputSourceDescriptor? {
        nil
    }

    public func asciiInputSourceID() -> String? {
        nil
    }

    @discardableResult
    public func selectInputSource(id: String) -> Bool {
        false
    }
}

#if canImport(Carbon)
@MainActor
public final class SystemTISInputSourceController: InputSourceControlling {
    public init() {}

    public func currentInputSource() -> InputSourceDescriptor? {
        guard let source = TISCopyCurrentKeyboardInputSource()?.takeRetainedValue() else {
            return nil
        }
        return descriptor(for: source)
    }

    public func asciiInputSourceID() -> String? {
        if let asciiSource = TISCopyCurrentASCIICapableKeyboardInputSource()?.takeRetainedValue(),
           let desc = descriptor(for: asciiSource) {
            return desc.id
        }
        return nil
    }

    @discardableResult
    public func selectInputSource(id: String) -> Bool {
        let filter = [kTISPropertyInputSourceID as String: id] as CFDictionary
        guard let list = TISCreateInputSourceList(filter, false)?.takeRetainedValue() as? [TISInputSource],
              let target = list.first else {
            return false
        }
        return TISSelectInputSource(target) == noErr
    }

    private func descriptor(for source: TISInputSource) -> InputSourceDescriptor? {
        guard let rawId = TISGetInputSourceProperty(source, kTISPropertyInputSourceID) else {
            return nil
        }
        let id = Unmanaged<CFString>.fromOpaque(rawId).takeUnretainedValue() as String

        var isASCIICapable = false
        if let rawAscii = TISGetInputSourceProperty(source, kTISPropertyInputSourceIsASCIICapable) {
            let boolVal = Unmanaged<CFBoolean>.fromOpaque(rawAscii).takeUnretainedValue()
            isASCIICapable = CFBooleanGetValue(boolVal)
        }

        var isKeyboardLayout = false
        if let rawType = TISGetInputSourceProperty(source, kTISPropertyInputSourceType) {
            let typeVal = Unmanaged<CFString>.fromOpaque(rawType).takeUnretainedValue() as String
            isKeyboardLayout = typeVal == (kTISTypeKeyboardLayout as String)
        }

        return InputSourceDescriptor(
            id: id,
            isASCIICapable: isASCIICapable,
            isKeyboardLayout: isKeyboardLayout
        )
    }
}
#endif

@MainActor
public final class VimInputSourceCoordinator {
    private let controller: any InputSourceControlling
    public private(set) var savedNonASCIIInputSourceID: String?

    var usesNoOpController: Bool {
        controller is NoOpInputSourceController
    }

    public init(controller: any InputSourceControlling) {
        self.controller = controller
    }

    public convenience init() {
        #if canImport(Carbon)
        if Self.isRunningUnderXCTest() {
            self.init(controller: NoOpInputSourceController())
        } else {
            self.init(controller: SystemTISInputSourceController())
        }
        #else
        self.init(controller: NoOpInputSourceController())
        #endif
    }

    private static func isRunningUnderXCTest() -> Bool {
        let env = ProcessInfo.processInfo.environment
        if env["XCTestConfigurationFilePath"] != nil
            || env["XCTestBundlePath"] != nil
            || env["XCTestSessionIdentifier"] != nil {
            return true
        }
        return NSClassFromString("XCTestCase") != nil
    }

    public func handleImeSignal(_ signal: FfiImeSignal) {
        switch signal {
        case .switchToAsciiAndSave:
            guard let current = controller.currentInputSource() else {
                savedNonASCIIInputSourceID = nil
                return
            }
            if current.isASCIIInputSource {
                savedNonASCIIInputSourceID = nil
                return
            }
            savedNonASCIIInputSourceID = current.id
            if let asciiID = controller.asciiInputSourceID(), asciiID != current.id {
                _ = controller.selectInputSource(id: asciiID)
            }

        case .restoreSavedInputSource:
            guard let savedID = savedNonASCIIInputSourceID else {
                return
            }
            savedNonASCIIInputSourceID = nil
            _ = controller.selectInputSource(id: savedID)
        }
    }

    public func restoreSavedIfNeeded() {
        handleImeSignal(.restoreSavedInputSource)
    }

    public func reset() {
        savedNonASCIIInputSourceID = nil
    }
}

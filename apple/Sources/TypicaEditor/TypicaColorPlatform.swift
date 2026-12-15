import CoreText
import Foundation
import TypicaCore

#if canImport(AppKit)
import AppKit
public typealias TypicaPlatformColor = NSColor
public typealias TypicaPlatformFont = NSFont
public typealias TypicaPlatformFontDescriptor = NSFontDescriptor
#elseif canImport(UIKit)
import UIKit
public typealias TypicaPlatformColor = UIColor
public typealias TypicaPlatformFont = UIFont
public typealias TypicaPlatformFontDescriptor = UIFontDescriptor
#endif

public enum TypicaColorParser {
    public static func color(hex: String, alpha: CGFloat = 1.0) -> TypicaPlatformColor {
        let cleaned = hex.trimmingCharacters(in: CharacterSet.alphanumerics.inverted)
        var value: UInt64 = 0
        Scanner(string: cleaned).scanHexInt64(&value)

        let r, g, b, parsedAlpha: CGFloat
        switch cleaned.count {
        case 3:
            r = CGFloat((value >> 8) & 0xF) / 15.0
            g = CGFloat((value >> 4) & 0xF) / 15.0
            b = CGFloat(value & 0xF) / 15.0
            parsedAlpha = 1.0
        case 6:
            r = CGFloat((value >> 16) & 0xFF) / 255.0
            g = CGFloat((value >> 8) & 0xFF) / 255.0
            b = CGFloat(value & 0xFF) / 255.0
            parsedAlpha = 1.0
        case 8:
            r = CGFloat((value >> 24) & 0xFF) / 255.0
            g = CGFloat((value >> 16) & 0xFF) / 255.0
            b = CGFloat((value >> 8) & 0xFF) / 255.0
            parsedAlpha = CGFloat(value & 0xFF) / 255.0
        default:
            r = 0.5
            g = 0.5
            b = 0.5
            parsedAlpha = 1.0
        }

        let finalAlpha = max(0, min(1, parsedAlpha * alpha))
        #if canImport(AppKit)
        return NSColor(srgbRed: r, green: g, blue: b, alpha: finalAlpha)
        #elseif canImport(UIKit)
        return UIColor(red: r, green: g, blue: b, alpha: finalAlpha)
        #endif
    }
}

public enum TypicaFontKind: Sendable {
    case prose
    case ui
    case mono
}

public enum TypicaFontStackResolver {
    public static func parseFontStack(_ stack: String) -> [String] {
        stack
            .split(separator: ",")
            .map {
                $0.trimmingCharacters(in: .whitespacesAndNewlines)
                    .trimmingCharacters(in: CharacterSet(charactersIn: "\"'"))
            }
            .filter { !$0.isEmpty }
    }

    public static func resolveFont(
        stack: String,
        size: CGFloat,
        kind: TypicaFontKind,
        cjkFallbackStack: String
    ) -> TypicaPlatformFont {
        let baseFont = resolveSingleFont(stack: stack, size: size, kind: kind)
        let cascadeDescriptors = buildCascadeDescriptors(from: cjkFallbackStack, size: size)
        guard !cascadeDescriptors.isEmpty else {
            return baseFont
        }
        let attrs = [kCTFontCascadeListAttribute: cascadeDescriptors as CFArray] as CFDictionary
        let ctDesc = CTFontDescriptorCreateCopyWithAttributes(baseFont.fontDescriptor as CTFontDescriptor, attrs)
        let ctFont = CTFontCreateWithFontDescriptor(ctDesc, size, nil)
        return ctFont as TypicaPlatformFont
    }

    public static func font(
        _ font: TypicaPlatformFont,
        addingBold: Bool,
        addingItalic: Bool,
        cjkFallbackStack: String
    ) -> TypicaPlatformFont {
        let size = font.pointSize
        let cascadeDescriptors = buildCascadeDescriptors(from: cjkFallbackStack, size: size)
        #if canImport(AppKit)
        var traits = font.fontDescriptor.symbolicTraits
        if addingBold {
            traits.insert(.bold)
        }
        if addingItalic {
            traits.insert(.italic)
        }
        var descriptor = font.fontDescriptor.withSymbolicTraits(traits)
        if !cascadeDescriptors.isEmpty {
            let ctDesc = CTFontDescriptorCreateCopyWithAttributes(
                descriptor as CTFontDescriptor,
                [kCTFontCascadeListAttribute: cascadeDescriptors as CFArray] as CFDictionary
            )
            descriptor = ctDesc as NSFontDescriptor
        }
        if let updated = NSFont(descriptor: descriptor, size: size) {
            return updated
        }
        if addingBold && addingItalic {
            let boldFallback = NSFontManager.shared.convert(font, toHaveTrait: .boldFontMask)
            return NSFontManager.shared.convert(boldFallback, toHaveTrait: .italicFontMask)
        }
        if addingBold {
            return NSFontManager.shared.convert(font, toHaveTrait: .boldFontMask)
        }
        if addingItalic {
            return NSFontManager.shared.convert(font, toHaveTrait: .italicFontMask)
        }
        return font
        #elseif canImport(UIKit)
        var traits = font.fontDescriptor.symbolicTraits
        if addingBold {
            traits.insert(.traitBold)
        }
        if addingItalic {
            traits.insert(.traitItalic)
        }
        var descriptor = font.fontDescriptor.withSymbolicTraits(traits) ?? font.fontDescriptor
        if !cascadeDescriptors.isEmpty {
            let ctDesc = CTFontDescriptorCreateCopyWithAttributes(
                descriptor as CTFontDescriptor,
                [kCTFontCascadeListAttribute: cascadeDescriptors as CFArray] as CFDictionary
            )
            descriptor = ctDesc as UIFontDescriptor
        }
        return UIFont(descriptor: descriptor, size: size)
        #endif
    }

    public static func fontWithSize(
        _ font: TypicaPlatformFont,
        size: CGFloat,
        cjkFallbackStack: String
    ) -> TypicaPlatformFont {
        let cascadeDescriptors = buildCascadeDescriptors(from: cjkFallbackStack, size: size)
        var descriptor = font.fontDescriptor
        if !cascadeDescriptors.isEmpty {
            let ctDesc = CTFontDescriptorCreateCopyWithAttributes(
                descriptor as CTFontDescriptor,
                [kCTFontCascadeListAttribute: cascadeDescriptors as CFArray] as CFDictionary
            )
            descriptor = ctDesc as TypicaPlatformFontDescriptor
        }
        #if canImport(AppKit)
        return NSFont(descriptor: descriptor, size: size) ?? font
        #elseif canImport(UIKit)
        return UIFont(descriptor: descriptor, size: size)
        #endif
    }

    public static func averageAdvanceWidth(for font: TypicaPlatformFont) -> CGFloat {
        let sample = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 " as NSString
        let size = sample.size(withAttributes: [.font: font])
        let avg = size.width / CGFloat(sample.length)
        return max(font.pointSize * 0.45, avg)
    }

    private static func resolveSingleFont(
        stack: String,
        size: CGFloat,
        kind: TypicaFontKind
    ) -> TypicaPlatformFont {
        for family in parseFontStack(stack) {
            let lower = family.lowercased()
            switch lower {
            case "-apple-system", "blinkmacsystemfont", "system-ui", "sans-serif", ".applesystemuifont":
                return systemDefaultFont(size: size, kind: kind == .mono ? .mono : .ui)
            case "monospace", "ui-monospace", "sf mono":
                if let matched = matchFamily("SF Mono", size: size) ?? matchFamily("Menlo", size: size) {
                    return matched
                }
                return systemDefaultFont(size: size, kind: .mono)
            case "new york", "ui-serif", "serif":
                if let serif = serifSystemFont(size: size) {
                    return serif
                }
                if let matched = matchFamily("Georgia", size: size) {
                    return matched
                }
            default:
                if let matched = matchFamily(family, size: size) {
                    return matched
                }
            }
        }
        return systemDefaultFont(size: size, kind: kind)
    }

    private static func matchFamily(_ family: String, size: CGFloat) -> TypicaPlatformFont? {
        let query = CTFontDescriptorCreateWithAttributes(
            [kCTFontFamilyNameAttribute: family as CFString] as CFDictionary
        )
        guard let matched = CTFontDescriptorCreateMatchingFontDescriptor(query, nil) else {
            return nil
        }
        let ctFont = CTFontCreateWithFontDescriptor(matched, size, nil)
        return ctFont as TypicaPlatformFont
    }

    private static func buildCascadeDescriptors(from stack: String, size: CGFloat) -> [CTFontDescriptor] {
        var descriptors: [CTFontDescriptor] = []
        for family in parseFontStack(stack) {
            let lower = family.lowercased()
            if lower == "sans-serif" || lower == "serif" || lower == "monospace" {
                continue
            }
            let query = CTFontDescriptorCreateWithAttributes(
                [kCTFontFamilyNameAttribute: family as CFString] as CFDictionary
            )
            if let matched = CTFontDescriptorCreateMatchingFontDescriptor(query, nil) {
                descriptors.append(matched)
            }
        }
        if descriptors.isEmpty {
            let fallback = systemDefaultFont(size: size, kind: .ui)
            descriptors.append(fallback.fontDescriptor as CTFontDescriptor)
        }
        return descriptors
    }

    private static func serifSystemFont(size: CGFloat) -> TypicaPlatformFont? {
        #if canImport(AppKit)
        let base = NSFont.systemFont(ofSize: size)
        if let desc = base.fontDescriptor.withDesign(.serif) {
            return NSFont(descriptor: desc, size: size)
        }
        return nil
        #elseif canImport(UIKit)
        let base = UIFont.systemFont(ofSize: size)
        if let desc = base.fontDescriptor.withDesign(.serif) {
            return UIFont(descriptor: desc, size: size)
        }
        return nil
        #endif
    }

    private static func systemDefaultFont(size: CGFloat, kind: TypicaFontKind) -> TypicaPlatformFont {
        switch kind {
        case .mono:
            #if canImport(AppKit)
            return NSFont.monospacedSystemFont(ofSize: size, weight: .regular)
            #elseif canImport(UIKit)
            return UIFont.monospacedSystemFont(ofSize: size, weight: .regular)
            #endif
        case .prose:
            return serifSystemFont(size: size) ?? systemDefaultFont(size: size, kind: .ui)
        case .ui:
            #if canImport(AppKit)
            return NSFont.systemFont(ofSize: size)
            #elseif canImport(UIKit)
            return UIFont.systemFont(ofSize: size)
            #endif
        }
    }
}

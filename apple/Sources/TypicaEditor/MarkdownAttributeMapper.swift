import Foundation
import TypicaCore
import TypicaFFI

#if canImport(AppKit)
import AppKit
#elseif canImport(UIKit)
import UIKit
#endif

public enum TypicaAttributedKeys {
    public static let markdownRole = NSAttributedString.Key("io.damao.typica.markdownRole")
    public static let syntaxHidden = NSAttributedString.Key("io.damao.typica.syntaxHidden")
    public static let cjkLatinSpacing = NSAttributedString.Key("io.damao.typica.cjkLatinSpacing")
}

struct MarkdownStyledSpanWindow: Equatable, Sendable {
    static let minSelectionRefreshDistance = 1_024

    let coveredRange: ClosedRange<Int>
    let anchorSelection: ClosedRange<Int>
    let hasDroppedOverlappingSpans: Bool

    func needsRefresh(for selection: NSRange, utf16Length: Int) -> Bool {
        let selStart = max(0, min(selection.location, utf16Length))
        let selEnd = selection.length > 0
            ? max(selStart, min(selection.location + selection.length - 1, utf16Length))
            : selStart
        if !hasDroppedOverlappingSpans && (selStart < coveredRange.lowerBound || selEnd > coveredRange.upperBound) {
            return true
        }
        let movedDistance = max(
            abs(selStart - anchorSelection.lowerBound),
            abs(selEnd - anchorSelection.upperBound)
        )
        let threshold = max(
            Self.minSelectionRefreshDistance,
            (coveredRange.upperBound - coveredRange.lowerBound) / 4
        )
        return movedDistance >= threshold
    }
}

@MainActor
public final class MarkdownAttributeMapper {
    public static let maxLivePreviewUTF16Length = 262_144
    public static let maxStyledSpans = 4_096
    public static let maxLinkBracketDepth = 32
    public static let maxLinkSyntaxScanUTF16 = 16_384
    public static let maxCjkAutoSpacingBoundaries = 4_096
    static let spanWindowRadius = 16_384

    public init() {}

    public func resolveBaseProseFont(
        typography: WorkspaceThemeTypography,
        size: CGFloat? = nil
    ) -> TypicaPlatformFont {
        TypicaFontStackResolver.resolveFont(
            stack: typography.proseFont,
            size: size ?? CGFloat(typography.fontSize),
            kind: .prose,
            cjkFallbackStack: typography.cjkFallbackFont
        )
    }

    public func resolveMonoFont(
        typography: WorkspaceThemeTypography,
        size: CGFloat? = nil
    ) -> TypicaPlatformFont {
        TypicaFontStackResolver.resolveFont(
            stack: typography.monoFont,
            size: size ?? CGFloat(max(11.0, typography.fontSize * 0.92)),
            kind: .mono,
            cjkFallbackStack: typography.cjkFallbackFont
        )
    }

    public func readableMeasureWidth(for typography: WorkspaceThemeTypography) -> CGFloat {
        let baseFont = resolveBaseProseFont(typography: typography)
        let charCount = max(32, Int(typography.maxLineWidthChars))
        let avgCharWidth = TypicaFontStackResolver.averageAdvanceWidth(for: baseFont)
        return ceil(avgCharWidth * CGFloat(charCount))
    }

    public func horizontalContainerInset(
        containerWidth: CGFloat,
        typography: WorkspaceThemeTypography,
        minimumInset: CGFloat = 24
    ) -> CGFloat {
        let measure = readableMeasureWidth(for: typography)
        guard containerWidth > measure + minimumInset * 2 else {
            return minimumInset
        }
        return floor((containerWidth - measure) * 0.5)
    }

    public func attributedString(
        for source: String,
        document: FfiMarkdownDocument? = nil,
        theme: WorkspaceTheme,
        activeSelection: NSRange,
        isLivePreviewEnabled: Bool = true,
        revealActiveLineSyntax: Bool = true,
        useMonospaceFont: Bool? = nil
    ) -> NSAttributedString {
        attributedStringWithWindow(
            for: source,
            document: document,
            theme: theme,
            activeSelection: activeSelection,
            isLivePreviewEnabled: isLivePreviewEnabled,
            revealActiveLineSyntax: revealActiveLineSyntax,
            useMonospaceFont: useMonospaceFont
        ).attributed
    }

    func attributedStringWithWindow(
        for source: String,
        document: FfiMarkdownDocument? = nil,
        theme: WorkspaceTheme,
        activeSelection: NSRange,
        isLivePreviewEnabled: Bool = true,
        revealActiveLineSyntax: Bool = true,
        useMonospaceFont: Bool? = nil
    ) -> (attributed: NSAttributedString, window: MarkdownStyledSpanWindow?) {
        let result = NSMutableAttributedString(string: source)
        let totalLen = (source as NSString).length
        var spanWindow: MarkdownStyledSpanWindow?
        result.beginEditing()
        if isLivePreviewEnabled {
            applyBaseAttributes(to: result, source: source, theme: theme)
            if totalLen > 0, totalLen <= Self.maxLivePreviewUTF16Length {
                let doc = document ?? FfiMarkdownDocument.parse(source: source)
                spanWindow = applyMarkdownSpans(
                    to: result,
                    source: source,
                    document: doc,
                    theme: theme,
                    activeSelection: activeSelection,
                    revealActiveLineSyntax: revealActiveLineSyntax
                )
                applyCjkLatinKerningIfNeeded(to: result, source: source, typography: theme.typography)
            }
        } else if useMonospaceFont ?? true {
            applySourceAttributes(to: result, source: source, theme: theme)
        } else {
            applyBaseAttributes(to: result, source: source, theme: theme)
        }
        result.endEditing()
        return (result, spanWindow)
    }

    public func applyAttributes(
        to textStorage: NSTextStorage,
        document: FfiMarkdownDocument?,
        theme: WorkspaceTheme,
        activeSelection: NSRange,
        preservingMarkedRange markedRange: NSRange? = nil,
        isLivePreviewEnabled: Bool = true,
        revealActiveLineSyntax: Bool = true,
        useMonospaceFont: Bool? = nil
    ) {
        _ = applyAttributesWithWindow(
            to: textStorage,
            document: document,
            theme: theme,
            activeSelection: activeSelection,
            preservingMarkedRange: markedRange,
            isLivePreviewEnabled: isLivePreviewEnabled,
            revealActiveLineSyntax: revealActiveLineSyntax,
            useMonospaceFont: useMonospaceFont
        )
    }

    func applyAttributesWithWindow(
        to textStorage: NSTextStorage,
        document: FfiMarkdownDocument?,
        theme: WorkspaceTheme,
        activeSelection: NSRange,
        preservingMarkedRange markedRange: NSRange? = nil,
        isLivePreviewEnabled: Bool = true,
        revealActiveLineSyntax: Bool = true,
        useMonospaceFont: Bool? = nil
    ) -> MarkdownStyledSpanWindow? {
        let source = textStorage.string
        let length = (source as NSString).length
        guard length > 0 else {
            return nil
        }

        let targetAttr: NSAttributedString
        let spanWindow: MarkdownStyledSpanWindow?
        if !isLivePreviewEnabled {
            let sourceOnly = NSMutableAttributedString(string: source)
            sourceOnly.beginEditing()
            if useMonospaceFont ?? true {
                applySourceAttributes(to: sourceOnly, source: source, theme: theme)
            } else {
                applyBaseAttributes(to: sourceOnly, source: source, theme: theme)
            }
            sourceOnly.endEditing()
            targetAttr = sourceOnly
            spanWindow = nil
        } else if length <= Self.maxLivePreviewUTF16Length {
            let mapped = attributedStringWithWindow(
                for: source,
                document: document,
                theme: theme,
                activeSelection: activeSelection,
                isLivePreviewEnabled: true,
                revealActiveLineSyntax: revealActiveLineSyntax
            )
            targetAttr = mapped.attributed
            spanWindow = mapped.window
        } else {
            let baseOnly = NSMutableAttributedString(string: source)
            baseOnly.beginEditing()
            applyBaseAttributes(to: baseOnly, source: source, theme: theme)
            baseOnly.endEditing()
            targetAttr = baseOnly
            spanWindow = nil
        }

        textStorage.beginEditing()
        defer { textStorage.endEditing() }

        let safeMarked: NSRange?
        if let markedRange,
           markedRange.location != NSNotFound,
           markedRange.length > 0,
           markedRange.location < length {
            let clampedLen = min(markedRange.length, length - markedRange.location)
            safeMarked = NSRange(location: markedRange.location, length: clampedLen)
        } else {
            safeMarked = nil
        }

        targetAttr.enumerateAttributes(in: NSRange(location: 0, length: length), options: []) { attrs, runRange, _ in
            guard let safeMarked else {
                textStorage.setAttributes(attrs, range: runRange)
                return
            }
            if NSIntersectionRange(runRange, safeMarked).length == 0 {
                textStorage.setAttributes(attrs, range: runRange)
                return
            }
            let runEnd = NSMaxRange(runRange)
            let markEnd = NSMaxRange(safeMarked)
            if runRange.location < safeMarked.location {
                let prefix = NSRange(location: runRange.location, length: safeMarked.location - runRange.location)
                textStorage.setAttributes(attrs, range: prefix)
            }
            if markEnd < runEnd {
                let suffix = NSRange(location: markEnd, length: runEnd - markEnd)
                textStorage.setAttributes(attrs, range: suffix)
            }
        }
        return spanWindow
    }

    public static func cjkLatinBoundaryLocations(in text: String) -> [Int] {
        cjkLatinBoundaryLocations(in: text, limit: nil)
    }

    private static func cjkLatinBoundaryLocations(in text: String, limit: Int?) -> [Int] {
        var locations: [Int] = []
        var prevOffset = 0
        var prevClass: BoundaryCharClass?
        var utf16Index = 0

        for scalar in text.unicodeScalars {
            let scalarUtf16Len = scalar.utf16.count
            let currentClass = classifyScalar(scalar)
            if let prevClass, let currentClass {
                let isCrossBoundary = (prevClass == .cjk && currentClass == .latinOrDigit)
                    || (prevClass == .latinOrDigit && currentClass == .cjk)
                if isCrossBoundary {
                    locations.append(prevOffset)
                    if let limit, locations.count >= limit {
                        break
                    }
                }
            }
            prevOffset = utf16Index
            prevClass = currentClass
            utf16Index += scalarUtf16Len
        }
        return locations
    }

    private enum BoundaryCharClass {
        case cjk
        case latinOrDigit
    }

    private static func classifyScalar(_ scalar: Unicode.Scalar) -> BoundaryCharClass? {
        let v = scalar.value
        if (0x4E00...0x9FFF).contains(v)
            || (0x3400...0x4DBF).contains(v)
            || (0x20000...0x2EBE0).contains(v)
            || (0xF900...0xFAFF).contains(v)
            || (0x3040...0x309F).contains(v)
            || (0x30A0...0x30FF).contains(v)
            || (0x3100...0x312F).contains(v)
            || (0xAC00...0xD7AF).contains(v)
            || (0x1100...0x11FF).contains(v) {
            return .cjk
        }
        if (0x30...0x39).contains(v)
            || (0x41...0x5A).contains(v)
            || (0x61...0x7A).contains(v)
            || ((0xC0...0xFF).contains(v) && v != 0xD7 && v != 0xF7)
            || (0x100...0x24F).contains(v) {
            return .latinOrDigit
        }
        return nil
    }

    private func applySourceAttributes(
        to attr: NSMutableAttributedString,
        source: String,
        theme: WorkspaceTheme
    ) {
        let length = (source as NSString).length
        guard length > 0 else {
            return
        }
        let fullRange = NSRange(location: 0, length: length)
        let monoFont = resolveMonoFont(typography: theme.typography)
        let paragraphStyle = NSMutableParagraphStyle()
        paragraphStyle.lineHeightMultiple = CGFloat(max(1.0, theme.typography.lineHeightMultiple))
        paragraphStyle.paragraphSpacing = CGFloat(max(0.0, theme.typography.paragraphSpacing))
        paragraphStyle.lineBreakMode = .byWordWrapping

        var attrs: [NSAttributedString.Key: Any] = [
            .font: monoFont,
            .foregroundColor: TypicaColorParser.color(hex: theme.tokens.fgPrimary),
            .paragraphStyle: paragraphStyle,
        ]
        if abs(theme.typography.letterSpacing) > 0.0001 {
            attrs[.kern] = CGFloat(theme.typography.letterSpacing)
        }
        attr.addAttributes(attrs, range: fullRange)
    }

    private func applyBaseAttributes(
        to attr: NSMutableAttributedString,
        source: String,
        theme: WorkspaceTheme
    ) {
        let length = (source as NSString).length
        guard length > 0 else {
            return
        }
        let fullRange = NSRange(location: 0, length: length)
        let baseFont = resolveBaseProseFont(typography: theme.typography)
        let paragraphStyle = NSMutableParagraphStyle()
        paragraphStyle.lineHeightMultiple = CGFloat(max(1.0, theme.typography.lineHeightMultiple))
        paragraphStyle.paragraphSpacing = CGFloat(max(0.0, theme.typography.paragraphSpacing))
        paragraphStyle.lineBreakMode = .byWordWrapping

        var attrs: [NSAttributedString.Key: Any] = [
            .font: baseFont,
            .foregroundColor: TypicaColorParser.color(hex: theme.tokens.fgPrimary),
            .paragraphStyle: paragraphStyle,
        ]
        if abs(theme.typography.letterSpacing) > 0.0001 {
            attrs[.kern] = CGFloat(theme.typography.letterSpacing)
        }
        attr.addAttributes(attrs, range: fullRange)
    }

    private func applyCjkLatinKerningIfNeeded(
        to attr: NSMutableAttributedString,
        source: String,
        typography: WorkspaceThemeTypography
    ) {
        guard typography.cjkLatinAutoSpacing else {
            return
        }
        let ns = source as NSString
        let length = ns.length
        let extraKern = CGFloat(max(1.5, typography.fontSize * 0.16))
        let totalKern = CGFloat(typography.letterSpacing) + extraKern
        for loc in Self.cjkLatinBoundaryLocations(in: source, limit: Self.maxCjkAutoSpacingBoundaries) {
            guard loc >= 0, loc < length else {
                continue
            }
            let charRange = ns.rangeOfComposedCharacterSequence(at: loc)
            attr.addAttributes(
                [
                    .kern: totalKern,
                    TypicaAttributedKeys.cjkLatinSpacing: true,
                ],
                range: charRange
            )
        }
    }

    @discardableResult
    private func applyMarkdownSpans(
        to attr: NSMutableAttributedString,
        source: String,
        document: FfiMarkdownDocument,
        theme: WorkspaceTheme,
        activeSelection: NSRange,
        revealActiveLineSyntax: Bool = true
    ) -> MarkdownStyledSpanWindow? {
        let ns = source as NSString
        let totalLen = ns.length
        guard totalLen > 0 else {
            return nil
        }

        let lineStarts = computeLineStarts(ns)
        let clampedLoc = max(0, min(activeSelection.location, totalLen))
        let activeEndLoc: Int
        if activeSelection.length > 0 {
            activeEndLoc = max(clampedLoc, min(activeSelection.location + activeSelection.length - 1, totalLen))
        } else {
            activeEndLoc = clampedLoc
        }
        let activeLineStart = lineIndex(forUTF16Offset: clampedLoc, lineStarts: lineStarts)
        let activeLineEnd = lineIndex(forUTF16Offset: activeEndLoc, lineStarts: lineStarts)
        let activeLines = activeLineStart...activeLineEnd

        let baseSize = CGFloat(theme.typography.fontSize)
        let monoFont = resolveMonoFont(typography: theme.typography)
        let headingColor = TypicaColorParser.color(hex: theme.syntax.heading)
        let linkColor = TypicaColorParser.color(hex: theme.syntax.link)
        let codeColor = TypicaColorParser.color(hex: theme.syntax.code)
        let codeBgColor = TypicaColorParser.color(hex: theme.syntax.codeBg)
        let blockquoteColor = TypicaColorParser.color(hex: theme.syntax.blockquote)
        let mathColor = TypicaColorParser.color(hex: theme.syntax.typeName)
        let accentColor = TypicaColorParser.color(hex: theme.tokens.accent)
        let borderColor = TypicaColorParser.color(hex: theme.tokens.border)
        let fgMuted = TypicaColorParser.color(hex: theme.tokens.fgMuted)
        let mutedSyntaxColor = TypicaColorParser.color(hex: theme.tokens.fgMuted, alpha: 0.28)
        let revealedSyntaxColor = TypicaColorParser.color(hex: theme.tokens.fgSecondary)

        let allSpans = document.spans()
        let spansToApply: [FfiMarkdownSpan]
        let spanWindow: MarkdownStyledSpanWindow?
        if allSpans.count > Self.maxStyledSpans {
            let windowStart = max(0, clampedLoc - Self.spanWindowRadius)
            let windowEnd = min(totalLen, activeEndLoc + Self.spanWindowRadius)
            let visibleSpans = document.spansInUtf16Range(start: UInt32(windowStart), end: UInt32(windowEnd))
            let prioritized = Self.prioritizedSpans(
                from: visibleSpans,
                selectionStart: clampedLoc,
                selectionEnd: activeEndLoc,
                limit: Self.maxStyledSpans
            )
            spansToApply = prioritized.spans
            let coveredRange: ClosedRange<Int>
            let hasDroppedOverlappingSpans: Bool
            if let firstDroppedDistance = prioritized.firstDroppedDistance {
                if firstDroppedDistance == 0 {
                    coveredRange = clampedLoc...activeEndLoc
                    hasDroppedOverlappingSpans = true
                } else {
                    let coveredStart = max(windowStart, clampedLoc - firstDroppedDistance)
                    let coveredEnd = min(windowEnd, activeEndLoc + firstDroppedDistance)
                    coveredRange = coveredStart...coveredEnd
                    hasDroppedOverlappingSpans = false
                }
            } else {
                coveredRange = windowStart...windowEnd
                hasDroppedOverlappingSpans = false
            }
            spanWindow = MarkdownStyledSpanWindow(
                coveredRange: coveredRange,
                anchorSelection: clampedLoc...activeEndLoc,
                hasDroppedOverlappingSpans: hasDroppedOverlappingSpans
            )
        } else {
            spansToApply = allSpans
            spanWindow = nil
        }

        for ffiSpan in spansToApply {
            let start = Int(ffiSpan.utf16Start)
            let end = Int(ffiSpan.utf16End)
            guard start >= 0, end > start, end <= totalLen else {
                continue
            }
            let spanRange = NSRange(location: start, length: end - start)
            let role = MarkdownSpanRole(ffiSpan: ffiSpan)
            attr.addAttribute(TypicaAttributedKeys.markdownRole, value: role.rawIdentifier, range: spanRange)

            let spanLines = lineRange(for: spanRange, lineStarts: lineStarts)
            let blockIsActive = revealActiveLineSyntax && spanLines.overlaps(activeLines)

            switch role {
            case .heading(let level):
                let scale: CGFloat
                switch level {
                case 1: scale = 1.75
                case 2: scale = 1.45
                case 3: scale = 1.25
                case 4: scale = 1.12
                case 5: scale = 1.05
                default: scale = 1.0
                }
                let headingBase = resolveBaseProseFont(typography: theme.typography, size: round(baseSize * scale))
                let headingFont = TypicaFontStackResolver.font(
                    headingBase,
                    addingBold: true,
                    addingItalic: false,
                    cjkFallbackStack: theme.typography.cjkFallbackFont
                )
                attr.addAttributes(
                    [
                        .font: headingFont,
                        .foregroundColor: headingColor,
                    ],
                    range: spanRange
                )
                let syntaxRanges = headingSyntaxRanges(in: ns, spanRange: spanRange, level: level)
                applySyntaxVisibility(
                    to: attr,
                    syntaxRanges: syntaxRanges,
                    isActive: blockIsActive,
                    revealedFont: headingFont,
                    hiddenFont: TypicaFontStackResolver.fontWithSize(
                        monoFont,
                        size: max(9.0, baseSize * 0.65),
                        cjkFallbackStack: theme.typography.cjkFallbackFont
                    ),
                    revealedColor: revealedSyntaxColor,
                    hiddenColor: mutedSyntaxColor
                )

            case .strong:
                applyFontTrait(to: attr, range: spanRange, bold: true, italic: false, cjkFallbackStack: theme.typography.cjkFallbackFont)
                let syntaxRanges = symmetricDelimiterRanges(spanRange: spanRange, delimiterLength: 2)
                applySyntaxVisibility(
                    to: attr,
                    syntaxRanges: syntaxRanges,
                    isActive: blockIsActive,
                    revealedFont: nil,
                    hiddenFont: nil,
                    revealedColor: revealedSyntaxColor,
                    hiddenColor: mutedSyntaxColor
                )

            case .emphasis:
                applyFontTrait(to: attr, range: spanRange, bold: false, italic: true, cjkFallbackStack: theme.typography.cjkFallbackFont)
                let syntaxRanges = symmetricDelimiterRanges(spanRange: spanRange, delimiterLength: 1)
                applySyntaxVisibility(
                    to: attr,
                    syntaxRanges: syntaxRanges,
                    isActive: blockIsActive,
                    revealedFont: nil,
                    hiddenFont: nil,
                    revealedColor: revealedSyntaxColor,
                    hiddenColor: mutedSyntaxColor
                )

            case .strongEmphasis:
                applyFontTrait(to: attr, range: spanRange, bold: true, italic: true, cjkFallbackStack: theme.typography.cjkFallbackFont)
                let syntaxRanges = symmetricDelimiterRanges(spanRange: spanRange, delimiterLength: 3)
                applySyntaxVisibility(
                    to: attr,
                    syntaxRanges: syntaxRanges,
                    isActive: blockIsActive,
                    revealedFont: nil,
                    hiddenFont: nil,
                    revealedColor: revealedSyntaxColor,
                    hiddenColor: mutedSyntaxColor
                )

            case .strikethrough:
                attr.addAttributes(
                    [
                        .strikethroughStyle: NSUnderlineStyle.single.rawValue,
                        .strikethroughColor: fgMuted,
                        .foregroundColor: fgMuted,
                    ],
                    range: spanRange
                )
                let syntaxRanges = symmetricDelimiterRanges(spanRange: spanRange, delimiterLength: 2)
                applySyntaxVisibility(
                    to: attr,
                    syntaxRanges: syntaxRanges,
                    isActive: blockIsActive,
                    revealedFont: nil,
                    hiddenFont: nil,
                    revealedColor: revealedSyntaxColor,
                    hiddenColor: mutedSyntaxColor
                )

            case .inlineCode:
                let currentSize = (attr.attribute(.font, at: spanRange.location, effectiveRange: nil) as? TypicaPlatformFont)?.pointSize
                let codeFont = currentSize.map {
                    resolveMonoFont(typography: theme.typography, size: max(11.0, $0 * 0.92))
                } ?? monoFont
                attr.addAttributes(
                    [
                        .font: codeFont,
                        .foregroundColor: codeColor,
                        .backgroundColor: codeBgColor,
                    ],
                    range: spanRange
                )
                let tickCount = leadingCharacterCount(in: ns, range: spanRange, character: 0x0060)
                let syntaxRanges = symmetricDelimiterRanges(spanRange: spanRange, delimiterLength: max(1, tickCount))
                applySyntaxVisibility(
                    to: attr,
                    syntaxRanges: syntaxRanges,
                    isActive: blockIsActive,
                    revealedFont: codeFont,
                    hiddenFont: codeFont,
                    revealedColor: revealedSyntaxColor,
                    hiddenColor: mutedSyntaxColor
                )

            case .fencedCode:
                attr.addAttributes(
                    [
                        .font: monoFont,
                        .backgroundColor: codeBgColor,
                    ],
                    range: spanRange
                )
                let syntaxRanges = fencedCodeSyntaxRanges(in: ns, spanRange: spanRange)
                applySyntaxVisibility(
                    to: attr,
                    syntaxRanges: syntaxRanges,
                    isActive: blockIsActive,
                    revealedFont: monoFont,
                    hiddenFont: monoFont,
                    revealedColor: revealedSyntaxColor,
                    hiddenColor: mutedSyntaxColor
                )

            case .codeBody:
                attr.addAttributes(
                    [
                        .font: monoFont,
                        .foregroundColor: codeColor,
                        .backgroundColor: codeBgColor,
                    ],
                    range: spanRange
                )

            case .link(let url):
                let parsed = linkSyntaxAndContentRanges(in: ns, spanRange: spanRange)
                let contentRange = parsed.content ?? spanRange
                var linkAttrs: [NSAttributedString.Key: Any] = [
                    .foregroundColor: linkColor,
                    .underlineStyle: NSUnderlineStyle.single.rawValue,
                ]
                if let url, let targetURL = URL(string: url) {
                    linkAttrs[.link] = targetURL
                } else if let url, !url.isEmpty {
                    linkAttrs[.link] = url
                }
                attr.addAttributes(linkAttrs, range: contentRange)
                applySyntaxVisibility(
                    to: attr,
                    syntaxRanges: parsed.syntax,
                    isActive: blockIsActive,
                    revealedFont: nil,
                    hiddenFont: nil,
                    revealedColor: revealedSyntaxColor,
                    hiddenColor: mutedSyntaxColor
                )

            case .image:
                let parsed = imageSyntaxRanges(in: ns, spanRange: spanRange)
                attr.addAttribute(.foregroundColor, value: linkColor, range: spanRange)
                applySyntaxVisibility(
                    to: attr,
                    syntaxRanges: parsed,
                    isActive: blockIsActive,
                    revealedFont: nil,
                    hiddenFont: nil,
                    revealedColor: revealedSyntaxColor,
                    hiddenColor: mutedSyntaxColor
                )

            case .wikiLink, .embed:
                let prefixLen = role == .embed ? 3 : 2
                let parsed = wikiSyntaxAndContentRanges(in: ns, spanRange: spanRange, prefixLen: prefixLen)
                if let content = parsed.content {
                    attr.addAttributes(
                        [
                            .foregroundColor: linkColor,
                            .underlineStyle: NSUnderlineStyle.single.rawValue,
                        ],
                        range: content
                    )
                }
                applySyntaxVisibility(
                    to: attr,
                    syntaxRanges: parsed.syntax,
                    isActive: blockIsActive,
                    revealedFont: nil,
                    hiddenFont: nil,
                    revealedColor: revealedSyntaxColor,
                    hiddenColor: mutedSyntaxColor
                )

            case .typicaUri, .autolink:
                let text = ns.substring(with: spanRange)
                var linkAttrs: [NSAttributedString.Key: Any] = [
                    .foregroundColor: linkColor,
                    .underlineStyle: NSUnderlineStyle.single.rawValue,
                ]
                let trimmed = text.trimmingCharacters(in: CharacterSet(charactersIn: "<>"))
                if let targetURL = URL(string: trimmed) {
                    linkAttrs[.link] = targetURL
                }
                attr.addAttributes(linkAttrs, range: spanRange)
                if text.hasPrefix("<") && text.hasSuffix(">") && spanRange.length >= 2 {
                    let syntaxRanges = symmetricDelimiterRanges(spanRange: spanRange, delimiterLength: 1)
                    applySyntaxVisibility(
                        to: attr,
                        syntaxRanges: syntaxRanges,
                        isActive: blockIsActive,
                        revealedFont: nil,
                        hiddenFont: nil,
                        revealedColor: revealedSyntaxColor,
                        hiddenColor: mutedSyntaxColor
                    )
                }

            case .blockquote, .callout:
                let quoteStyle = NSMutableParagraphStyle()
                quoteStyle.lineHeightMultiple = CGFloat(max(1.0, theme.typography.lineHeightMultiple))
                quoteStyle.paragraphSpacing = CGFloat(max(0.0, theme.typography.paragraphSpacing))
                quoteStyle.headIndent = 16
                quoteStyle.firstLineHeadIndent = 16
                quoteStyle.lineBreakMode = .byWordWrapping
                attr.addAttributes(
                    [
                        .foregroundColor: blockquoteColor,
                        .paragraphStyle: quoteStyle,
                    ],
                    range: spanRange
                )
                let markerRanges = blockquoteMarkerRanges(in: ns, spanRange: spanRange, includeCalloutTag: role == .callout)
                for markerRange in markerRanges {
                    let lineActive = lineRange(for: markerRange, lineStarts: lineStarts).overlaps(activeLines)
                    applySyntaxVisibility(
                        to: attr,
                        syntaxRanges: [markerRange],
                        isActive: lineActive,
                        revealedFont: nil,
                        hiddenFont: nil,
                        revealedColor: accentColor,
                        hiddenColor: mutedSyntaxColor
                    )
                }

            case .inlineMath:
                attr.addAttributes(
                    [
                        .font: monoFont,
                        .foregroundColor: mathColor,
                        .backgroundColor: codeBgColor,
                    ],
                    range: spanRange
                )
                let syntaxRanges = symmetricDelimiterRanges(spanRange: spanRange, delimiterLength: 1)
                applySyntaxVisibility(
                    to: attr,
                    syntaxRanges: syntaxRanges,
                    isActive: blockIsActive,
                    revealedFont: monoFont,
                    hiddenFont: monoFont,
                    revealedColor: revealedSyntaxColor,
                    hiddenColor: mutedSyntaxColor
                )

            case .blockMath:
                attr.addAttributes(
                    [
                        .font: monoFont,
                        .foregroundColor: mathColor,
                        .backgroundColor: codeBgColor,
                    ],
                    range: spanRange
                )
                let syntaxRanges = blockMathSyntaxRanges(in: ns, spanRange: spanRange)
                applySyntaxVisibility(
                    to: attr,
                    syntaxRanges: syntaxRanges,
                    isActive: blockIsActive,
                    revealedFont: monoFont,
                    hiddenFont: monoFont,
                    revealedColor: revealedSyntaxColor,
                    hiddenColor: mutedSyntaxColor
                )

            case .thematicBreak:
                applySyntaxVisibility(
                    to: attr,
                    syntaxRanges: [spanRange],
                    isActive: blockIsActive,
                    revealedFont: monoFont,
                    hiddenFont: monoFont,
                    revealedColor: revealedSyntaxColor,
                    hiddenColor: borderColor
                )

            case .listItem:
                if let markerRange = listMarkerRange(in: ns, spanRange: spanRange) {
                    attr.addAttributes(
                        [
                            .foregroundColor: accentColor,
                            .font: monoFont,
                        ],
                        range: markerRange
                    )
                }

            case .table, .tableRow, .tableCell:
                attr.addAttribute(.font, value: monoFont, range: spanRange)
                if role == .tableRow {
                    let rowLine = ns.substring(with: spanRange)
                    let isDelimiter = rowLine.contains("---") || rowLine.contains(":-") || rowLine.contains("-:")
                    if isDelimiter {
                        applySyntaxVisibility(
                            to: attr,
                            syntaxRanges: [spanRange],
                            isActive: lineRange(for: spanRange, lineStarts: lineStarts).overlaps(activeLines),
                            revealedFont: monoFont,
                            hiddenFont: monoFont,
                            revealedColor: revealedSyntaxColor,
                            hiddenColor: mutedSyntaxColor
                        )
                    }
                }

            case .other:
                break
            }
        }
        return spanWindow
    }

    private func applyFontTrait(
        to attr: NSMutableAttributedString,
        range: NSRange,
        bold: Bool,
        italic: Bool,
        cjkFallbackStack: String
    ) {
        attr.enumerateAttribute(.font, in: range, options: []) { value, subrange, _ in
            guard let existing = value as? TypicaPlatformFont else {
                return
            }
            let updated = TypicaFontStackResolver.font(
                existing,
                addingBold: bold,
                addingItalic: italic,
                cjkFallbackStack: cjkFallbackStack
            )
            attr.addAttribute(.font, value: updated, range: subrange)
        }
    }

    private func applySyntaxVisibility(
        to attr: NSMutableAttributedString,
        syntaxRanges: [NSRange],
        isActive: Bool,
        revealedFont: TypicaPlatformFont?,
        hiddenFont: TypicaPlatformFont?,
        revealedColor: TypicaPlatformColor,
        hiddenColor: TypicaPlatformColor
    ) {
        for range in syntaxRanges where range.location != NSNotFound && range.length > 0 {
            attr.addAttribute(TypicaAttributedKeys.syntaxHidden, value: !isActive, range: range)
            attr.addAttribute(.foregroundColor, value: isActive ? revealedColor : hiddenColor, range: range)
            if isActive, let revealedFont {
                attr.addAttribute(.font, value: revealedFont, range: range)
            } else if !isActive, let hiddenFont {
                attr.addAttribute(.font, value: hiddenFont, range: range)
            }
        }
    }

    private func computeLineStarts(_ ns: NSString) -> [Int] {
        var starts = [0]
        let length = ns.length
        var i = 0
        while i < length {
            if ns.character(at: i) == 0x000A {
                starts.append(i + 1)
            }
            i += 1
        }
        return starts
    }

    private func lineIndex(forUTF16Offset offset: Int, lineStarts: [Int]) -> Int {
        var low = 0
        var high = lineStarts.count - 1
        while low < high {
            let mid = (low + high + 1) / 2
            if lineStarts[mid] <= offset {
                low = mid
            } else {
                high = mid - 1
            }
        }
        return low
    }

    private func lineRange(for range: NSRange, lineStarts: [Int]) -> ClosedRange<Int> {
        let startLine = lineIndex(forUTF16Offset: range.location, lineStarts: lineStarts)
        let endOffset = range.length > 0 ? range.location + range.length - 1 : range.location
        let endLine = lineIndex(forUTF16Offset: endOffset, lineStarts: lineStarts)
        return startLine...max(startLine, endLine)
    }

    private func symmetricDelimiterRanges(spanRange: NSRange, delimiterLength: Int) -> [NSRange] {
        guard spanRange.length >= delimiterLength * 2, delimiterLength > 0 else {
            return []
        }
        return [
            NSRange(location: spanRange.location, length: delimiterLength),
            NSRange(location: NSMaxRange(spanRange) - delimiterLength, length: delimiterLength),
        ]
    }

    private func leadingCharacterCount(in ns: NSString, range: NSRange, character: unichar) -> Int {
        var count = 0
        let end = NSMaxRange(range)
        while range.location + count < end && ns.character(at: range.location + count) == character {
            count += 1
        }
        return count
    }

    private func headingSyntaxRanges(in ns: NSString, spanRange: NSRange, level: UInt8) -> [NSRange] {
        let start = spanRange.location
        let end = NSMaxRange(spanRange)
        var pos = start
        while pos < end && ns.character(at: pos) == 0x0020 {
            pos += 1
        }
        var hashes = 0
        while pos < end && hashes < Int(level) && ns.character(at: pos) == 0x0023 {
            pos += 1
            hashes += 1
        }
        while pos < end && (ns.character(at: pos) == 0x0020 || ns.character(at: pos) == 0x0009) {
            pos += 1
        }
        var ranges: [NSRange] = []
        if pos > start {
            ranges.append(NSRange(location: start, length: pos - start))
        }
        if end > pos && ns.character(at: end - 1) == 0x0023 {
            var trail = end
            while trail > pos && ns.character(at: trail - 1) == 0x0023 {
                trail -= 1
            }
            if trail == pos || ns.character(at: trail - 1) == 0x0020 || ns.character(at: trail - 1) == 0x0009 {
                while trail > pos && (ns.character(at: trail - 1) == 0x0020 || ns.character(at: trail - 1) == 0x0009) {
                    trail -= 1
                }
                ranges.append(NSRange(location: trail, length: end - trail))
            }
        }
        return ranges
    }

    private func fencedCodeSyntaxRanges(in ns: NSString, spanRange: NSRange) -> [NSRange] {
        let openLine = ns.lineRange(for: NSRange(location: spanRange.location, length: 0))
        let openIntersect = NSIntersectionRange(openLine, spanRange)
        var ranges: [NSRange] = []
        if openIntersect.length > 0 {
            ranges.append(trimTrailingNewline(in: ns, range: openIntersect))
        }
        let endIdx = max(spanRange.location, NSMaxRange(spanRange) - 1)
        let closeLine = ns.lineRange(for: NSRange(location: endIdx, length: 0))
        let closeIntersect = NSIntersectionRange(closeLine, spanRange)
        if closeIntersect.location > openIntersect.location, closeIntersect.length > 0 {
            let trimmed = trimTrailingNewline(in: ns, range: closeIntersect)
            let lineText = ns.substring(with: trimmed).trimmingCharacters(in: .whitespaces)
            if lineText.hasPrefix("```") || lineText.hasPrefix("~~~") {
                ranges.append(trimmed)
            }
        }
        return ranges
    }

    private func blockMathSyntaxRanges(in ns: NSString, spanRange: NSRange) -> [NSRange] {
        var ranges: [NSRange] = []
        let start = spanRange.location
        let end = NSMaxRange(spanRange)
        var pos = start
        while pos < end && ns.character(at: pos) == 0x0020 {
            pos += 1
        }
        if pos + 1 < end && ns.character(at: pos) == 0x0024 && ns.character(at: pos + 1) == 0x0024 {
            ranges.append(NSRange(location: pos, length: 2))
        }
        if end >= start + 4 && ns.character(at: end - 1) == 0x0024 && ns.character(at: end - 2) == 0x0024 {
            ranges.append(NSRange(location: end - 2, length: 2))
        }
        return ranges
    }

    private func linkSyntaxAndContentRanges(in ns: NSString, spanRange: NSRange) -> (syntax: [NSRange], content: NSRange?) {
        let start = spanRange.location
        let end = NSMaxRange(spanRange)
        guard spanRange.length >= 4, ns.character(at: start) == 0x005B else {
            return ([], nil)
        }
        let scanEnd = min(end, start + Self.maxLinkSyntaxScanUTF16)
        var depth = 0
        var closeBracket: Int?
        var i = start
        while i < scanEnd {
            let ch = ns.character(at: i)
            if ch == 0x005C && i + 1 < scanEnd {
                i += 2
                continue
            }
            if ch == 0x005B {
                depth += 1
                if depth > Self.maxLinkBracketDepth {
                    return ([], nil)
                }
            } else if ch == 0x005D {
                depth -= 1
                if depth == 0 {
                    closeBracket = i
                    break
                }
            }
            i += 1
        }
        guard let closeBracket, closeBracket + 1 < end else {
            return ([], nil)
        }
        let openRange = NSRange(location: start, length: 1)
        let closeRange = NSRange(location: closeBracket, length: end - closeBracket)
        let contentRange = closeBracket > start + 1
            ? NSRange(location: start + 1, length: closeBracket - (start + 1))
            : nil
        return ([openRange, closeRange], contentRange)
    }

    private func imageSyntaxRanges(in ns: NSString, spanRange: NSRange) -> [NSRange] {
        guard spanRange.length >= 5 else {
            return []
        }
        let sub = NSRange(location: spanRange.location + 1, length: spanRange.length - 1)
        let linkParsed = linkSyntaxAndContentRanges(in: ns, spanRange: sub)
        if linkParsed.syntax.count == 2 {
            return [
                NSRange(location: spanRange.location, length: 2),
                linkParsed.syntax[1],
            ]
        }
        return []
    }

    private func wikiSyntaxAndContentRanges(in ns: NSString, spanRange: NSRange, prefixLen: Int) -> (syntax: [NSRange], content: NSRange?) {
        let start = spanRange.location
        let end = NSMaxRange(spanRange)
        guard spanRange.length > prefixLen + 2 else {
            return ([], nil)
        }
        let innerStart = start + prefixLen
        let innerEnd = end - 2
        let innerRange = NSRange(location: innerStart, length: innerEnd - innerStart)
        let pipeRange = ns.range(of: "|", options: [], range: innerRange)
        if pipeRange.location != NSNotFound {
            let openPrefix = NSRange(location: start, length: pipeRange.location + 1 - start)
            let closeSuffix = NSRange(location: innerEnd, length: 2)
            let content = NSRange(location: pipeRange.location + 1, length: innerEnd - (pipeRange.location + 1))
            return ([openPrefix, closeSuffix], content)
        }
        let openPrefix = NSRange(location: start, length: prefixLen)
        let closeSuffix = NSRange(location: innerEnd, length: 2)
        return ([openPrefix, closeSuffix], innerRange)
    }

    private func blockquoteMarkerRanges(in ns: NSString, spanRange: NSRange, includeCalloutTag: Bool) -> [NSRange] {
        var ranges: [NSRange] = []
        var pos = spanRange.location
        let end = NSMaxRange(spanRange)
        var isFirstLine = true

        while pos < end {
            let line = NSIntersectionRange(ns.lineRange(for: NSRange(location: pos, length: 0)), spanRange)
            guard line.length > 0 else {
                break
            }
            var cursor = line.location
            let lineEnd = NSMaxRange(line)
            while cursor < lineEnd && ns.character(at: cursor) == 0x0020 {
                cursor += 1
            }
            if cursor < lineEnd && ns.character(at: cursor) == 0x003E {
                var markerEnd = cursor + 1
                if markerEnd < lineEnd && (ns.character(at: markerEnd) == 0x0020 || ns.character(at: markerEnd) == 0x0009) {
                    markerEnd += 1
                }
                ranges.append(NSRange(location: line.location, length: markerEnd - line.location))
                if isFirstLine && includeCalloutTag {
                    let restRange = NSRange(location: markerEnd, length: lineEnd - markerEnd)
                    let bracketOpen = ns.range(of: "[!", options: [], range: restRange)
                    if bracketOpen.location != NSNotFound {
                        let searchClose = NSRange(location: bracketOpen.location + 2, length: lineEnd - (bracketOpen.location + 2))
                        let bracketClose = ns.range(of: "]", options: [], range: searchClose)
                        if bracketClose.location != NSNotFound {
                            ranges.append(NSRange(
                                location: bracketOpen.location,
                                length: bracketClose.location + 1 - bracketOpen.location
                            ))
                        }
                    }
                }
            }
            isFirstLine = false
            pos = NSMaxRange(line)
        }
        return ranges
    }

    private func listMarkerRange(in ns: NSString, spanRange: NSRange) -> NSRange? {
        let start = spanRange.location
        let end = NSMaxRange(spanRange)
        var pos = start
        while pos < end && ns.character(at: pos) == 0x0020 {
            pos += 1
        }
        guard pos < end else {
            return nil
        }
        let first = ns.character(at: pos)
        var markerEnd = pos
        if first == 0x002D || first == 0x002A || first == 0x002B {
            markerEnd = min(end, pos + 2)
        } else {
            while markerEnd < end && ns.character(at: markerEnd) >= 0x0030 && ns.character(at: markerEnd) <= 0x0039 {
                markerEnd += 1
            }
            if markerEnd < end && (ns.character(at: markerEnd) == 0x002E || ns.character(at: markerEnd) == 0x0029) {
                markerEnd = min(end, markerEnd + 2)
            }
        }
        if markerEnd + 4 <= end && ns.character(at: markerEnd) == 0x005B && ns.character(at: markerEnd + 2) == 0x005D {
            markerEnd += 4
        }
        return markerEnd > start ? NSRange(location: start, length: markerEnd - start) : nil
    }

    private func trimTrailingNewline(in ns: NSString, range: NSRange) -> NSRange {
        var length = range.length
        while length > 0 {
            let ch = ns.character(at: range.location + length - 1)
            if ch == 0x000A || ch == 0x000D {
                length -= 1
            } else {
                break
            }
        }
        return NSRange(location: range.location, length: length)
    }

    private static func prioritizedSpans(
        from visibleSpans: [FfiMarkdownSpan],
        selectionStart: Int,
        selectionEnd: Int,
        limit: Int
    ) -> (spans: [FfiMarkdownSpan], firstDroppedDistance: Int?) {
        guard visibleSpans.count > limit else {
            return (visibleSpans, nil)
        }
        let sorted = visibleSpans
            .enumerated()
            .sorted { lhs, rhs in
                let distL = spanDistance(lhs.element, selectionStart: selectionStart, selectionEnd: selectionEnd)
                let distR = spanDistance(rhs.element, selectionStart: selectionStart, selectionEnd: selectionEnd)
                if distL != distR {
                    return distL < distR
                }
                if lhs.element.utf16Start != rhs.element.utf16Start {
                    return lhs.element.utf16Start < rhs.element.utf16Start
                }
                if lhs.element.utf16End != rhs.element.utf16End {
                    return lhs.element.utf16End < rhs.element.utf16End
                }
                return lhs.offset < rhs.offset
            }
        let firstDroppedDistance = spanDistance(
            sorted[limit].element,
            selectionStart: selectionStart,
            selectionEnd: selectionEnd
        )
        let selected = sorted
            .prefix(limit)
            .sorted { $0.offset < $1.offset }
        return (selected.map(\.element), firstDroppedDistance)
    }

    private static func spanDistance(
        _ span: FfiMarkdownSpan,
        selectionStart: Int,
        selectionEnd: Int
    ) -> Int {
        let start = Int(span.utf16Start)
        let end = Int(span.utf16End)
        if start > selectionEnd {
            return start - selectionEnd
        }
        if end < selectionStart {
            return selectionStart - end
        }
        return 0
    }
}

using Typica.Core.Ffi;

namespace Typica.Core.Editor;

public enum MarkdownDecorationRole
{
    Heading,
    Bold,
    Italic,
    StrongEmphasis,
    Strikethrough,
    InlineCode,
    CodeBlock,
    CodeBody,
    Link,
    Image,
    WikiLink,
    Embed,
    TypicaUri,
    Autolink,
    Blockquote,
    Callout,
    Table,
    TableRow,
    TableCell,
    InlineMath,
    BlockMath,
    ThematicBreak,
    ListMarker,
    SyntaxMuted,
    SyntaxRevealed,
    CjkLatinSpacing
}

public sealed record MarkdownDecorationRun(
    MarkdownDecorationRole Role,
    int Utf16Start,
    int Utf16Length,
    byte? HeadingLevel = null,
    string? LinkUrl = null,
    string? CodeLanguage = null
);

public sealed record MarkdownDecoratorPlan(
    IReadOnlyList<MarkdownDecorationRun> Runs,
    bool SuspendedForPreedit,
    bool SkippedDueToSize
);

public sealed class MarkdownEditorDocumentSession : IDisposable
{
    private FfiMarkdownDocument _document;
    private bool _disposed;

    public MarkdownEditorDocumentSession(string initialSource)
    {
        _document = TypicaWorkspaceBridge.ParseMarkdown(initialSource ?? string.Empty);
    }

    public FfiMarkdownDocument Document => _document;

    public string Text => _document.Source();

    public FfiMarkdownUpdate ApplyUtf16Edit(int utf16Start, int utf16Length, string replacement)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        var start = (uint)Math.Max(0, utf16Start);
        var end = (uint)Math.Max(0, utf16Start + Math.Max(0, utf16Length));
        return _document.ApplyUtf16Edit(start, end, replacement ?? string.Empty);
    }

    public void Reset(string source)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        _document.Dispose();
        _document = TypicaWorkspaceBridge.ParseMarkdown(source ?? string.Empty);
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }
        _disposed = true;
        _document.Dispose();
    }
}

public static class MarkdownLivePreviewPlanner
{
    public const int MaxLivePreviewUtf16Length = 262_144;
    public const int MaxStyledSpans = 4_096;
    public const int MaxCjkAutoSpacingBoundaries = 4_096;
    private const int SpanWindowRadius = 16_384;

    private enum BoundaryCharClass
    {
        Cjk,
        LatinOrDigit
    }

    public static MarkdownDecoratorPlan Build(
        string source,
        FfiMarkdownDocument? document,
        int selectionStartUtf16,
        int selectionEndUtf16,
        (int Start, int End)? activePreeditUtf16Range,
        FfiResolvedTheme theme)
    {
        if (activePreeditUtf16Range is not null)
        {
            return new MarkdownDecoratorPlan(Array.Empty<MarkdownDecorationRun>(), SuspendedForPreedit: true, SkippedDueToSize: false);
        }

        if (string.IsNullOrEmpty(source))
        {
            return new MarkdownDecoratorPlan(Array.Empty<MarkdownDecorationRun>(), SuspendedForPreedit: false, SkippedDueToSize: false);
        }

        if (source.Length > MaxLivePreviewUtf16Length)
        {
            return new MarkdownDecoratorPlan(Array.Empty<MarkdownDecorationRun>(), SuspendedForPreedit: false, SkippedDueToSize: true);
        }

        var ownedDoc = document is null ? TypicaWorkspaceBridge.ParseMarkdown(source) : null;
        try
        {
            var doc = document ?? ownedDoc!;
            var lineStarts = ComputeLineStarts(source);
            var hasSelection = selectionStartUtf16 >= 0 && selectionEndUtf16 >= 0;
            var selLo = hasSelection
                ? Math.Clamp(Math.Min(selectionStartUtf16, selectionEndUtf16), 0, source.Length)
                : 0;
            var selHi = hasSelection
                ? Math.Clamp(Math.Max(selectionStartUtf16, selectionEndUtf16), 0, source.Length)
                : 0;
            var activeLineStart = hasSelection ? LineIndexForOffset(selLo, lineStarts) : -1;
            var activeLineEnd = hasSelection ? LineIndexForOffset(selHi > selLo ? selHi - 1 : selLo, lineStarts) : -1;

            var allSpans = doc.Spans();
            IReadOnlyList<FfiMarkdownSpan> spansToProcess;
            if (allSpans.Count > MaxStyledSpans)
            {
                var windowStart = (uint)Math.Max(0, selLo - SpanWindowRadius);
                var windowEnd = (uint)Math.Min(source.Length, selHi + SpanWindowRadius);
                spansToProcess = doc.SpansInUtf16Range(windowStart, windowEnd).Take(MaxStyledSpans).ToList();
            }
            else
            {
                spansToProcess = allSpans;
            }

            var runs = new List<MarkdownDecorationRun>(spansToProcess.Count * 2);
            foreach (var span in spansToProcess)
            {
                var start = (int)span.Utf16Start;
                var end = (int)span.Utf16End;
                if (start < 0 || end <= start || end > source.Length)
                {
                    continue;
                }

                var role = MapRole(span);
                var spanStartLine = LineIndexForOffset(start, lineStarts);
                var spanEndLine = LineIndexForOffset(end - 1, lineStarts);
                var isActive = hasSelection && spanStartLine <= activeLineEnd && spanEndLine >= activeLineStart;
                var syntaxRole = isActive ? MarkdownDecorationRole.SyntaxRevealed : MarkdownDecorationRole.SyntaxMuted;

                runs.Add(new MarkdownDecorationRun(role, start, end - start, span.HeadingLevel, span.LinkUrl, span.CodeLanguage));

                foreach (var syn in ExtractSyntaxRanges(source, start, end - start, role, span.HeadingLevel))
                {
                    if (syn.Length > 0 && syn.Start >= 0 && syn.End <= source.Length)
                    {
                        runs.Add(new MarkdownDecorationRun(syntaxRole, syn.Start, syn.Length));
                    }
                }
            }

            if (theme.Typography.CjkLatinAutoSpacing)
            {
                foreach (var loc in CjkLatinBoundaryLocations(source, MaxCjkAutoSpacingBoundaries))
                {
                    if (loc >= 0 && loc < source.Length)
                    {
                        var len = char.IsHighSurrogate(source[loc]) && loc + 1 < source.Length ? 2 : 1;
                        runs.Add(new MarkdownDecorationRun(MarkdownDecorationRole.CjkLatinSpacing, loc, len));
                    }
                }
            }

            return new MarkdownDecoratorPlan(runs, SuspendedForPreedit: false, SkippedDueToSize: false);
        }
        finally
        {
            ownedDoc?.Dispose();
        }
    }

    public static IReadOnlyList<int> CjkLatinBoundaryLocations(string text, int? limit = null)
    {
        if (string.IsNullOrEmpty(text))
        {
            return Array.Empty<int>();
        }

        var locations = new List<int>();
        var prevOffset = 0;
        BoundaryCharClass? prevClass = null;

        var i = 0;
        while (i < text.Length)
        {
            int codePoint;
            int step;
            if (char.IsHighSurrogate(text[i]) && i + 1 < text.Length && char.IsLowSurrogate(text[i + 1]))
            {
                codePoint = char.ConvertToUtf32(text[i], text[i + 1]);
                step = 2;
            }
            else
            {
                codePoint = text[i];
                step = 1;
            }

            var currentClass = ClassifyCodePoint(codePoint);
            if (prevClass is { } p && currentClass is { } c &&
                ((p == BoundaryCharClass.Cjk && c == BoundaryCharClass.LatinOrDigit) ||
                 (p == BoundaryCharClass.LatinOrDigit && c == BoundaryCharClass.Cjk)))
            {
                locations.Add(prevOffset);
                if (limit is { } max && locations.Count >= max)
                {
                    break;
                }
            }

            prevOffset = i;
            prevClass = currentClass;
            i += step;
        }

        return locations;
    }

    private static BoundaryCharClass? ClassifyCodePoint(int v)
    {
        if ((v >= 0x4E00 && v <= 0x9FFF) ||
            (v >= 0x3400 && v <= 0x4DBF) ||
            (v >= 0x20000 && v <= 0x2EBE0) ||
            (v >= 0xF900 && v <= 0xFAFF) ||
            (v >= 0x3040 && v <= 0x309F) ||
            (v >= 0x30A0 && v <= 0x30FF) ||
            (v >= 0x3100 && v <= 0x312F) ||
            (v >= 0xAC00 && v <= 0xD7AF) ||
            (v >= 0x1100 && v <= 0x11FF))
        {
            return BoundaryCharClass.Cjk;
        }

        if ((v >= 0x30 && v <= 0x39) ||
            (v >= 0x41 && v <= 0x5A) ||
            (v >= 0x61 && v <= 0x7A) ||
            (v >= 0xC0 && v <= 0xFF && v != 0xD7 && v != 0xF7) ||
            (v >= 0x100 && v <= 0x24F))
        {
            return BoundaryCharClass.LatinOrDigit;
        }

        return null;
    }

    private static MarkdownDecorationRole MapRole(FfiMarkdownSpan span)
    {
        var tag = span.KindTag;
        return tag switch
        {
            "heading" => MarkdownDecorationRole.Heading,
            "strong" => MarkdownDecorationRole.Bold,
            "emphasis" => MarkdownDecorationRole.Italic,
            "strong_emphasis" => MarkdownDecorationRole.StrongEmphasis,
            "strikethrough" => MarkdownDecorationRole.Strikethrough,
            "inline_code" => MarkdownDecorationRole.InlineCode,
            "fenced_code" => MarkdownDecorationRole.CodeBlock,
            "code_body" => MarkdownDecorationRole.CodeBody,
            "link" => MarkdownDecorationRole.Link,
            "Blockquote" => MarkdownDecorationRole.Blockquote,
            "InlineMath" => MarkdownDecorationRole.InlineMath,
            "BlockMath" => MarkdownDecorationRole.BlockMath,
            "ThematicBreak" => MarkdownDecorationRole.ThematicBreak,
            _ when tag.StartsWith("Image", StringComparison.Ordinal) => MarkdownDecorationRole.Image,
            _ when tag.StartsWith("WikiLink", StringComparison.Ordinal) => MarkdownDecorationRole.WikiLink,
            _ when tag.StartsWith("Embed", StringComparison.Ordinal) => MarkdownDecorationRole.Embed,
            _ when tag.StartsWith("TypicaUri", StringComparison.Ordinal) => MarkdownDecorationRole.TypicaUri,
            _ when tag.StartsWith("Autolink", StringComparison.Ordinal) => MarkdownDecorationRole.Autolink,
            _ when tag.StartsWith("Callout", StringComparison.Ordinal) => MarkdownDecorationRole.Callout,
            _ when tag.StartsWith("TableRow", StringComparison.Ordinal) => MarkdownDecorationRole.TableRow,
            _ when tag.StartsWith("TableCell", StringComparison.Ordinal) => MarkdownDecorationRole.TableCell,
            _ when tag.StartsWith("Table", StringComparison.Ordinal) => MarkdownDecorationRole.Table,
            _ when tag.StartsWith("ListItem", StringComparison.Ordinal) => MarkdownDecorationRole.ListMarker,
            _ => MarkdownDecorationRole.SyntaxRevealed
        };
    }

    private static IReadOnlyList<Utf16Range> ExtractSyntaxRanges(
        string source,
        int start,
        int length,
        MarkdownDecorationRole role,
        byte? headingLevel)
    {
        switch (role)
        {
            case MarkdownDecorationRole.Heading:
            {
                var hashes = Math.Clamp((int)(headingLevel ?? 1), 1, 6);
                var len = Math.Min(length, hashes + (start + hashes < source.Length && source[start + hashes] == ' ' ? 1 : 0));
                return [new Utf16Range(start, len)];
            }

            case MarkdownDecorationRole.Bold:
            case MarkdownDecorationRole.Strikethrough:
                return SymmetricRanges(start, length, 2);

            case MarkdownDecorationRole.Italic:
            case MarkdownDecorationRole.InlineMath:
                return SymmetricRanges(start, length, 1);

            case MarkdownDecorationRole.StrongEmphasis:
                return SymmetricRanges(start, length, 3);

            case MarkdownDecorationRole.InlineCode:
            {
                var ticks = 0;
                while (ticks < length && source[start + ticks] == '`')
                {
                    ticks++;
                }
                return SymmetricRanges(start, length, Math.Max(1, ticks));
            }

            case MarkdownDecorationRole.Link:
            {
                var closeBracket = source.IndexOf(']', start, length);
                if (closeBracket > start && closeBracket + 1 < start + length && source[closeBracket + 1] == '(')
                {
                    return
                    [
                        new Utf16Range(start, 1),
                        new Utf16Range(closeBracket, (start + length) - closeBracket)
                    ];
                }
                return Array.Empty<Utf16Range>();
            }

            case MarkdownDecorationRole.WikiLink:
            case MarkdownDecorationRole.Embed:
            {
                var prefixLen = role == MarkdownDecorationRole.Embed ? 3 : 2;
                if (length <= prefixLen + 2)
                {
                    return Array.Empty<Utf16Range>();
                }
                var list = new List<Utf16Range>
                {
                    new(start, prefixLen),
                    new(start + length - 2, 2)
                };
                var pipe = source.IndexOf('|', start + prefixLen, length - prefixLen - 2);
                if (pipe > start + prefixLen)
                {
                    list.Add(new Utf16Range(start + prefixLen, pipe - (start + prefixLen) + 1));
                }
                return list;
            }

            case MarkdownDecorationRole.Blockquote:
            case MarkdownDecorationRole.Callout:
            {
                var markerLen = 0;
                while (markerLen < length && (source[start + markerLen] == '>' || source[start + markerLen] == ' '))
                {
                    markerLen++;
                }
                return markerLen > 0 ? [new Utf16Range(start, markerLen)] : Array.Empty<Utf16Range>();
            }

            default:
                return Array.Empty<Utf16Range>();
        }
    }

    private static IReadOnlyList<Utf16Range> SymmetricRanges(int start, int length, int delimLen)
    {
        if (length < delimLen * 2)
        {
            return Array.Empty<Utf16Range>();
        }
        return
        [
            new Utf16Range(start, delimLen),
            new Utf16Range(start + length - delimLen, delimLen)
        ];
    }

    private static List<int> ComputeLineStarts(string source)
    {
        var starts = new List<int> { 0 };
        for (var i = 0; i < source.Length; i++)
        {
            if (source[i] == '\n')
            {
                starts.Add(i + 1);
            }
        }
        return starts;
    }

    private static int LineIndexForOffset(int offset, List<int> lineStarts)
    {
        var idx = lineStarts.BinarySearch(offset);
        return idx >= 0 ? idx : Math.Max(0, (~idx) - 1);
    }
}
